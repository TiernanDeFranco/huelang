use hue::{Session, Settings, native};
use std::{env, fs, path::PathBuf, time::SystemTime};

const SHAPE: &str = r#"
trait Shape { fn measure(self: &Self, otherwise: i32) -> i32; }
struct Dot { size: i32 }
struct Bar { width: i32 }
impl Shape for Dot {
    fn measure(self: &Self, otherwise: i32) -> i32 { (*self).size }
}
impl Shape for Bar {
    fn measure(self: &Self, otherwise: i32) -> i32 { (*self).width }
}
"#;

const SCALAR_CONTRACT: &str = r#"
trait Scaled {
    fn scale(self: &Self, width: i32, ready: bool) -> i32
        req: [width > 0 && ready]
        ens: [result >= width];
}
struct Dot { size: i32 }
impl Scaled for Dot {
    fn scale(self: &Dot, factor: i32, enabled: bool) -> i32 { factor }
}
"#;

fn native_contract_source() -> String {
    format!(
        "{}{}",
        SCALAR_CONTRACT.replace("width > 0 && ready", "width > 0"),
        r#"
fn set_width(width: &mut i32) -> bool {
    *width = 0;
    true
}
fn dispatch(shape: &Scaled, mut width: i32) -> i32 req: [width > 0] {
    let before = width;
    let output = shape.scale(width, set_width(&mut width));
    #[assert(output >= before)];
    output
}
fn main() -> i32 {
    let value = Dot { size: 2 };
    dispatch(&value, 7)
}
"#
    )
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = env::temp_dir().join(format!("hue-trait-verify-{}-{stamp}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn source(&self, text: &str) -> PathBuf {
        let path = self.0.join("main.hue");
        fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn dynamic_index_reads_initialized_descriptors_through_a_slice() {
    let fixture = Fixture::new();
    let path = fixture.source(&format!(
        "{SHAPE}{}",
        r#"
fn at(items: &[&Shape], i: usize) -> i32
    req: [i < items.len()]
{ items[i].measure(0) }
fn main() -> i32 {
    let first = Dot { size: 2 };
    let second = Bar { width: 5 };
    let items: [&Shape; 2] = [&first, &second];
    at(&items, 1)
}
"#
    ));
    let check = Session::default().check(&path, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
}

#[test]
fn read_only_trait_iteration_proves_arbitrary_slice_lengths() {
    let fixture = Fixture::new();
    let path = fixture.source(&format!(
        "{SHAPE}{}",
        r#"
pub fn visit(items: &[&Shape]) {
    for item in items { item.measure(0); }
}
pub fn visit_indexed(items: &[&Shape]) {
    let mut i: usize = 0;
    while i < items.len() {
        items[i].measure(0);
        i += 1;
    }
}
"#
    ));
    let check = Session::default().check(&path, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
}

#[test]
fn dynamic_index_retains_possible_receiver_lifetimes() {
    let fixture = Fixture::new();
    let path = fixture.source(&format!(
        "{SHAPE}{}",
        r#"
pub fn inspect(i: usize) -> i32 req: [i < 2] {
    let first = Dot { size: 2 };
    let mut items: [&Shape; 2] = [&first, &first];
    {
        let second = Bar { width: 5 };
        items[1] = &second;
    }
    items[i].measure(0)
}
"#
    ));
    let check = Session::default().check(&path, Settings::default());
    let diagnostic = check
        .diagnostics
        .iter()
        .find(|error| error.code == "HUE-M003");
    assert!(
        diagnostic.is_some_and(
            |error| error.status.as_deref() == Some("UNPROVEN") && error.related.len() >= 2
        ),
        "{:#?}",
        check.diagnostics
    );
}

#[test]
fn narrowed_indexes_exclude_expired_descriptors() {
    let fixture = Fixture::new();
    let path = fixture.source(&format!(
        "{SHAPE}{}",
        r#"
pub fn inspect(i: usize) -> i32 req: [1 <= i, i < 3] {
    let first = Dot { size: 2 };
    let mut items: [&Shape; 3] = [&first, &first, &first];
    {
        let second = Bar { width: 5 };
        items[0] = &second;
    }
    items[i].measure(0)
}
"#
    ));
    let check = Session::default().check(&path, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
}

#[test]
fn later_method_argument_can_destroy_the_receiver() {
    let fixture = Fixture::new();
    let path = fixture.source(&format!(
        "{SHAPE}{}",
        r#"
fn destroy(owner: @Dot) -> i32 { ~owner; 0 }
@fn main() -> i32 {
    let result = try_alloc@(Dot { size: 3 });
    if result == None { return 0; }
    let owner = result.inner();
    let shape: &Shape = &*owner;
    shape.measure(destroy(owner))
}
"#
    ));
    let check = Session::default().check(&path, Settings::default());
    assert!(
        check
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M003"),
        "{:#?}",
        check.diagnostics
    );
}

#[test]
fn read_footprints_propagate_to_outer_calls() {
    let fixture = Fixture::new();
    let path = fixture.source(&format!(
        "{SHAPE}{}",
        r#"
fn raw_read(shape: &Shape) -> i32 { shape.measure(0) }
pub fn quiet(value: &Dot) -> i32 {
    let erased: &Shape = value;
    raw_read(erased)
}
"#
    ));
    let check = Session::default().check(&path, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let quiet = check
        .functions
        .iter()
        .find(|f| f.signature.name == "quiet")
        .unwrap();
    assert_eq!(check.reports[quiet.id].read_footprint.reads[0].parameter, 0);
}

#[test]
fn verified_static_writes_are_ineligible_for_a_borrowed_witness() {
    let fixture = Fixture::new();
    let implementation = SHAPE.replace("(*self).size", "seen = true; (*self).size");
    let path = fixture.source(&format!(
        "{implementation}{}",
        r#"
static mut seen: bool = false;
fn main() -> i32 {
    let value = Dot { size: 3 };
    let shape: &Shape = &value;
    shape.measure(0)
}
"#
    ));
    let check = Session::default().check(&path, Settings::default());
    assert!(
        check
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M023"),
        "{:#?}",
        check.diagnostics
    );
}

#[test]
fn changed_witness_cannot_use_a_cached_pack_proof() {
    let fixture = Fixture::new();
    let source = format!(
        "{SHAPE}{}",
        r#"
fn main() -> i32 {
    let value = Dot { size: 2 };
    let shape: &Shape = &value;
    shape.measure(0)
}
"#
    );
    let path = fixture.source(&source);
    let proofs = fixture.0.join("proofs.json");
    let settings = Settings::default();
    let mut warm = Session::default();
    warm.set_proof_cache_path(proofs.clone());
    let check = warm.check(&path, settings);
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(proofs.is_file());
    fixture.source(&source.replace("(*self).size }", "(*self).size + 1 }"));
    let cached = warm.check(&path, settings);
    let mut persistent = Session::default();
    persistent.set_proof_cache_path(proofs);
    let reopened = persistent.check(&path, settings);
    let clean = Session::default().check(&path, settings);
    assert!(
        clean
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M023"),
        "{:#?}",
        clean.diagnostics
    );
    assert_eq!(cached.diagnostics, clean.diagnostics);
    assert_eq!(reopened.diagnostics, clean.diagnostics);
}

#[test]
fn erased_calls_prove_scalar_requirements_and_reuse_verified_guarantees() {
    let fixture = Fixture::new();
    let path = fixture.source(&format!(
        "{SCALAR_CONTRACT}{}",
        r#"
fn guarded(shape: &Scaled, width: i32, ready: bool) -> i32 {
    if width > 0 && ready {
        let output = shape.scale(width, ready);
        #[assert(output >= width)];
        return output;
    }
    0
}
fn main() -> i32 {
    let value = Dot { size: 2 };
    guarded(&value, 7, true)
}
"#
    ));
    let check = Session::default().check(&path, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
}

#[test]
fn erased_call_diagnostics_distinguish_a_false_clause_from_missing_evidence() {
    let fixture = Fixture::new();
    for (argument, expected) in [("0", "VIOLATION"), ("width", "UNPROVEN")] {
        let path = fixture.source(&format!(
            "{SCALAR_CONTRACT} pub fn unchecked(shape: &Scaled, width: i32) -> i32 {{ shape.scale({argument}, true) }}"
        ));
        let check = Session::default().check(&path, Settings::default());
        let diagnostic = check.diagnostics.iter().find(|d| d.code == "HUE-M009");
        assert!(
            diagnostic.is_some_and(|d| {
                d.status.as_deref() == Some(expected)
                    && d.required
                        .iter()
                        .any(|condition| condition.contains("width > 0"))
                    && d.known.iter().any(|facts| facts.contains("width"))
                    && d.related
                        .iter()
                        .any(|related| related.message == "Trait method requirement declared here")
                    && d.help.iter().any(|help| {
                        if expected == "VIOLATION" {
                            help.contains("Correct")
                        } else {
                            help.contains("Guard")
                        }
                    })
            }),
            "{:#?}",
            check.diagnostics
        );
    }
}

#[test]
fn erased_requirements_use_argument_values_captured_before_later_mutation() {
    let fixture = Fixture::new();
    let contract = SCALAR_CONTRACT.replace("width > 0 && ready", "width > 0");
    for (initial, updated, expected) in [("7", "0", None), ("0", "4", Some("VIOLATION"))] {
        let source = r#"
fn set_width(width: &mut i32) -> bool {
    *width = UPDATED;
    true
}
fn main() -> i32 {
    let value = Dot { size: 2 };
    let erased: &Scaled = &value;
    let mut width: i32 = INITIAL;
    let output = erased.scale(width, set_width(&mut width));
    #[assert(output >= INITIAL)];
    output
}
"#;
        let source = source
            .replace("INITIAL", initial)
            .replace("UPDATED", updated);
        let path = fixture.source(&format!("{contract}{source}"));
        let check = Session::default().check(&path, Settings::default());
        if let Some(status) = expected {
            assert!(
                check
                    .diagnostics
                    .iter()
                    .any(|d| d.code == "HUE-M009" && d.status.as_deref() == Some(status)),
                "{:#?}",
                check.diagnostics
            );
        } else {
            assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
        }
    }
}

#[test]
fn erased_caller_requirements_invalidate_cached_dispatch_proofs() {
    let fixture = Fixture::new();
    let source = format!(
        "{SCALAR_CONTRACT}{}",
        r#"
fn call_erased(shape: &Scaled) -> i32 { shape.scale(3, true) }
fn main() -> i32 {
    let value = Dot { size: 2 };
    call_erased(&value)
}
"#
    );
    let path = fixture.source(&source);
    let proofs = fixture.0.join("contract-proofs.json");
    let settings = Settings::default();
    let mut warm = Session::default();
    warm.set_proof_cache_path(proofs.clone());
    let original = warm.check(&path, settings);
    assert!(
        original.diagnostics.is_empty(),
        "{:#?}",
        original.diagnostics
    );
    assert!(proofs.is_file());

    fixture.source(&source.replace("width > 0", "width > 3"));
    let changed = warm.check(&path, settings);
    let mut reopened = Session::default();
    reopened.set_proof_cache_path(proofs);
    let cached = reopened.check(&path, settings);
    let clean = Session::default().check(&path, settings);
    assert!(
        clean
            .diagnostics
            .iter()
            .any(|d| d.code == "HUE-M009" && d.status.as_deref() == Some("VIOLATION")),
        "{:#?}",
        clean.diagnostics
    );
    assert_eq!(changed.diagnostics, clean.diagnostics);
    assert_eq!(cached.diagnostics, clean.diagnostics);
}

#[test]
fn erased_caller_requirements_cannot_depend_on_receiver_representation() {
    let fixture = Fixture::new();
    let path = fixture.source(
        r#"
trait Scaled {
    spec fn limit(self: &Self) -> i32;
    fn scale(self: &Self, width: i32) -> i32 req: [width <= self.limit()];
}
pub fn rejected(shape: &Scaled) {}
"#,
    );
    let check = Session::default().check(&path, Settings::default());
    assert!(
        check.diagnostics.iter().any(|d| {
            d.code == "HUE-T047" && d.reason.iter().any(|r| r.contains("Receiver-dependent"))
        }),
        "{:#?}",
        check.diagnostics
    );
}

#[test]
fn erased_witness_cannot_strengthen_inherited_requirements() {
    let fixture = Fixture::new();
    let stronger = SCALAR_CONTRACT.replace(
        "enabled: bool) -> i32 { factor }",
        "enabled: bool) -> i32 req: [factor > 7] { factor }",
    );
    let path = fixture.source(&format!("{stronger} fn main() {{}}"));
    let check = Session::default().check(&path, Settings::default());
    assert!(
        check.diagnostics.iter().any(|d| {
            d.code == "HUE-R010" && d.required.iter().any(|r| r.contains("trait requirements"))
        }),
        "{:#?}",
        check.diagnostics
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn erased_contract_evidence_does_not_change_native_emission() {
    let fixture = Fixture::new();
    let source = native_contract_source();
    let path = fixture.source(&source);
    let check = Session::default().check(&path, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let c = native::emit_with_limit(&check, 1).unwrap();
    let object = native::emit_cranelift(&check, true, true).unwrap();
    let ir = object.code.ir.unwrap();
    let dispatch = ir
        .split_once("; dispatch (hue_f")
        .unwrap()
        .1
        .split("\n; ")
        .next()
        .unwrap();
    // Verified acyclic methods are inlined in release; development retains
    // the direct devirtualized calls. Preserve both structural guarantees.
    let dev = native::emit_cranelift(&check,false,true).unwrap().code.ir.unwrap();
    let dev_dispatch=dev.split_once("; dispatch (hue_f").unwrap().1.split("\n; ").next().unwrap();
    assert_eq!(dev_dispatch.matches("call fn").count(),2,"{dev_dispatch}");
    assert!(!dev_dispatch.contains("call_indirect"));
    assert_eq!(dispatch.matches("call fn").count(),0,"{dispatch}");
    assert!(dispatch.contains("load.i32") && dispatch.contains("store "), "{dispatch}");
    assert!(!dispatch.contains("call_indirect"), "{dispatch}");

    let without_proofs = source
        .replace("#[assert(output >= before)];", "")
        .replace("req: [width > 0]", "")
        .replace("ens: [result >= width]", "");
    let path = fixture.source(&without_proofs);
    let check_without_proofs = Session::default().check(&path, Settings::default());
    assert!(
        check_without_proofs.diagnostics.is_empty(),
        "{:#?}",
        check_without_proofs.diagnostics
    );
    let c_without_proofs = native::emit_with_limit(&check_without_proofs, 1).unwrap();
    let object_without_proofs = native::emit_cranelift(&check_without_proofs, true, true).unwrap();
    assert_eq!(c.header, c_without_proofs.header);
    assert_eq!(c.units, c_without_proofs.units);
    assert_eq!(ir, object_without_proofs.code.ir.unwrap());
}

#[test]
#[ignore = "requires packaged Windows Hue or host C compiler"]
fn erased_contract_call_evaluates_native_arguments_in_hue_order() {
    let compiler = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI to packaged hue.exe"),
    };
    let fixture = Fixture::new();
    let path = fixture.source(&native_contract_source());
    for backend in ["c", "cranelift"] {
        let executable = fixture.0.join(format!("{backend}-scalar-contract.exe"));
        let output = std::process::Command::new(&compiler)
            .current_dir(&fixture.0)
            .arg("build")
            .arg(&path)
            .args(["--backend", backend, "--out"])
            .arg(&executable)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            std::process::Command::new(executable)
                .status()
                .unwrap()
                .code(),
            Some(7),
            "{backend}"
        );
    }
}
