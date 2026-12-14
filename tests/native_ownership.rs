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
    observe_native(
        source,
        requests,
        releases,
        fail_first,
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
    );
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn text_growth_and_partial_table_failures_release_each_allocation_once() {
    let source = r#"
use std::string::String;
#static_map[i32, ("a", 1), ("b", 2)]
struct Codes { marker: bool }

@fn main() -> i32 {
    let made = String::from@("ab");
    if made == None { return 1; }
    let mut owner = made.inner();
    let view = owner.as_string();
    if owner.try_append@(view) { return 2; }
    if owner.capacity() != 2 || owner.len() != 2 || view.bytes()[1] != 98 { return 3; }
    if !owner.try_append@(view) { return 4; }
    if owner.as_string().bytes()[3] != 98 { return 5; }
    ~owner;
    let codes = Codes { marker: false };
    if codes.to_hash_map@() != None { return 6; }
    if codes.to_hash_map@() != None { return 7; }
    let ok = codes.to_hash_map@();
    if ok == None { return 8; }
    let mut table = ok.inner();
    if !table.try_insert@("c", 3) { return 9; }
    if (table.remove("b") ?? 0) != 2 { return 10; }
    if (table.get("a") ?? 0) != 1 { return 11; }
    0
}
"#;
    // Decline growth, the first bucket array (after key copy), and the
    // second key of a conversion that already owns one complete entry.
    observe_tracked(
        source,
        12,
        9,
        "requests == 2 || requests == 5 || requests == 8",
    );
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn slot_backed_maps_do_not_fall_back_to_the_host_allocator() {
    observe_tracked(
        include_str!("../examples/hash_map/custom_allocator.hue"),
        0,
        0,
        "1",
    );
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn owned_entries_and_nested_records_release_exactly_once() {
    let source = r#"
use std::collections::HashMap;
use std::string::String;
struct Leaf { number: @i32, name: @String }
struct Root { leaf: Leaf, entries: HashMap<@String> }
fn transfer(root: Root) -> Root { root }

@fn main() -> i32 {
    let mut entries: HashMap<@String> = HashMap::new();
    let a = String::from@("first");
    if a == None { return 1; }
    // Third request fails after a key copy. Both the key and incoming owner die.
    if entries.try_insert@("k", a.inner()) { return 2; }
    if entries.len() != 0 { return 3; }
    let b = String::from@("second");
    if b == None { return 4; }
    if !entries.try_insert@("k", b.inner()) { return 5; }
    let c = String::from@("third");
    if c == None { return 6; }
    if !entries.try_insert@("k", c.inner()) { return 7; }
    let d = String::from@("fourth");
    if d == None { return 8; }
    if !entries.try_insert@("j", d.inner()) { return 9; }
    let name = entries.remove("k");
    if name == None { return 10; }
    let number = try_alloc@(123);
    if number == None { return 11; }
    let leaf = Leaf { number: number.inner(), name: name.inner() };
    let root = Root { leaf: leaf, entries: entries };
    let moved = transfer(root);
    ~moved;
    0
}
"#;
    observe_tracked(source, 10, 9, "requests == 3");
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn rehash_moves_owned_values_and_rolls_back_failed_growth() {
    let mut source = String::from(
        r#"
use std::collections::HashMap;
use std::string::String;
@fn main() -> i32 {
    let mut map: HashMap<@String> = HashMap::new();
"#,
    );
    for i in 0..8 {
        if i == 6 {
            // Six entries fill the first table to its growth threshold.
            source.push_str(
                r#"
    let failed = String::from@("discard");
    if failed == None { return 70; }
    if map.try_insert@("seventh", failed.inner()) { return 71; }
    if map.len() != 6 || map.contains_key("seventh") { return 72; }
"#,
            );
        }
        source.push_str(&format!(
            r#"
    let name{i} = String::from@("text{i}");
    if name{i} == None {{ return 1; }}
    if !map.try_insert@("key{i}", name{i}.inner()) {{ return 2; }}
"#
        ));
    }
    for i in 0..8 {
        source.push_str(&format!(
            r#"
    let view{i} = map.get("key{i}") ?? "";
    if view{i}.len() != 5 || view{i}.bytes()[4] != {} {{ return 3; }}
"#,
            48 + i
        ));
    }
    source.push_str("0 }");
    // Fail only the first replacement bucket array. The next growth succeeds.
    observe_tracked(&source, 21, 20, "requests == 16");
}

fn observe_tracked(source: &str, requests: usize, releases: usize, failure: &str) {
    let wrapper = r#"
#include <assert.h>
#include <stddef.h>
int __real_main(void);
void *__real_malloc(size_t);
void *__real_calloc(size_t, size_t);
void __real_free(void *);
static int active, requests, releases, count;
static void *live[32];
static int refuse(void) {
    ++requests;
    return FAIL_REQUEST;
}
static void *remember(void *p) {
    assert(p && count < 32);
    live[count++] = p;
    return p;
}
void *__wrap_malloc(size_t n) {
    if (!active) return __real_malloc(n);
    return refuse() ? NULL : remember(__real_malloc(n));
}
void *__wrap_calloc(size_t n, size_t size) {
    if (!active) return __real_calloc(n, size);
    return refuse() ? NULL : remember(__real_calloc(n, size));
}
void __wrap_free(void *p) {
    if (active && p) {
        int i = 0;
        while (i < count && live[i] != p) ++i;
        assert(i < count);
        live[i] = live[--count];
        ++releases;
    }
    __real_free(p);
}
int __wrap_main(void) {
    active = 1;
    int status = __real_main();
    active = 0;
    if (status) return status;
    return requests == EXPECT_REQUESTS && releases == EXPECT_RELEASES && !count ? 0 : 106;
}"#
    .replace("FAIL_REQUEST", failure);
    observe_native(source, requests, releases, false, &wrapper);
}

fn observe_native(
    source: &str,
    requests: usize,
    releases: usize,
    fail_first: bool,
    wrapper_source: &str,
) {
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
    fs::write(&wrapper, wrapper_source).unwrap();

    let c = native::emit(&check).unwrap();
    let unit = fixture.0.join("emitted.c");
    fs::write(&unit, format!("{}\n{}", c.header, c.units.join("\n"))).unwrap();
    let executable = fixture.0.join("owner.exe");
    for (profile, release) in [("-O0", false), ("-O2", true)] {
        let cranelift = native::emit_cranelift(&check, release, false).unwrap();
        let object = fixture.0.join("emitted.o");
        fs::write(&object, cranelift.code.bytes).unwrap();
        for (input, program) in [(&unit, &c), (&object, &cranelift.foreign)] {
            fs::write(fixture.0.join("program.h"), &program.header).unwrap();
            let helpers: Vec<_> = program
                .foreign_units
                .iter()
                .enumerate()
                .map(|(id, unit)| {
                    let path = fixture.0.join(format!("helper{id}.c"));
                    fs::write(&path, &unit.text).unwrap();
                    path
                })
                .collect();
            let wrap = if wrapper_source.contains("__wrap_calloc") {
                "-Wl,--wrap=main,--wrap=malloc,--wrap=calloc,--wrap=free"
            } else {
                "-Wl,--wrap=main,--wrap=malloc,--wrap=free"
            };
            let output = Command::new(&clang)
                .arg(profile)
                .args([
                    "-fno-builtin-malloc",
                    "-fno-builtin-calloc",
                    "-fno-builtin-free",
                ])
                .arg(format!("-DEXPECT_REQUESTS={requests}"))
                .arg(format!("-DEXPECT_RELEASES={releases}"))
                .arg(format!("-DFAIL_FIRST={}", u8::from(fail_first)))
                .arg(input)
                .args(&helpers)
                .arg(&wrapper)
                .arg(wrap)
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
