#![cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
use hue::{Check, Session, Settings, native};
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};
fn source() -> &'static str {
    include_str!("../examples/owned_enum_local/main.hue")
}
fn branch_source() -> &'static str {
    include_str!("../examples/owned_enum_local/branches.hue")
}
fn extraction_source() -> &'static str {
    include_str!("../examples/owned_enum_local/extraction.hue")
}
fn boundary_source() -> &'static str {
    include_str!("../examples/owned_enum_local/boundary.hue")
}
fn borrow_source() -> &'static str {
    include_str!("../examples/owned_enum_local/borrow.hue")
}
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let p = env::temp_dir().join(format!(
            "hue-owned-enum-{}-{}-{}",
            std::process::id(),
            SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn check(&self, s: &str) -> Check {
        let p = self.0.join("main.hue");
        fs::write(&p, s).unwrap();
        Session::default().check(&p, Settings::default())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn local_owning_enum_moves_and_drops_only_active_variant() {
    let f = Fixture::new();
    let check = f.check(source());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(native::emit(&check).is_ok());
    assert!(native::emit_cranelift(&check, true, false).is_ok());
    let branch = f.check(branch_source());
    assert!(branch.diagnostics.is_empty(), "{:#?}", branch.diagnostics);
    assert!(native::emit(&branch).is_ok());
    assert!(native::emit_cranelift(&branch, true, false).is_ok());
    let invalid = f.check(&source().replace("\r\n", "\n").replacen(
        "let moved=value;\n    ~moved;",
        "let moved=value; if value is Storage::Heap {return 3;} ~moved;",
        1,
    ));
    assert!(!invalid.diagnostics.is_empty());
}
#[test]
fn consuming_narrowing_transfers_only_proven_active_payload() {
    let f = Fixture::new();
    let checked = f.check(extraction_source());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked, true, false).is_ok());
    let bad = f.check(&extraction_source().replace(
        "let narrowed:Storage::Heap=value;",
        "let narrowed:Storage::Inline=value;",
    ));
    assert!(!bad.diagnostics.is_empty());
    let bad = f.check(&extraction_source().replace(
        "~narrowed;",
        "~narrowed; if value is Storage::Heap {return 9;}",
    ));
    assert!(!bad.diagnostics.is_empty());
}
#[test]
fn by_value_enum_calls_track_potential_ownership_and_active_variants() {
    let f = Fixture::new();
    let checked = f.check(boundary_source());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked, true, false).is_ok());
    let bad = f.check(&boundary_source().replace("if value is Storage::Heap {", "if true {"));
    assert!(!bad.diagnostics.is_empty());
}
#[test]
fn shared_narrowing_preserves_owner_and_checks_variant_liveness() {
    let f = Fixture::new();
    let checked = f.check(borrow_source());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked, true, false).is_ok());
    for bad in [
        borrow_source().replace("if *value is Storage::Heap {", "if true {"),
        borrow_source().replace("~value;", "~value; if narrowed.0.len()==0 {return 9;}"),
        borrow_source().replace(
            "let heap:&Storage::Heap=value;",
            "let heap:&mut Storage::Heap=value;",
        ),
        String::from(
            "enum E{Inline(i32),Heap(@i32)} @fn main()->i32 {let mut v:E=E::Inline(7); let p:&E::Inline=&v; let x=try_alloc@(42); if x==None{return 1;} v=E::Heap(x.inner()); p.0}",
        ),
    ] {
        let rejected = f.check(&bad);
        assert!(!rejected.diagnostics.is_empty(), "{bad}");
    }
}
#[test]
fn unit_variant_boundary_transfers_but_shared_parent_reference_stays_rejected() {
    let f = Fixture::new();
    let check = f.check("enum E{Empty,Heap(@i32)} fn pass(value:E)->E {value} fn main(){}");
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let rejected = f.check("enum E{Empty,Heap(@i32)} fn inspect(value:&E){} fn main(){}");
    assert!(rejected.diagnostics.iter().any(|d| d.code == "HUE-M090"), "{:#?}", rejected.diagnostics);
}
const PROBE: &str = r#"
#include <assert.h>
#include <stdlib.h>
int __real_main(void);
void *__real_malloc(size_t);
void __real_free(void *);
static int active, refusal, requests, frees;
static void *payload;
void *__wrap_malloc(size_t bytes) {
    if (!active) return __real_malloc(bytes);
    assert(bytes && !payload);
    if (++requests == refusal) return NULL;
    payload=__real_malloc(bytes); assert(payload); return payload;
}
void __wrap_free(void *address) {
    if (active) { assert(address && address==payload); payload=NULL; ++frees; }
    __real_free(address);
}
int __wrap_main(void) {
    const char *scenario=getenv("HUE_ENUM_REFUSAL"); refusal=scenario?*scenario-'0':0;
    active=1; int status=__real_main(); active=0;
    assert(!payload);
    assert(requests==(refusal?refusal:2)); assert(frees==(refusal?refusal-1:2));
    return status==(refusal?10+refusal:0)?0:90;
}
"#;
#[test]
#[ignore = "requires packaged clang"]
fn active_variant_native_allocator_oracle() {
    let f = Fixture::new();
    let left = boundary_source().replace("choose(p.inner(),false)", "choose(p.inner(),true)");
    for fixture in [
        source(),
        branch_source(),
        extraction_source(),
        boundary_source(),
        &left,
        borrow_source(),
    ] {
        let check = f.check(fixture);
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
        let cli = PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").unwrap());
        let clang = cli
            .parent()
            .unwrap()
            .join("libexec/llvm-mingw/bin/clang.exe");
        let observer = f.0.join("probe.c");
        let source = f.0.join("enum.c");
        let object = f.0.join("enum.o");
        let out = f.0.join("enum.exe");
        let c = native::emit_with_limit(&check, 1).unwrap();
        fs::write(&source, format!("{}\n{}", c.header, c.units[0])).unwrap();
        fs::write(&observer, PROBE).unwrap();
        fs::write(f.0.join("program.h"), &c.header).unwrap();
        let foreign: Vec<_> = c
            .foreign_units
            .iter()
            .enumerate()
            .map(|(i, unit)| {
                let path = f.0.join(format!("support{i}.c"));
                fs::write(&path, &unit.text).unwrap();
                path
            })
            .collect();
        for (profile, release) in [("-O0", false), ("-O2", true)] {
            fs::write(
                &object,
                native::emit_cranelift(&check, release, false)
                    .unwrap()
                    .code
                    .bytes,
            )
            .unwrap();
            for input in [&source, &object] {
                let linked = Command::new(&clang)
                    .args([profile, "-fno-builtin-malloc", "-fno-builtin-free"])
                    .arg(input)
                    .arg(&observer)
                    .args(&foreign)
                    .arg("-Wl,--wrap=main,--wrap=malloc,--wrap=free")
                    .arg("-o")
                    .arg(&out)
                    .output()
                    .unwrap();
                assert!(
                    linked.status.success(),
                    "{}",
                    String::from_utf8_lossy(&linked.stderr)
                );
                for refusal in ["0", "1", "2"] {
                    assert_eq!(
                        Command::new(&out)
                            .env("HUE_ENUM_REFUSAL", refusal)
                            .status()
                            .unwrap()
                            .code(),
                        Some(0)
                    );
                }
            }
        }
    }
}
