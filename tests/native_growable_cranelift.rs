#![cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]

use hue::{Session, Settings, native};
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

const SOURCE: &str = r#"
struct Record { code: i32, padding: i32 }

@fn main() -> i32 {
    let mut items: @[Record] = @[];
    if !items.try_push@(Record { code: 11, padding: 2 }) { return 20; }
    if !items.try_push@(Record { code: 12, padding: 3 }) { return 21; }
    if !items.try_push@(Record { code: 13, padding: 4 }) { return 22; }
    if !items.try_push@(Record { code: 14, padding: 5 }) { return 23; }
    let old = items[0..1];
    if !items.try_push@(items[0]) {
        return old[0].code;
    }
    let moved = items;
    if moved.len() != 5 { return 30; }
    if moved[4].padding != 2 { return 31; }
    moved[4].code - 11
}
"#;

const INLINE_TRAITS: &str = r#"
trait Shape { fn measure(self: &Self) -> i32; }
struct Dot { radius: i32 }
[#align: { 16 }]
struct Rectangle { width: i32 }
impl Shape for Dot { fn measure(self: &Dot) -> i32 { (*self).radius } }
impl Shape for Rectangle { fn measure(self: &Rectangle) -> i32 { (*self).width } }

fn measure(shape: &Shape) -> i32 { shape.measure() }

@fn main() -> i32 {
    let first: Shape = Dot { radius: 12 };
    if first.measure() != 12 { return 1; }
    let mut items: @[Shape] = @[];
    if !items.try_push@(first) { return 2; }
    if !items.try_push@(Rectangle { width: 21 }) { return 3; }
    let reference: &Shape = &items[1];
    let moved = items;
    if measure(reference) != 21 { return 4; }
    if moved[0].measure() != 12 { return 5; }
    0
}
"#;

const ALLOCATOR_PROBE: &str = r#"
#include <assert.h>
#include <stdlib.h>
#include <string.h>

int __real_main(void);
void __real_free(void *);
static int active, requests, refuse, releases;
static void *backing;

void *__wrap_realloc(void *old, size_t bytes) {
    assert(active && old == backing && ++requests <= 2);
    assert(bytes == (requests == 1 ? 32 : 64));
    if (refuse == requests) return NULL;
    void *next = malloc(bytes);
    assert(next && next != backing);
    if (old) {
        memcpy(next, old, 32);
        memset(old, 0x5a, 32);
        __real_free(old);
    }
    backing = next;
    return next;
}

void __wrap_free(void *pointer) {
    if (active) {
        assert(pointer && pointer == backing);
        backing = NULL;
        ++releases;
    }
    __real_free(pointer);
}

int __wrap_main(void) {
    const char *scenario = getenv("HUE_GROWABLE_REFUSE");
    refuse = scenario ? *scenario - '0' : 0;
    active = 1;
    int status = __real_main();
    active = 0;
    assert(!backing);
    if (refuse == 1) return status == 20 && requests == 1 && releases == 0 ? 0 : 90;
    if (refuse == 2) return status == 11 && requests == 2 && releases == 1 ? 0 : 91;
    return status == 0 && requests == 2 && releases == 1 ? 0 : 92;
}
"#;

#[test]
fn proved_spare_slots_skip_the_growth_code() {
    let work = Fixture::new();
    let check = work.checked(SOURCE);
    let ir = format!("{:#?}", native::optimized_ir(&check).unwrap());
    assert_eq!(ir.matches("PushWithinCapacity").count(), 3, "{ir}");
    let c = native::emit_with_limit(&check, 1).unwrap();
    assert_eq!(c.units[0].matches("realloc(").count(), 2, "{}", c.units[0]);
}

#[test]
fn emits_growable_header_and_aggregate_snapshot() {
    let work = Fixture::new();
    let check = work.checked(SOURCE);
    let object = native::emit_cranelift(&check, false, true).unwrap().code;
    assert!(!object.bytes.is_empty());
    let ir = object.ir.unwrap();
    assert!(
        ir.contains("explicit_slot") && ir.contains("load.i64") && ir.contains("call fn"),
        "{ir}"
    );
}

#[test]
fn inline_trait_growth_keeps_aligned_payloads_and_witness_dispatch() {
    let work = Fixture::new();
    let check = work.checked(INLINE_TRAITS);
    let object = native::emit_cranelift(&check, true, true).unwrap().code;
    assert!(!object.bytes.is_empty());
    let ir = object.ir.unwrap();
    assert!(
        ir.contains("explicit_slot 32, align = 16")
            && ir.contains("call_indirect")
            && ir.contains("load.i64"),
        "{ir}"
    );
}

#[test]
#[ignore = "requires bundled Windows Clang or a GNU-compatible host linker with --wrap"]
fn aggregate_append_survives_relocation_and_refusal() {
    let clang = if let Some(path) = env::var_os("HUE_TEST_PORTABLE_CLI") {
        PathBuf::from(path)
            .parent()
            .unwrap()
            .join("libexec/llvm-mingw/bin/clang.exe")
    } else {
        PathBuf::from("clang")
    };
    let work = Fixture::new();
    let check = work.checked(SOURCE);
    let probe = work.0.join("observe.c");
    let source = work.0.join("growable.c");
    let object = work.0.join("growable.o");
    let binary = work.0.join("growable.exe");
    fs::write(&probe, ALLOCATOR_PROBE).unwrap();
    let c = native::emit_with_limit(&check, 1).unwrap();
    fs::write(&source, format!("{}\n{}", c.header, c.units[0])).unwrap();
    for (profile, release) in [("-O0", false), ("-O2", true)] {
        let code = native::emit_cranelift(&check, release, false).unwrap().code;
        fs::write(&object, code.bytes).unwrap();
        for input in [&source, &object] {
            let linked = Command::new(&clang)
                .args([profile, "-fno-builtin-realloc", "-fno-builtin-free"])
                .arg(input)
                .arg(&probe)
                .arg("-Wl,--wrap=main,--wrap=realloc,--wrap=free")
                .arg("-o")
                .arg(&binary)
                .output()
                .unwrap();
            assert!(
                linked.status.success(),
                "{input:?}: {}",
                String::from_utf8_lossy(&linked.stderr)
            );
            for refusal in ["0", "1", "2"] {
                let status = Command::new(&binary)
                    .env("HUE_GROWABLE_REFUSE", refusal)
                    .status()
                    .unwrap();
                assert_eq!(status.code(), Some(0), "{input:?} {release} {refusal}");
            }
        }
    }
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let clock = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = env::temp_dir().join(format!(
            "hue-native-growable-cranelift-{}-{clock}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn checked(&self, source: &str) -> hue::Check {
        let path = self.0.join("main.hue");
        fs::write(&path, source).unwrap();
        let check = Session::default().check(&path, Settings::default());
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
        check
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
