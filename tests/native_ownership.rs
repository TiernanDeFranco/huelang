use hue::{Session, Settings, VerificationStatus, native};
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let clock = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = env::temp_dir().join(format!("hue-native-owner-{}-{clock}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn option_owner_transfer_and_cleanup_need_no_allocation_premise() {
    let entry = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/recoverable_heap");
    let check = Session::default().check(&entry, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(check.summaries.iter().all(|summary| {
        summary.status == VerificationStatus::Verified
            && !summary.assumes_allocation_success
            && !summary.assumes_foreign_contracts
    }));
    let c = native::emit(&check).unwrap();
    let code = c.units.join("\n");
    assert!(code.contains("malloc(sizeof(int32_t))"));
    assert!(code.contains("free("));
    let clif = native::emit_cranelift(&check, false, true).unwrap();
    assert!(!clif.code.bytes.is_empty());
    assert!(clif.code.ir.unwrap().contains("brif"));
}

#[test]
fn rejected_owner_operations_explain_the_missing_evidence() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let mut session = Session::default();
    for (code, source) in [
        (
            "HUE-M006",
            "@fn main() -> i32 { let p = try_alloc@(42); let q = p.inner(); *q }",
        ),
        ("HUE-M018", "fn main() { let p = try_alloc@(42); }"),
        (
            "HUE-M013",
            "[#target: { freestanding }] @fn main() { let p = try_alloc@(42); }",
        ),
        (
            "HUE-M003",
            "@fn main() -> i32 { let p = try_alloc@(3); if p == None { return 0; } let h = p.inner(); let r = &*h; ~h; *r }",
        ),
        (
            "HUE-M003",
            "fn release(h: @i32) {} @fn main() -> i32 { let p = try_alloc@(3); if p == None { return 0; } let h = p.inner(); let r = &*h; release(h); *r }",
        ),
    ] {
        fs::write(&entry, source).unwrap();
        let check = session.check(&entry, Settings::default());
        assert!(
            check
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == code),
            "wanted {code} for {source}\n{:#?}",
            check.diagnostics,
        );
    }
}

#[test]
#[ignore = "requires the packaged Windows CLI or host C compiler"]
fn native_owner_examples_execute_on_both_backends() {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI to packaged hue.exe"),
    };
    let fixture = Fixture::new();
    let source = fixture.0.join("main.hue");
    fs::write(
        &source,
        include_str!("../examples/recoverable_heap/main.hue"),
    )
    .unwrap();
    let executable = fixture.0.join("owner.exe");
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let mut build = Command::new(&cli);
            build.current_dir(&fixture.0).arg("build").arg(&source);
            build.args(["--backend", backend, "--out"]).arg(&executable);
            if release {
                build.arg("--release");
            }
            let output = build.output().unwrap();
            assert!(
                output.status.success(),
                "{backend}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(Command::new(&executable).status().unwrap().code(), Some(0));
        }
    }
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn native_allocator_refusal_and_unique_cleanup_are_observable() {
    let source = r#"
@fn create(value: i32) -> Option<@i32> { try_alloc@(value) }
fn consume(owner: @i32) -> i32 { *owner }
@fn main() -> i32 {
    let declined = {
        [#allocator: { std::alloc::Refuse }]
        create@(99)
    };
    if declined != None { return 107; }

    let failed = create@(16);
    if failed != None { return 101; }

    let present = create@(23);
    if present == None { return 102; }
    let owner = present.inner();
    let moved = owner;
    {
        [#allocator: { std::alloc::Refuse }]
        if consume(moved) != 23 { return 103; }
    }

    let early = try_alloc@(7);
    if early == None { return 104; }
    ~early;
    let scoped = try_alloc@(5);
    if scoped == None { return 105; }
    return 0;
}
"#;
    observe_allocator(source, 4, 3, true);
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn cancelled_and_restored_slots_release_each_allocation_once() {
    // Cancellation must release before the second allocation. Restoration
    // must move the same allocation, never duplicate or lose it.
    observe_allocator(
        include_str!("../examples/memory_relationships/owner_slot.hue"),
        2,
        2,
        false,
    );
}

fn observe_allocator(source: &str, requests: usize, releases: usize, fail_first: bool) {
    let clang = if let Some(path) = env::var_os("HUE_TEST_PORTABLE_CLI") {
        PathBuf::from(path)
            .parent()
            .unwrap()
            .join("libexec/llvm-mingw/bin/clang.exe")
    } else {
        PathBuf::from("clang")
    };
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    fs::write(&entry, source).unwrap();
    let check = Session::default().check(&entry, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);

    // Interpose only this test executable's linked allocator calls. Observe
    // real backend cleanup while keeping the production ABI and API intact.
    let wrapper = fixture.0.join("observe.c");
    fs::write(
        &wrapper,
        r#"
#include <assert.h>
#include <stddef.h>
int __real_main(void);
void *__real_malloc(size_t);
void __real_free(void *);
static int active, requests, releases;
static void *live;
void *__wrap_malloc(size_t bytes) {
    if (!active) return __real_malloc(bytes);
    assert(bytes == 4 && !live);
    if (++requests == 1 && FAIL_FIRST) return NULL;
    live = __real_malloc(bytes);
    assert(live);
    return live;
}
void __wrap_free(void *value) {
    if (active) {
        assert(value && value == live);
        ++releases;
        live = NULL;
    }
    __real_free(value);
}
int __wrap_main(void) {
    active = 1;
    int status = __real_main();
    active = 0;
    if (status != 0) return status;
    return requests == EXPECT_REQUESTS && releases == EXPECT_RELEASES && live == NULL ? 0 : 106;
}
"#,
    )
    .unwrap();

    let c = native::emit(&check).unwrap();
    let unit = fixture.0.join("emitted.c");
    fs::write(&unit, format!("{}\n{}", c.header, c.units.join("\n"))).unwrap();
    let executable = fixture.0.join("owner.exe");
    for (profile, release) in [("-O0", false), ("-O2", true)] {
        let cranelift = native::emit_cranelift(&check, release, false).unwrap();
        let object = fixture.0.join("emitted.o");
        fs::write(&object, cranelift.code.bytes).unwrap();
        for input in [&unit, &object] {
            let output = Command::new(&clang)
                .arg(profile)
                .args(["-fno-builtin-malloc", "-fno-builtin-free"])
                .arg(format!("-DEXPECT_REQUESTS={requests}"))
                .arg(format!("-DEXPECT_RELEASES={releases}"))
                .arg(format!("-DFAIL_FIRST={}", u8::from(fail_first)))
                .arg(input)
                .arg(&wrapper)
                .arg("-Wl,--wrap=main,--wrap=malloc,--wrap=free")
                .arg("-o")
                .arg(&executable)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                Command::new(&executable).status().unwrap().code(),
                Some(0),
                "{input:?} {profile}",
            );
        }
    }
}
