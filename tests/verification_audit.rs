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
    #[trust(i < 4, reason = "Device queue uses two slot bits")];
    #[assert(i < 4)];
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
fn a_false_premise_cannot_export_an_independent_copy_guarantee() {
    // Both branches stay in bounds. The bad device code selects a different
    // value, so treating this conditional postcondition as a fact is unsound.
    let source = include_str!("fixtures/conditional_copy.hue").replace("\r\n", "\n");
    let fixture = Fixture::new(&source);
    let (ok, report) = fixture.run(&["--clean", "--audit", "--json"]);
    assert!(ok, "{report:#}");
    assert_eq!(report["status"], "CONDITIONAL");
    let audit = &report["audit"];
    assert_eq!(audit["summary"]["conditional_sites"], 1);
    assert_eq!(audit["summary"]["conditional_functions"], 2);
    let site = &audit["sites"][0];
    assert_eq!(site["reason"], "Two-bit device code");
    for function in audit["functions"].as_array().unwrap() {
        assert_eq!(
            function["transitive_sites"],
            serde_json::json!([site["id"]])
        );
        assert_eq!(function["proven_obligations"], 0);
    }
    let select = report["verification"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["function"] == "pkg::main::select")
        .unwrap();
    assert_eq!(select["verified_ensures"], serde_json::json!([]));
    assert_eq!(
        select["conditional_ensures"],
        serde_json::json!(["CopiedFrom(result, old(items[i]))"])
    );
    let (ok, denied) = fixture.run(&["--deny-trust", "--json"]);
    assert!(!ok);
    assert_eq!(denied["audit"]["policy"]["diagnostic"], "HUE-V015");
    fs::write(
        &fixture.entry,
        source.replace(
            "    selected\n",
            "    #[assert(selected == 4)];\n    selected\n",
        ),
    )
    .unwrap();
    let (ok, rejected) = fixture.run(&["--json"]);
    assert!(!ok);
    assert_eq!(rejected["diagnostics"][0]["code"], "HUE-M009");
}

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
        LOCAL_TRUST.replace("#[trust(i < 4", "#[trust(i < 3"),
    ] {
        assert_ne!(changed, LOCAL_TRUST, "audit mutation must actually modify the fixture");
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
        ("#[trust(i < 0, reason = \"impossible\")];", "HUE-M101"),
        (
            "#[trust(i < 4, reason = \"two bits\")]; #[assert(j < 4)];",
            "HUE-M009",
        ),
        (
            "#[trust(i < 4, reason = \"two bits\")]; #[assert(i < 3)];",
            "HUE-M009",
        ),
        (
            "if j > 0 { #[trust(i < 4, reason = \"two bits\")]; } #[assert(i < 4)];",
            "HUE-M009",
        ),
        (
            "let mut x = i; #[trust(x < 4, reason = \"two bits\")]; x = j; #[assert(x < 4)];",
            "HUE-M009",
        ),
        (
            "let a: [usize; 1] = [i]; #[trust(a[j] < 4, reason = \"payload\")];",
            "HUE-T012",
        ),
        ("#[trust(i + 1 < 4, reason = \"calculation\")];", "HUE-T012"),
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
        r#"contract Bad(i: usize) ens: [i < 4] { #[trust(i < 4, reason = "fake")]; }"#,
        r#"fn foo(i: usize) -> usize { #[trust(i < 4, reason = "device")]; i }
            fn main() { let x = #foo(1); }"#,
        r#"fn main() { let i = #{ #[trust(1 < 4, reason = "stage")]; 1 }; }"#,
    ] {
        let fixture = Fixture::new(source);
        let (ok, report) = fixture.run(&["--audit", "--json"]);
        assert!(!ok, "{source}: {report:#}");
    }
}

#[test]
fn dead_local_trust_is_visible_to_policy_and_contributes_no_fact() {
    let fixture = Fixture::new(r#"fn main() { if false { #[trust(0 > 1, reason = "dead")]; } }"#);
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
    fs::write(&fixture.entry, "fn main() { #[assert(false)]; }").unwrap();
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
        "fn guarded(n: usize) { #[check(n < 4)]; }
         fn proved(n: usize) req: [n < 4] { #[check(n < 4)]; }
         fn dead() { if false { #[check(false)]; } return; #[check(true)]; }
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
    assert_eq!(report["audit"]["policy"]["unchecked_supported"], true);
}

const READ: &str = r#"
fn read(data: &[i32; 4], i: usize) -> i32 {
    #[unchecked(bounds, reason = "Device selects the lane")] let x = (*data)[i];
    x
}
fn helper(data: &[i32; 4], i: usize) -> i32 { read(data, i) }
fn main() -> i32 {
    let data: [i32; 4] = [1,2,3,0];
    helper(&data, 3)
}
"#;

#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[test]
fn proof_trust_and_unchecked_have_no_runtime_bounds_test_but_check_does() {
    let variants = [
        ("req: [i < 4]", "(*data)[i]", "VERIFIED", false),
        (
            "",
            r#"#[trust(i < 4, reason = "probe")]; (*data)[i]"#,
            "CONDITIONAL",
            false,
        ),
        (
            "",
            r#"#[unchecked(bounds, reason = "probe")] let x = (*data)[i]; x"#,
            "UNVERIFIED",
            false,
        ),
        ("", "#[check(i < 4)]; (*data)[i]", "VERIFIED", true),
    ];
    for (requirement, body, status, guard) in variants {
        let fixture = Fixture::new(&format!(
            r#"
            fn read(data: &[i32; 4], i: usize) -> i32 {requirement} {{ {body} }}
            fn main() -> i32 {{
                let a: [i32; 4] = [1, 2, 3, 0];
                read(&a, 3)
            }}
        "#
        ));
        let (ok, report) = fixture.run(&["--audit", "--json"]);
        assert!(ok, "{report:#}");
        assert_eq!(report["status"], status);
        let check = hue::Session::one_shot().check(&fixture.entry, hue::Settings::default());
        let c = hue::native::emit_c(&check, 1, Default::default()).unwrap();
        assert_eq!(c.units.join("\n").contains("abort()"), guard);
        for release in [false, true] {
            let ir = hue::native::emit_cranelift(&check, release, true)
                .unwrap()
                .code
                .ir
                .unwrap();
            let reader = ir
                .split_once("; read (")
                .unwrap()
                .1
                .split_once('}')
                .unwrap()
                .0;
            assert_eq!(reader.contains("brif"), guard, "{ir}");
            assert!(
                reader.contains("load.i32") && !reader.contains(" = call "),
                "{ir}"
            );
            assert_eq!(ir.contains("trap"), guard, "{ir}");
        }
    }
}

#[test]
fn unchecked_read_cannot_export_a_verified_contract_or_erase_another_requirement() {
    let body = READ
        .replace(
            "-> i32 {\n    #unchecked",
            "-> i32 req: [i > 0] ens: [result == 7] {\n    #unchecked",
        )
        .replace("    x\n", "    7\n")
        .replace(
            "-> i32 { read(data, i) }",
            "-> i32 req: [i > 0] { read(data, i) }",
        );
    assert_ne!(body, READ);
    let f = Fixture::new(&body);
    let (ok, report) = f.run(&["--audit", "--json"]);
    assert!(ok, "{report:#}");
    assert_eq!(report["status"], "UNVERIFIED");
    fs::write(
        &f.entry,
        body.replace("helper(&data, 3)", "helper(&data, 0)"),
    )
    .unwrap();
    assert!(!f.run(&["--audit", "--json"]).0);
    fs::write(
        &f.entry,
        body.replace(
            "read(data, i) }",
            "let v = read(data, i); #[assert(v == 7)]; v }",
        ),
    )
    .unwrap();
    let (ok, report) = f.run(&["--audit", "--json"]);
    assert!(!ok, "{report:#}");
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "HUE-M009")
    );
}

#[test]
fn single_unchecked_read_is_neither_a_premise_nor_a_proof() {
    let f = Fixture::new(READ);
    let (ok, report) = f.run(&["--deny-trust", "--json"]);
    assert!(ok, "{report:#}");
    assert_eq!(report["status"], "UNVERIFIED");
    assert_eq!(report["has_unchecked_operations"], true);
    assert_eq!(report["assumes_local_trust"], false);
    assert_eq!(report["assumes_foreign_contracts"], false);
    let audit = &report["audit"];
    assert_eq!(audit["status"], "UNVERIFIED");
    assert_eq!(audit["summary"]["conditional_sites"], 0);
    assert_eq!(audit["summary"]["unchecked_sites"], 1);
    assert_eq!(audit["summary"]["fully_proven_functions"], 0);
    let site = &audit["sites"][0];
    assert_eq!(site["category"], "bounds");
    assert_eq!(site["reason"], "Device selects the lane");
    assert_eq!(site["location"]["line"], 3);
    assert_eq!(site["guarantees"], serde_json::json!([]));
    for row in audit["functions"].as_array().unwrap() {
        assert_eq!(row["status"], "UNVERIFIED", "{row:#}");
        assert_eq!(row["proven_obligations"], 0);
        assert!(
            row["transitive_unchecked_sites"]
                .as_array()
                .unwrap()
                .contains(&site["id"])
        );
    }
    for row in report["verification"].as_array().unwrap() {
        assert_eq!(row["summary"]["status"], "UNVERIFIED");
        assert_eq!(row["verified_ensures"], serde_json::json!([]));
        assert_eq!(row["conditional_ensures"], serde_json::json!([]));
        assert!(
            !row["proven_sites"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["code"] == "HUE-M001")
        );
    }
    let (ok, denied) = f.run(&["--deny-unchecked", "--json"]);
    assert!(!ok);
    assert_eq!(denied["diagnostics"][0]["code"], "HUE-V018");
    assert_eq!(denied["diagnostics"][0]["location"]["line"], 3);
    let file = f.root.join("review.json");
    fs::write(&file, audit.to_string()).unwrap();
    let flags = ["--audit-baseline", file.to_str().unwrap(), "--json"];
    let (ok, same) = f.run(&flags);
    assert!(ok, "{same:#}");
    for widened in [
        READ.replace("Device selects the lane", "Review changed"),
        READ.replace("i32; 4", "i32; 5")
            .replace("[1,2,3,0]", "[1,2,3,0,5]"),
        READ.replace(
            "    x\n",
            "    #[unchecked(bounds, reason = \"second\")] let y = (*data)[i];\n    x\n",
        ),
        format!("{READ}\nfn another(a: &[i32; 4], j: usize) -> i32 {{ helper(a, j) }}"),
    ] {
        assert_ne!(widened, READ);
        fs::write(&f.entry, widened).unwrap();
        let (ok, changed) = f.run(&flags);
        assert!(!ok);
        assert_eq!(
            changed["audit"]["policy"]["diagnostic"], "HUE-V016",
            "{changed:#}"
        );
    }
}

#[test]
fn bounds_opt_out_preserves_other_checks_and_publishes_no_index_or_value_fact() {
    let rule = r#"#[unchecked(bounds, reason = "one load")]"#;
    for (source, code) in [
        (
            READ.replace("let x = (*data)[i];", "let x = (*data)[i]; #[assert(i < 4)];"),
            "HUE-M009",
        ),
        (
            READ.replace(
                "let x = (*data)[i];",
                "let x = (*data)[i]; #[assert(x == 0)];",
            ),
            "HUE-M009",
        ),
        (
            READ.replace(
                "let x = (*data)[i];",
                "let x = (*data)[i]; #[assert((*data)[i] == 0)];",
            ),
            "HUE-M001",
        ),
        (READ.replace("(*data)[i]", "(*data)[i + 1]"), "HUE-T012"),
        (READ.replace("(*data)[i]", "(*data)[i] + 1"), "HUE-T012"),
        (READ.replace("(*data)[i]", "(*data)[0]"), "HUE-T012"),
        (
            format!("fn bad(a: &[i32], i: usize) {{ {rule} let v = a[i]; }}"),
            "HUE-T012",
        ),
        (
            format!("fn bad(i: usize) {{ let mut a: [i32; 4]; {rule} let v = a[i]; }}"),
            "HUE-M002",
        ),
        (
            format!("fn bad(a: &[i32; 4]) {{ let mut i: usize; {rule} let v = (*a)[i]; }}"),
            "HUE-M002",
        ),
        (
            format!("fn bad(a: &mut [i32; 4], i: usize) {{ {rule} let v = (*a)[i]; }}"),
            "HUE-T012",
        ),
    ] {
        let f = Fixture::new(&source);
        let (ok, report) = f.run(&["--audit", "--json"]);
        assert!(!ok, "{source}");
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == code),
            "{source}: {}",
            report["diagnostics"]
        );
    }
    let source =
        format!("fn read(i: usize) -> i32 {{ let a: [i32; 2] = [0,1]; {rule} let x = a[i]; x }}");
    let f = Fixture::new(&source);
    let (ok, report) = f.run(&["--audit", "--json"]);
    assert!(ok, "{report:#}");
    assert_eq!(report["status"], "UNVERIFIED");
    fs::write(
        &f.entry,
        source.replace("let x = a[i];", "let x = a[i]; #[assert(x == 0)];"),
    )
    .unwrap();
    assert!(!f.run(&["--audit", "--json"]).0);
}

#[test]
fn dead_unchecked_load_is_inventory_only_and_mixed_policies_stay_separate() {
    let f = Fixture::new(&READ.replace(
        "let x = (*data)[i];",
        "let x = (*data)[i]; #[trust(i < 4, reason = \"lane bits\")];",
    ));
    let (ok, report) = f.run(&["--audit", "--json"]);
    assert!(ok, "{report:#}");
    assert_eq!(report["status"], "UNVERIFIED");
    assert_eq!(report["audit"]["summary"]["conditional_sites"], 1);
    assert_eq!(report["audit"]["summary"]["unchecked_sites"], 1);
    for policy in ["--deny-unchecked", "--deny-trust"] {
        assert!(!f.run(&[policy, "--json"]).0);
    }
    fs::write(
        &f.entry,
        r#"fn dead(a: &[i32; 4], i: usize) {
        if false { #[unchecked(bounds, reason = "dead")] let x = (*a)[i]; }
    }"#,
    )
    .unwrap();
    let (ok, report) = f.run(&["--audit", "--json"]);
    assert!(ok, "{report:#}");
    assert_eq!(report["status"], "VERIFIED");
    assert_eq!(report["audit"]["summary"]["inactive_unchecked_sites"], 1);
    assert_eq!(report["audit"]["summary"]["unchecked_sites"], 0);
    assert!(!f.run(&["--deny-unchecked", "--json"]).0);
}

#[test]
fn audit_records_foreign_premise_scope_and_deny_policy_is_ci_usable() {
    let fixture = Fixture::new(
        r#"
ffi {
    #[trust(scalar_noalloc)]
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
            .any(|name| name == "std::fs::read_all_native")
    );
    assert!(main["transitive_conditional_dependencies"].as_array().unwrap().iter().any(|name|
        name.as_str().is_some_and(|name|name.starts_with("std::fs::provider(")&&name.ends_with("::read_all"))));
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

#[test]
fn audit_diff_reports_changes_without_relaxing_baseline_policy() {
    let safe="fn slot(i:usize)->usize{i} fn main()->i32{0}";
    let fixture=Fixture::new(safe);
    let (ok,baseline)=fixture.run(&["--audit","--json"]);
    assert!(ok);
    let baseline_file=fixture.root.join("baseline.json");
    fs::write(&baseline_file,serde_json::to_vec(&baseline).unwrap()).unwrap();
    let diff_args=["--audit-diff",baseline_file.to_str().unwrap(),"--json"];
    let (ok,unchanged)=fixture.run(&diff_args);
    assert!(ok,"{unchanged}");
    assert_eq!(unchanged["audit"]["diff"]["summary"]["function_changes"],0);
    assert_eq!(unchanged["audit"]["diff"]["summary"]["site_changes"],0);
    let trusted=r#"fn slot(i:usize)->usize ens:[result<4]{#[trust(i<4, reason="Device has two slot bits")];i} fn main()->i32{0}"#;
    fs::write(&fixture.entry,trusted).unwrap();
    let (ok,changed)=fixture.run(&diff_args);
    assert!(ok,"{changed}");
    let diff=&changed["audit"]["diff"];
    assert_eq!(diff["current_status"],"CONDITIONAL");
    assert_eq!(diff["review_required"],true);
    assert!(diff["site_changes"].as_array().unwrap().iter().any(|x|x["kind"]=="added"));
    assert!(diff["function_changes"].as_array().unwrap().iter().any(|x|x["fields"]["status"]["after"]=="CONDITIONAL"));
    let (ok,denied)=fixture.run(&["--audit-baseline",baseline_file.to_str().unwrap(),"--json"]);
    assert!(!ok);
    assert_eq!(denied["audit"]["policy"]["diagnostic"],"HUE-V016");
    assert_eq!(denied["audit"]["diff"],*diff);
    fs::write(&baseline_file,serde_json::to_vec(&changed).unwrap()).unwrap();
    fs::write(&fixture.entry,safe).unwrap();
    let (ok,removed)=fixture.run(&["--audit-baseline",baseline_file.to_str().unwrap(),"--json"]);
    assert!(ok,"{removed}");
    assert!(removed["audit"]["diff"]["site_changes"].as_array().unwrap().iter().any(|x|x["kind"]=="removed"));
    assert_eq!(removed["audit"]["diff"]["current_status"],"VERIFIED");
    assert_eq!(removed["audit"]["diff"]["review_required"],false);
}

#[test]
fn audit_diff_tracks_proof_sites_effects_and_checked_guards() {
    let fixture=Fixture::new("fn work(a:&mut i32){let x=*a;} fn main()->i32{let arr=[1,2];#[assert(1<2)];arr[1]}");
    let (ok,old)=fixture.run(&["--audit","--json"]);
    assert!(ok,"{old}");
    let baseline=fixture.root.join("old.json");
    fs::write(&baseline,serde_json::to_vec(&old).unwrap()).unwrap();
    assert!(old["audit"]["functions"].as_array().unwrap().iter().any(|f|f["proof_sites"].as_array().is_some_and(|x|!x.is_empty())));
    fs::write(&fixture.entry,"fn work(a:&mut i32){*a=2;} fn main()->i32{let arr=[1,2];#[assert(0<2)];arr[0]}").unwrap();
    let (ok,new)=fixture.run(&["--audit-diff",baseline.to_str().unwrap(),"--json"]);
    assert!(ok,"{new}");
    let functions=new["audit"]["diff"]["function_changes"].as_array().unwrap();
    assert!(functions.iter().any(|f|f["fields"]["effects"]["after"]["may_write_pointee"]==true),"{new}");
    assert!(functions.iter().any(|f|f["fields"]["proof_sites"].is_object()),"{new}");
    // An old v1 baseline without additive proof/effect fields remains usable.
    let mut legacy=old.clone();
    for f in legacy["audit"]["functions"].as_array_mut().unwrap() {
        let object=f.as_object_mut().unwrap();
        object.remove("effects");object.remove("proof_sites");
    }
    fs::write(&baseline,serde_json::to_vec(&legacy).unwrap()).unwrap();
    let (ok,compat)=fixture.run(&["--audit-diff",baseline.to_str().unwrap(),"--json"]);
    assert!(ok,"{compat}");
    assert_eq!(compat["audit"]["diff"]["baseline_has_effects"],false);
    assert_eq!(compat["audit"]["diff"]["baseline_has_proof_sites"],false);
}

#[test]
fn audit_diff_counts_guard_outcomes_not_just_check_count() {
    let fixture=Fixture::new("fn guarded(n:usize){#[check(n<4)];} fn main(){guarded(1);}");
    let (ok,old)=fixture.run(&["--audit","--json"]);
    assert!(ok,"{old}");
    let file=fixture.root.join("guard-baseline.json");
    fs::write(&file,serde_json::to_vec(&old).unwrap()).unwrap();
    fs::write(&fixture.entry,"fn guarded(n:usize) req:[n<4]{#[check(n<4)];} fn main(){guarded(1);}").unwrap();
    let (ok,new)=fixture.run(&["--audit-diff",file.to_str().unwrap(),"--json"]);
    assert!(ok,"{new}");
    let diff=&new["audit"]["diff"];
    assert_eq!(diff["checked_cfg_guards"]["before"],diff["checked_cfg_guards"]["after"]);
    assert!(diff["function_changes"].as_array().unwrap().iter().any(|f|f["fields"]["checked_cfg_guards"].is_object()),"{new}");
    fs::write(&file,"not JSON").unwrap();
    let (ok,invalid)=fixture.run(&["--audit-diff",file.to_str().unwrap(),"--json"]);
    assert!(!ok);
    assert_eq!(invalid["audit"]["status"],"REJECTED");
    assert!(invalid["audit"]["diff"]["error"].as_str().is_some());
}
