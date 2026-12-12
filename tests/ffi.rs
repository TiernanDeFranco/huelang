use hue::{Session, Settings, VerificationStatus, ffi::CAbi};
use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct File(PathBuf);

impl File {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        Self(std::env::temp_dir().join(format!(
            "hue-ffi-{}-{}.hue",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
    }

    fn write(&self, source: &str) {
        fs::write(&self.0, source).unwrap();
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn cli(args: &[&str]) -> (bool, Value) {
    let result = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    let json = serde_json::from_slice(&result.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&result.stderr)));
    (result.status.success(), json)
}

#[test]
fn checked_c_boundaries_keep_trust_visible_at_each_caller() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/valid/ffi.hue");
    let (ok, result) = cli(&["verify", path.to_str().unwrap()]);
    assert!(ok, "{result:#}");
    assert_eq!(result["status"], "CONDITIONAL");
    assert_eq!(
        result["configuration"]["links"].as_array().unwrap().len(),
        2
    );
    assert_eq!(result["configuration"]["c_abi"], "sysv64");
    let rows = result["verification"].as_array().unwrap();
    let row = |name: &str| rows.iter().find(|row| row["function"] == name).unwrap();
    let callee = row("pkg::ffi::summarize");
    assert_eq!(callee["summary"]["status"], "DECLARED");
    assert_eq!(callee["proven"], 0);
    let wrapper = row("pkg::ffi::try_summarize");
    assert_eq!(
        wrapper["foreign_assumptions"][0]["function"],
        "pkg::ffi::summarize"
    );
    assert_eq!(
        row("pkg::ffi::demo")["summary"]["assumes_foreign_contracts"],
        true
    );
    assert_eq!(
        row("pkg::ffi::demo")["summary"]["assumes_allocation_success"],
        false
    );
}

#[test]
fn c_layout_matches_both_target_profiles_and_abi_edits_recheck_types() {
    let file = File::new();
    let source = r"[#c_abi: { PROFILE }]
use std::ffi::CLong;
use std::ffi::CDouble;
[#abi: { C }]
struct Sample { channel: u8, timestamp: CLong, score: CDouble }
fn read() -> CLong { 4294967296 }
";
    let settings = Settings::default();
    let mut session = Session::default();
    file.write(&source.replace("PROFILE", "sysv64"));
    let sysv = session.check(&file.0, settings);
    assert!(sysv.diagnostics.is_empty(), "{:#?}", sysv.diagnostics);
    let sysv = hue::sema::c_layouts(&sysv.project);
    let layout = &sysv[&(0, "Sample".into())];
    assert_eq!(
        (layout.size, layout.align, &layout.offsets[..]),
        (24, 8, &[0, 8, 16][..])
    );
    assert_eq!(session.check(&file.0, settings).cache.misses, 0);
    file.write(&source.replace("PROFILE", "win64"));
    let win = session.check(&file.0, settings);
    assert_eq!(win.diagnostics[0].code, "HUE-T006");
    assert_eq!(
        win.diagnostics,
        Session::default().check(&file.0, settings).diagnostics
    );
    let win = hue::sema::c_layouts(&win.project);
    let layout = &win[&(0, "Sample".into())];
    assert_eq!(
        (layout.size, layout.align, &layout.offsets[..]),
        (16, 8, &[0, 4, 8][..])
    );
}

#[test]
fn invalid_ffi_operations_fail_with_specific_obligations() {
    let file = File::new();
    let mut session = Session::default();
    let buffer = "[#trust: { read_noalloc(data, n) }] ffi fn read(data: ^i32, n: usize);";
    for (source, code, status) in [
        (format!("{buffer} fn wrong() {{ let data = [1, 2]; read(&data, 3); }}"), "HUE-F006", Some("VIOLATION")),
        (format!("{buffer} fn missing(data: &[i32], n: usize) {{ read(data, n); }}"), "HUE-F006", Some("UNPROVEN")),
        ("ffi @fn unknown() -> i32; @fn caller() { unknown@(); }".into(), "HUE-F005", Some("UNPROVEN")),
        ("ffi fn unknown() -> i32; fn caller() { unknown(); }".into(), "HUE-F005", Some("UNPROVEN")),
        ("ffi { [#trust: { read_noalloc(data, n) }] fn wrong(data: ^mut i32, n: usize); }".into(), "HUE-F003", None),
        ("[#abi: { C }] struct Invalid { reference: &i32 }".into(), "HUE-F002", None),
        ("ffi { [#trust: { scalar_noalloc }] fn pointer() -> ^i32; } fn wrong() -> i32 { let p = pointer(); *p }".into(), "HUE-M021", Some("UNPROVEN")),
        ("ffi { [#trust: { scalar_noalloc }] fn value() -> i32; } fn wrong() -> i32 { #value() }".into(), "HUE-C001", None),
        ("use std::ffi::CStr; fn invalid() { CStr::literal(\"a\\0b\"); }".into(), "HUE-F007", None),
        ("use std::ffi::CStr; ffi { [#trust: { cstr_noalloc(data) }] fn read(data: ^CStr); } @fn bad() { let text = @CStr::literal(\"Hue\"); let view = &text; ~text; read(view); }".into(), "HUE-M003", Some("VIOLATION")),
    ] {
        file.write(&source);
        let settings = Settings { assume_allocation_success: true };
        let checked = session.check(&file.0, settings);
        assert_eq!(checked.diagnostics.len(), 1, "{source}: {:#?}", checked.diagnostics);
        assert_eq!(checked.diagnostics[0].code, code, "{source}: {:#?}", checked.diagnostics);
        assert_eq!(checked.diagnostics[0].status.as_deref(), status, "{source}");
    }
}

#[test]
fn generated_c_bindings_check_as_declarations_without_trust() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/ffi");
    let header = root.join("header.h");
    let ast = root.join("header.ast.json");
    let (ok, result) = cli(&[
        "bindgen",
        header.to_str().unwrap(),
        "--ast",
        ast.to_str().unwrap(),
        "--abi",
        "win64",
    ]);
    assert!(ok, "{result:#}");
    assert!(result["declarations"].as_array().unwrap().iter().any(
        |declaration| declaration["name"] == "Callback"
            && declaration["kind"] == "type_alias"
            && declaration["source"] == "fn(std::ffi::CInt) -> std::ffi::CInt"
    ));
    let source = result["source"].as_str().unwrap();
    assert!(source.contains("header.h:1:8"));
    assert!(source.contains("header.h:2:5"));
    assert!(source.contains("export ffi @fn score(items: ^std::ffi::CInt, count: u64)"));
    assert!(!source.contains("#trust"));
    let file = File::new();
    file.write(source);
    let checked = Session::default().check(&file.0, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert_eq!(checked.project.c_abi, CAbi::Win64);
    assert_eq!(checked.summaries[0].status, VerificationStatus::Declared);
}

#[test]
fn changing_a_callback_body_to_rely_on_c_invalidates_cached_proof() {
    let file = File::new();
    let source = r#"
trusted ffi fn run(cb: fn(i32) -> i32, n: i32) -> i32 effects: [Call(cb)];
trusted ffi fn c_id(n: i32) -> i32 effects: [];
fn pure(n: i32) -> i32 { n }
fn callback(n: i32) -> i32 { pure(n) }
fn main() -> i32 { run(callback, 1) }
"#;
    let settings = Settings::default();
    let mut session = Session::default();
    file.write(source);
    let first = session.check(&file.0, settings);
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    assert_eq!(session.check(&file.0, settings).cache.misses, 0);
    file.write(&source.replace("{ pure(n) }", "{ c_id(n) }"));
    let edited = session.check(&file.0, settings);
    let fresh = Session::default().check(&file.0, settings);
    assert_eq!(edited.diagnostics, fresh.diagnostics);
    assert_eq!(edited.summaries, fresh.summaries);
    assert!(
        edited
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "HUE-F012")
    );
}

#[test]
fn editing_a_foreign_contract_rechecks_an_unchanged_caller() {
    let file = File::new();
    let source = r#"
[#trust: { read_noalloc(data, n) }]
ffi fn read(data: ^i32, n: usize, m: usize);
fn caller() { let data = [10, 20]; read(&data, 2, 3); }
"#;
    let settings = Settings::default();
    let mut session = Session::default();
    file.write(source);
    assert!(session.check(&file.0, settings).diagnostics.is_empty());
    assert_eq!(session.check(&file.0, settings).cache.misses, 0);
    file.write(&source.replace("read_noalloc(data, n)", "read_noalloc(data, m)"));
    let edited = session.check(&file.0, settings);
    let fresh = Session::default().check(&file.0, settings);
    assert_eq!(edited.diagnostics, fresh.diagnostics);
    assert_eq!(edited.summaries, fresh.summaries);
    assert_eq!(edited.diagnostics[0].code, "HUE-F006");
    assert_eq!(edited.diagnostics[0].status.as_deref(), Some("VIOLATION"));
}

#[test]
fn owned_c_strings_keep_termination_proofs_through_borrow_and_cleanup() {
    let file = File::new();
    file.write(
        r#"
use std::ffi::CStr;
ffi {
    [#trust: { cstr_noalloc(text) }]
    fn print(text: ^CStr);
}
@fn caller() {
    let owned: @CStr = @CStr::literal("Hue");
    let view = &owned;
    [#assert: { view.len() == 3 }]
    print(view);
    ~owned;
}
"#,
    );
    let checked = Session::default().check(
        &file.0,
        Settings {
            assume_allocation_success: true,
        },
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let caller = &checked.summaries[1];
    assert!(caller.assumes_foreign_contracts && caller.assumes_allocation_success);
    assert!(caller.effects.may_deallocate);
}
