#![cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]

use hue::{Check, Session, Settings, native};
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

fn example() -> Check {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/shared_elision");
    let check = Session::default().check(&path, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    check
}

fn branch_example(atomic: bool) -> Check {
    let source = include_str!("../examples/shared_cfg_elision/main.hue");
    let source = if atomic {
        source.replace("try_local", "try_atomic")
    } else {
        source.to_owned()
    };
    // The checked program owns the source snapshot; no files are needed for emit.
    let check = Work::new().check(&source);
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    check
}

#[test]
fn anchored_shared_handle_crosses_two_arms_and_their_join() {
    for atomic in [false, true] {
        let check = branch_example(atomic);
        let across = check
            .functions
            .iter()
            .find(|f| f.signature.name == "across")
            .unwrap();
        let raw = format!("{across:#?}");
        assert!(raw.contains("Share,") && raw.contains("Branch"), "{raw}");
        let optimized = format!("{:#?}", native::optimized_ir(&check).unwrap());
        assert!(!optimized.contains("Shared("), "{optimized}");
        assert!(optimized.contains("Owner("));
        let c = native::emit_with_limit(&check, 1).unwrap();
        assert_eq!(c.units[0].matches("malloc(").count(), 1);
        let native = native::emit_cranelift(&check, true, true).unwrap();
        assert!(!native.code.ir.unwrap().contains("atomic_"));
    }
}

#[test]
fn owner_drop_on_a_branch_does_not_elide_an_extended_lifetime() {
    let work = Work::new();
    let check = work.check(
        r#"
        use std::memory::Shared;
        @fn across(flag:bool)->i32 {
            let pending=Shared::try_local@(42);
            if pending==None {return 9;}
            let owner=pending.inner();
            let temporary=owner.share();
            if flag {~owner; let v=*temporary.borrow(); ~temporary; return v;}
            ~temporary;
            ~owner;
            0
        }
        @fn main()->i32 {across@(true)}
    "#,
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(native::emit(&check).is_err());
    assert!(native::emit_cranelift(&check, true, false).is_err());
}

#[test]
fn anchored_loop_and_balanced_releases_join_safely() {
    let fixture = Work::new();
    for body in [
        "let mut result=0; for i in 0..2 {result=*temporary.borrow();} ~temporary; ~owner; result",
        "let result=if flag {let v=*temporary.borrow(); ~temporary; v} else {let v=*temporary.borrow(); ~temporary; v}; ~owner; result",
    ] {
        let check=fixture.check(&format!("use std::memory::Shared; @fn across(flag:bool)->i32 {{let p=Shared::try_local@(42); if p==None {{return 9;}} let owner=p.inner(); let temporary=owner.share(); {body}}} @fn main()->i32 {{across@(true)}}"));
        assert!(
            check.diagnostics.is_empty(),
            "{body}: {:#?}",
            check.diagnostics
        );
        assert!(native::emit(&check).is_ok(), "{body}");
        assert!(
            native::emit_cranelift(&check, true, false).is_ok(),
            "{body}"
        );
    }
}

#[test]
fn thread_confined_handles_use_unique_allocation_ir() {
    let check = example();
    let main = check
        .functions
        .iter()
        .find(|function| function.signature.name == "main")
        .unwrap();
    let before = format!("{main:#?}");
    assert!(before.contains("Shared("));
    assert!(before.contains("Share,"));
    let optimized = format!("{:#?}", native::optimized_ir(&check).unwrap());
    assert!(!optimized.contains("Shared("), "{optimized}");
    assert!(optimized.contains("Owner("), "{optimized}");
    let c = native::emit_with_limit(&check, 1).unwrap();
    assert_eq!(c.units[0].matches("malloc(").count(), 2);
    let object = native::emit_cranelift(&check, true, true).unwrap();
    assert!(!object.code.bytes.is_empty());
    let ir = object.code.ir.unwrap();
    assert!(!ir.contains("atomic_"), "{ir}");
}

#[test]
fn observer_and_unanchored_owner_retain_frontend_semantics() {
    let fixture = Work::new();
    for body in [
        "let observer = owner.watch(); ~owner; if observer.upgrade() != None { return 1; }",
        "let extended = owner.share(); ~owner; let value = *extended.borrow(); ~extended; if value != 42 { return 1; }",
        "let first = owner.share(); let second = owner.share(); ~first; ~second;",
    ] {
        let source = format!(
            "use std::memory::Shared;
            @fn main() -> i32 {{
                let pending = Shared::try_local@(42);
                if pending == None {{ return 9; }}
                let owner = pending.inner();
                {body}
                0
            }}"
        );
        let check = fixture.check(&source);
        assert!(
            check.diagnostics.is_empty(),
            "{body}: {:#?}",
            check.diagnostics
        );
        assert!(native::emit(&check).is_err(), "{body}");
        assert!(
            native::emit_cranelift(&check, true, false).is_err(),
            "{body}"
        );
    }
}

#[test]
fn refusal_and_last_owner_lifetime_are_verified() {
    let fixture = Work::new();
    let check = fixture.check(
        "use std::alloc::Refuse;
        use std::memory::Shared;
        @fn main() -> i32 {
            #[allocator(Refuse)]
            let pending = Shared::try_atomic@(42);
            #[assert(pending == None)];
            0
        }",
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let c = native::emit_with_limit(&check, 1).unwrap();
    assert!(!c.units[0].contains("malloc("));
    let check = fixture.check(
        "use std::memory::Shared;
        @fn main() -> i32 {
            let pending = Shared::try_local@(42);
            if pending == None { return 9; }
            let owner = pending.inner();
            let temporary = owner.share();
            let view = temporary.borrow();
            ~temporary;
            ~owner;
            *view
        }",
    );
    assert!(
        check
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M003")
    );
    assert!(native::emit(&check).is_err());
}

#[test]
fn atomic_owner_mode_does_not_make_a_handle_publishable() {
    let fixture = Work::new();
    let check = fixture.check(
        "use std::memory::Shared;
        use std::parallel::JoinedU64;
        use std::parallel::join_u64;
        fn identity(value: u64) -> u64 { value }
        @fn main() -> i32 {
            let initial: u64 = 42;
            let pending = Shared::try_atomic@(initial);
            if pending == None { return 9; }
            let owner = pending.inner();
            let mut joined = JoinedU64 { left: 0, right: 0 };
            join_u64@(identity, owner, identity, 0, &mut joined)
        }",
    );
    assert!(
        check.diagnostics.iter().any(|error| {
            error.code == "HUE-T004" && error.message.contains("Shared<u64, Atomic>")
        }),
        "{:#?}",
        check.diagnostics
    );
}

#[test]
#[ignore = "requires bundled Windows Clang or a GNU-compatible host linker with --wrap"]
fn both_backends_allocate_only_payload_and_free_once() {
    let clang = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .map(|cli| {
            cli.parent()
                .unwrap()
                .join("libexec/llvm-mingw/bin/clang.exe")
        })
        .unwrap_or_else(|| PathBuf::from("clang"));
    for check in [example(), branch_example(false), branch_example(true)] {
        let work = Work::new();
        let observer = work.0.join("observe.c");
        let source = work.0.join("shared.c");
        let object = work.0.join("shared.o");
        let binary = work.0.join("shared.exe");
        let c = native::emit_with_limit(&check, 1).unwrap();
        fs::write(&source, format!("{}\n{}", c.header, c.units[0])).unwrap();
        fs::write(&observer, ALLOCATOR_PROBE).unwrap();
        for (profile, release) in [("-O0", false), ("-O2", true)] {
            let code = native::emit_cranelift(&check, release, false).unwrap().code;
            fs::write(&object, code.bytes).unwrap();
            for input in [&source, &object] {
                let linked = Command::new(&clang)
                    .args([profile, "-fno-builtin-malloc", "-fno-builtin-free"])
                    .arg(input)
                    .arg(&observer)
                    .arg("-Wl,--wrap=main,--wrap=malloc,--wrap=free")
                    .arg("-o")
                    .arg(&binary)
                    .output()
                    .unwrap();
                assert!(
                    linked.status.success(),
                    "{}",
                    String::from_utf8_lossy(&linked.stderr)
                );
                for refusal in ["0", "1", "2"] {
                    let status = Command::new(&binary)
                        .env("HUE_SHARED_REFUSAL", refusal)
                        .status()
                        .unwrap();
                    assert_eq!(
                        status.code(),
                        Some(0),
                        "{input:?}, {profile}, refusal {refusal}"
                    );
                }
            }
        }
    }
}

const ALLOCATOR_PROBE: &str = r#"
#include <assert.h>
#include <stdlib.h>

int __real_main(void);
void *__real_malloc(size_t);
void __real_free(void *);
static int active, refusal, requests, frees;
static void *payload;

void *__wrap_malloc(size_t bytes) {
    if (!active) return __real_malloc(bytes);
    assert(bytes == sizeof(int) && !payload);
    if (++requests == refusal) return NULL;
    payload = __real_malloc(bytes);
    assert(payload);
    return payload;
}

void __wrap_free(void *address) {
    if (active) {
        assert(address && address == payload);
        payload = NULL;
        ++frees;
    }
    __real_free(address);
}

int __wrap_main(void) {
    const char *scenario = getenv("HUE_SHARED_REFUSAL");
    refusal = scenario ? *scenario - '0' : 0;
    active = 1;
    int status = __real_main();
    active = 0;
    assert(!payload);
    assert(requests == (refusal ? refusal : 2));
    assert(frees == (refusal ? refusal - 1 : 2));
    return status == (refusal ? 10 + refusal : 0) ? 0 : 90;
}
"#;

struct Work(PathBuf);

impl Work {
    fn new() -> Self {
        let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path =
            env::temp_dir().join(format!("hue-shared-native-{}-{stamp}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn check(&self, source: &str) -> Check {
        let path = self.0.join("main.hue");
        fs::write(&path, source).unwrap();
        Session::default().check(&path, Settings::default())
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
