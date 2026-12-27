use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture {
    root: PathBuf,
    entry: PathBuf,
}

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "hue-verification-audit-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let entry = root.join("main.hue");
        fs::write(&entry, source).unwrap();
        Self { root, entry }
    }

    fn run(&self, extra: &[&str]) -> (bool, Value) {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .arg("verify")
            .arg(&self.entry)
            .args(extra)
            .output()
            .unwrap();
        let report = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "invalid JSON ({error}): stdout={} stderr={}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output.status.success(), report)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const TRUST: &str = "trusted ffi fn pick() -> u32
    ens: [result < 4]
    effects: [];
fn indirect() -> u32 { pick() }
fn main() -> i32 { 0 }";

const LOCAL_TRUST: &str = r#"
fn slot(i: usize) -> usize ens: [result < 4] {
    #trust[i < 4, reason = "Device queue uses two slot bits"];
    #assert[i < 4];
    i
}
fn next(i: usize) -> usize ens: [result < 4] { slot(i) }
fn other() -> usize { 1 }
fn main() -> i32 {
    let a: [i32; 4] = [10, 0, 30, 40];
    a[next(other())]
}
"#;

#[test]
fn scalar_trust_has_a_reason_and_transitive_guarantees_stay_conditional() {
    let fixture = Fixture::new(LOCAL_TRUST);
    let (ok, report) = fixture.run(&["--audit", "--json"]);
    assert!(ok, "{report:#}");
    assert_eq!(report["status"], "CONDITIONAL");
    assert_eq!(report["assumes_foreign_contracts"], false);
    assert_eq!(report["assumes_local_trust"], true);
    let audit = &report["audit"];
    assert_eq!(audit["status"], "CONDITIONAL");
    assert_eq!(audit["summary"]["conditional_sites"], 1);
    assert_eq!(audit["summary"]["conditional_functions"], 3);
    assert!(
        audit["summary"]["conditional_obligations"]
            .as_u64()
            .unwrap()
            > 0
    );
    let site = &audit["sites"][0];
    assert_eq!(site["kind"], "local_trust");
    assert_eq!(site["reason"], "Device queue uses two slot bits");
    assert_eq!(site["premise"], "i < 4");
    assert_eq!(site["location"]["line"], 3);
    for function in report["verification"].as_array().unwrap() {
        let name = function["function"].as_str().unwrap();
        let conditional = name != "pkg::main::other";
        assert_eq!(function["summary"]["assumes_local_trust"], conditional);
        if name.ends_with("::next") || name.ends_with("::slot") {
            assert_eq!(function["verified_ensures"], serde_json::json!([]));
            assert!(
                !function["conditional_ensures"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
        }
        let node = audit["functions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["function"] == name)
            .unwrap();
        assert_eq!(
            node["transitive_sites"]
                .as_array()
                .unwrap()
                .contains(&site["id"]),
            conditional
        );
        if conditional {
            assert_eq!(node["proven_obligations"], 0);
        } else {
            assert_eq!(node["conditional_obligations"], 0);
        }
    }
    let (ok, denied) = fixture.run(&["--deny-trust", "--json"]);
    assert!(!ok);
    assert_eq!(denied["audit"]["policy"]["diagnostic"], "HUE-V015");
    let baseline = fixture.root.join("approved.json");
    fs::write(&baseline, audit.to_string()).unwrap();
    for changed in [
        LOCAL_TRUST.replace("two slot bits", "a newer format"),
        LOCAL_TRUST.replace("#trust[i < 4", "#trust[i < 3"),
    ] {
        fs::write(&fixture.entry, changed).unwrap();
        let (ok, denied) = fixture.run(&["--audit-baseline", baseline.to_str().unwrap(), "--json"]);
        assert!(!ok);
        assert_eq!(
            denied["audit"]["policy"]["changes"][0]["kind"], "changed_site",
            "{denied:#}"
        );
        assert_eq!(denied["diagnostics"][0]["location"]["line"], 3);
    }
}

#[test]
fn trust_cannot_silence_false_unrelated_or_unsafe_claims_or_supply_staged_proof() {
    for (body, code) in [
        ("#trust[i < 0, reason = \"impossible\"];", "HUE-M101"),
        (
            "#trust[i < 4, reason = \"two bits\"]; #assert[j < 4];",
            "HUE-M009",
        ),
        (
            "#trust[i < 4, reason = \"two bits\"]; #assert[i < 3];",
            "HUE-M009",
        ),
        (
            "if j > 0 { #trust[i < 4, reason = \"two bits\"]; } #assert[i < 4];",
            "HUE-M009",
        ),
        (
            "let mut x = i; #trust[x < 4, reason = \"two bits\"]; x = j; #assert[x < 4];",
            "HUE-M009",
        ),
        (
            "let a: [usize; 1] = [i]; #trust[a[j] < 4, reason = \"payload\"];",
            "HUE-T012",
        ),
        ("#trust[i + 1 < 4, reason = \"calculation\"];", "HUE-T012"),
    ] {
        let fixture = Fixture::new(&format!("fn test(i: usize, j: usize) {{ {body} }}"));
        let (ok, report) = fixture.run(&["--audit", "--json"]);
        assert!(!ok, "{body}");
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == code),
            "{body}: {}",
            report["diagnostics"]
        );
    }
    for source in [
        r#"contract Bad(i: usize) ens: [i < 4] { #trust[i < 4, reason = "fake"]; }"#,
        r#"fn foo(i: usize) -> usize { #trust[i < 4, reason = "device"]; i }
            fn main() { let x = #foo(1); }"#,
        r#"fn main() { let i = #{ #trust[1 < 4, reason = "stage"]; 1 }; }"#,
    ] {
        let fixture = Fixture::new(source);
        let (ok, report) = fixture.run(&["--audit", "--json"]);
        assert!(!ok, "{source}: {report:#}");
    }
}

#[test]
fn dead_local_trust_is_visible_to_policy_and_contributes_no_fact() {
    let fixture = Fixture::new(r#"fn main() { if false { #trust[0 > 1, reason = "dead"]; } }"#);
    let (ok, report) = fixture.run(&["--audit", "--json"]);
    assert!(ok, "{report:#}");
    assert_eq!(report["status"], "VERIFIED");
    assert_eq!(report["audit"]["summary"]["inactive_trust_sites"], 1);
    assert_eq!(report["audit"]["summary"]["conditional_sites"], 0);
    assert!(!fixture.run(&["--deny-trust", "--json"]).0);
}

#[test]
fn audit_baseline_tracks_premises_and_new_callers_even_without_new_sites() {
    let fixture = Fixture::new(TRUST);
    let file = fixture.root.join("reviewed.json");
    let args = ["--audit-baseline", file.to_str().unwrap(), "--json"];
    let (ok, reviewed) = fixture.run(&["--audit", "--json"]);
    assert!(ok, "{reviewed:#}");
    let original = &reviewed["audit"];
    let foreign = original["sites"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["kind"] == "foreign_contract")
        .unwrap();
    assert!(
        foreign["declaration"]
            .as_str()
            .unwrap()
            .contains("result < 4"),
        "{foreign:#}"
    );
    for document in [&reviewed, original] {
        fs::write(&file, format!("\u{feff}{document}")).unwrap();
        let (ok, report) = fixture.run(&args);
        assert!(ok, "{report:#}");
        assert_eq!(report["audit"]["policy"]["changes"], serde_json::json!([]));
    }
    for (source, kind) in [
        (TRUST.replace("result < 4", "result < 3"), "changed_site"),
        (
            TRUST.replace("{ 0 }", "{ let n = indirect(); 0 }"),
            "new_dependencies",
        ),
        (TRUST.replace("{ 0 }", "{ let n = pick(); 0 }"), "new_site"),
    ] {
        fs::write(&fixture.entry, &source).unwrap();
        let (ok, report) = fixture.run(&args);
        assert!(!ok, "{source}");
        let audit = &report["audit"];
        assert_eq!(audit["policy"]["diagnostic"], "HUE-V016", "{report:#}");
        assert_eq!(audit["status"], "REJECTED");
        let changes = audit["policy"]["changes"].as_array().unwrap();
        assert!(changes.iter().any(|c| c["kind"] == kind), "{changes:?}");
        if kind == "new_dependencies" {
            assert_eq!(changes.len(), 1);
            assert_eq!(changes[0]["function"], "pkg::main::main");
            assert!(changes[0]["sites"].as_array().unwrap().len() >= 2);
        }
    }
    fs::write(&fixture.entry, "fn main() -> i32 { 0 }").unwrap();
    let (ok, report) = fixture.run(&args);
    assert!(ok, "{report:#}");
    assert_eq!(report["audit"]["status"], "VERIFIED");
}

#[test]
fn invalid_baselines_fail_closed_and_cannot_supply_proof_evidence() {
    let fixture = Fixture::new(TRUST);
    let file = fixture.root.join("base.json");
    let args = ["--audit-baseline", file.to_str().unwrap(), "--json"];
    let (ok, report) = fixture.run(&["--audit", "--json"]);
    assert!(ok);
    let original = &report["audit"];
    for (field, value) in [
        ("/target/source_os", "unknown"),
        ("/schema", "unknown"),
        ("/functions/0/transitive_sites/0", "unknown"),
        ("/summary/functions", "corrupt"),
        ("/status", "REJECTED"),
    ] {
        let mut corrupt = original.clone();
        *corrupt.pointer_mut(field).unwrap() = value.into();
        fs::write(&file, corrupt.to_string()).unwrap();
        let (ok, report) = fixture.run(&args);
        assert!(!ok, "{field}");
        assert_eq!(
            report["audit"]["policy"]["diagnostic"], "HUE-V017",
            "{report:#}"
        );
    }
    fs::write(&file, "{").unwrap();
    let (ok, report) = fixture.run(&args);
    assert!(!ok);
    assert_eq!(report["audit"]["policy"]["diagnostic"], "HUE-V017");
    fs::write(&file, original.to_string()).unwrap();
    fs::write(&fixture.entry, "fn main() { #assert[false]; }").unwrap();
    let (ok, report) = fixture.run(&args);
    assert!(!ok);
    assert_eq!(report["audit"]["status"], "REJECTED");
    assert!(report["audit"]["policy"]["changes"].is_null());
}

#[test]
fn event_stream_cannot_skip_a_requested_policy() {
    let fixture = Fixture::new(TRUST);
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("verify")
        .arg(&fixture.entry)
        .args(["--events", "--deny-trust"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("audit"));
    let (ok, report) = fixture.run(&["--deny-trust", "--json"]);
    assert!(!ok);
    assert_eq!(report["audit"]["policy"]["diagnostic"], "HUE-V015");
}

#[test]
fn runtime_guards_and_proved_conditions_are_separate_from_trust() {
    let fixture = Fixture::new(
        "fn guarded(n: usize) { #check[n < 4]; }
         fn proved(n: usize) req: [n < 4] { #check[n < 4]; }
         fn dead() { if false { #check[false]; } return; #check[true]; }
         fn main() { guarded(1); proved(1); }",
    );
    let (ok, report) = fixture.run(&["--audit", "--deny-trust", "--json"]);
    assert!(ok, "{report:#}");
    let audit = &report["audit"];
    assert_eq!(audit["status"], "VERIFIED");
    assert_eq!(audit["summary"]["conditional_sites"], 0);
    let guards = audit["terminating_checks"].as_array().unwrap();
    assert_eq!(guards.len(), 2, "{audit:#}");
    for (name, outcome) in [("guarded", "undetermined"), ("proved", "proven_true")] {
        assert!(
            guards
                .iter()
                .any(|g| g["function"] == format!("pkg::main::{name}") && g["outcome"] == outcome),
            "{audit:#}"
        );
    }
}

#[test]
fn audit_manifest_marks_plain_code_fully_proven_and_has_stable_schema() {
    let fixture = Fixture::new("fn main() -> i32 { 7 }");
    let (ok, report) = fixture.run(&["--audit", "--json"]);
    assert!(ok, "{report:#}");
    assert_eq!(report["audit"]["schema"], "hue.verification-audit.v1");
    assert_eq!(report["audit"]["status"], "VERIFIED");
    assert_eq!(report["audit"]["summary"]["conditional_sites"], 0);
    assert_eq!(report["audit"]["summary"]["unchecked_sites"], 0);
    assert_eq!(report["audit"]["sites"].as_array().unwrap().len(), 0);
    assert_eq!(report["audit"]["policy"]["unchecked_supported"], false);
}

#[test]
fn audit_records_foreign_premise_scope_and_deny_policy_is_ci_usable() {
    let fixture = Fixture::new(
        r#"
ffi {
    [#trust: { scalar_noalloc }]
    fn foreign() -> i32;
}
fn main() -> i32 { foreign() }
"#,
    );
    let (ok, report) = fixture.run(&["--audit", "--json"]);
    assert!(ok, "{report:#}");
    assert_eq!(report["audit"]["status"], "CONDITIONAL");
    let sites = report["audit"]["sites"].as_array().unwrap();
    assert!(sites.iter().any(|site| {
        site["kind"] == "foreign_contract"
            && site["status"] == "conditional"
            && site["scope"].as_str().unwrap().contains("reached caller")
            && site["reason"].as_str().unwrap().contains("outside Hue")
    }));

    let (ok, denied) = fixture.run(&["--audit", "--deny-trust", "--json"]);
    assert!(!ok, "deny policy unexpectedly accepted {denied:#}");
    assert_eq!(denied["audit"]["status"], "REJECTED");
    assert_eq!(denied["audit"]["policy"]["diagnostic"], "HUE-V015");
    assert!(denied["audit"]["policy"]["first_offending_location"].is_object());
    assert!(
        denied["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-V015")
    );
    assert_eq!(denied["audit"]["summary"]["conditional_sites"], sites.len());
}

#[test]
fn audit_does_not_call_a_bare_foreign_declaration_verified() {
    let fixture = Fixture::new(
        r#"
ffi { fn foreign() -> i32; }
fn main() -> i32 { 7 }
"#,
    );
    let (ok, report) = fixture.run(&["--audit", "--json"]);
    assert!(ok, "ordinary checking should accept the unused declaration");
    assert_eq!(report["audit"]["status"], "INCOMPLETE");
    assert_eq!(report["audit"]["summary"]["missing_contracts"], 1);
    let foreign = report["audit"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|function| {
            function["function"]
                .as_str()
                .unwrap()
                .ends_with("::foreign")
        })
        .unwrap();
    assert_eq!(foreign["status"], "UNAVAILABLE");
    assert_eq!(foreign["missing_sites"].as_array().unwrap().len(), 1);

    let (ok, denied) = fixture.run(&["--audit", "--deny-trust", "--json"]);
    assert!(!ok);
    assert!(
        denied["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-V015")
    );
}

#[test]
fn audit_separates_inactive_inline_c_from_reached_guarantees() {
    let fixture = Fixture::new(
        r#"
fn hidden(x: u32) -> u32 {
    if false { return trusted C(x) -> u32 effects: [] { return x; }; }
    1
}
fn main() -> i32 { 7 }
"#,
    );
    let (ok, report) = fixture.run(&["--audit", "--json"]);
    assert!(ok, "{report:#}");
    assert_eq!(report["audit"]["status"], "VERIFIED");
    assert_eq!(report["audit"]["summary"]["conditional_sites"], 0);
    assert_eq!(report["audit"]["summary"]["inactive_trust_sites"], 1);
    assert!(
        report["audit"]["sites"]
            .as_array()
            .unwrap()
            .iter()
            .any(|site| site["status"] == "INACTIVE" && site["reachable"] == false)
    );

    let (ok, denied) = fixture.run(&["--audit", "--deny-trust", "--json"]);
    assert!(!ok, "inactive trust must remain denyable");
    assert!(
        denied["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-V015")
    );
}

#[test]
fn audit_follows_reached_std_wrappers_and_reports_transitive_dependencies() {
    let entry = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/file_io/main.hue");
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["verify"])
        .arg(entry)
        .args(["--audit", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["audit"]["status"], "CONDITIONAL");
    let main = report["audit"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|function| function["function"] == "pkg::main::main")
        .expect("entry function in audit");
    assert!(main["direct_sites"].as_array().unwrap().is_empty());
    assert!(
        main["transitive_conditional_dependencies"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == "std::fs::read_all")
    );
    assert!(
        report["audit"]["sites"]
            .as_array()
            .unwrap()
            .iter()
            .any(|site| site["function"] == "std::fs::hue_fs_open")
    );
    assert!(
        report["audit"]["sites"]
            .as_array()
            .unwrap()
            .iter()
            .any(|site| site["kind"] == "c_source"
                && site["location"]["path"]
                    .as_str()
                    .is_some_and(|path| path.ends_with("fs.hue")))
    );
    let pure_helper = report["audit"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|function| function["function"] == "std::fs::ok")
        .expect("std helper in audit");
    assert!(pure_helper["direct_sites"].as_array().unwrap().is_empty());
}

#[test]
fn audit_records_allocation_assumption_and_malformed_input_never_looks_verified() {
    let fixture = Fixture::new(
        r#"
@fn main() -> i32 {
    let values = @[1, 2, 3];
    values[0]
}
"#,
    );
    let (ok, report) = fixture.run(&["--audit", "--assume-allocation-success", "--json"]);
    assert!(ok, "{report:#}");
    assert!(
        report["audit"]["sites"]
            .as_array()
            .unwrap()
            .iter()
            .any(|site| site["kind"] == "allocation_success")
    );

    let missing = fixture.root.join("does-not-exist.hue");
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["verify"])
        .arg(missing)
        .args(["--audit", "--json"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_ne!(report["status"], "VERIFIED");
}
