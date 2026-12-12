use hue::{Check, Session, Settings};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

fn example(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(relative)
}

fn diagnostic_output(relative: &str, options: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("verify")
        .arg(example(relative))
        .arg("--json")
        .args(options)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    serde_json::from_slice(&output.stdout).unwrap()
}

fn id(check: &Check, name: &str) -> usize {
    check
        .functions
        .iter()
        .position(|function| function.signature.name == name)
        .unwrap()
}

#[test]
fn propagates_expression_facts_in_callees_branches_and_return_values() {
    let checked =
        Session::default().check(&example("valid/expression_facts.hue"), Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    for (name, expected) in [
        ("computed_index", "result == 2"),
        ("choose_index", "result <= 2"),
        ("maybe_last", "result == None || result.inner() == 2"),
    ] {
        assert_eq!(
            checked.inferred_contracts[id(&checked, name)].as_deref(),
            Some(expected)
        );
    }
    for (name, expected) in [
        ("get", "i < items.len()"),
        ("through_constant_index", "2 < items.len()"),
        ("through_constant_argument", "2 < items.len()"),
    ] {
        assert_eq!(
            checked.inferred_requirements[id(&checked, name)].as_deref(),
            Some(expected)
        );
    }
    for name in [
        "guarded_inline",
        "through_equality",
        "read_computed",
        "guard_through_alias",
    ] {
        assert!(checked.inferred_requirements[id(&checked, name)].is_none());
    }
}

#[test]
fn bounds_repairs_distinguish_fixed_heap_mutation_and_unknown_index() {
    let fixed = diagnostic_output("invalid/expression_bounds.hue", &[]);
    let diagnostics = fixed["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 4, "{fixed:#}");
    let exact = &diagnostics[0];
    assert_eq!(exact["code"], "HUE-M001");
    assert_eq!(exact["status"], "VIOLATION");
    assert_eq!(exact["contradiction"], true);
    assert_eq!(
        exact["message"],
        "Index 3 is outside the fixed array's bounds"
    );
    assert!(
        exact["known"]
            .to_string()
            .contains("b = 3; items.len() = 3")
    );
    assert!(
        exact["required"]
            .to_string()
            .contains("Valid indices are 0, 1, 2")
    );
    assert!(
        exact["help"]
            .to_string()
            .contains("increase the declared array length")
    );
    assert!(!exact["help"].to_string().contains("Guard"));
    assert_eq!(diagnostics[1]["status"], "VIOLATION");
    assert!(diagnostics[1]["related"].to_string().contains("*alias = 3"));
    assert_eq!(diagnostics[2]["status"], "UNPROVEN");
    assert!(diagnostics[2].get("contradiction").is_none());
    assert!(
        diagnostics[2]["help"]
            .to_string()
            .contains("if i < items.len()")
    );
    assert!(
        diagnostics[2]["help"]
            .to_string()
            .contains("req: [i < items.len()]")
    );
    // The original branch is possible but the counterexample path has no
    // concrete witness. A prior guard must still lose its fact after a write.
    assert_eq!(diagnostics[3]["status"], "UNPROVEN");
    assert_eq!(diagnostics[3]["contradiction"], true);
    assert!(
        diagnostics[3]["message"]
            .to_string()
            .contains("Index 3 is outside")
    );
    assert!(
        diagnostics[3]["related"]
            .to_string()
            .contains("*alias = items.len()")
    );
    assert!(!diagnostics[3]["help"].to_string().contains("Guard"));

    let heap = diagnostic_output(
        "assumed-allocation/invalid_heap_expression_bound.hue",
        &["--assume-allocation-success"],
    );
    let error = &heap["diagnostics"][0];
    assert_eq!(error["status"], "VIOLATION");
    assert!(error["message"].to_string().contains("growable array"));
    assert!(error["help"].to_string().contains("grow the owning array"));
    assert!(!error["help"].to_string().contains("Guard"));
}

#[test]
fn arithmetic_and_option_repairs_use_concrete_failure_facts() {
    let json = diagnostic_output("invalid/expression_failures.hue", &[]);
    let errors = json["diagnostics"].as_array().unwrap();
    assert_eq!(errors.len(), 4, "{json:#}");
    assert_eq!(errors[0]["status"], "VIOLATION");
    assert_eq!(errors[0]["message"], "Divisor is zero");
    assert!(!errors[0]["help"].to_string().contains("Guard"));
    assert_eq!(errors[1]["status"], "VIOLATION");
    assert!(
        errors[1]["known"]
            .to_string()
            .contains("mathematical result = 128")
    );
    assert_eq!(errors[2]["status"], "VIOLATION");
    assert!(errors[2]["help"].to_string().contains("??"));
    assert!(!errors[2]["help"].to_string().contains("Guard"));
    assert_eq!(errors[3]["status"], "UNPROVEN");
    assert!(errors[3]["help"].to_string().contains("Guard"));
}

#[test]
fn computed_summary_edits_recheck_only_dependents_and_match_a_clean_run() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    let source = r#"
        fn index() -> usize { let mut a: usize = 1; a += 1; a }
        fn forward() -> usize { index() }
        fn read() -> i32 { let items = [10, 20, 30]; items[forward()] }
        fn unrelated() -> i32 { 7 }
    "#;
    fs::write(&path, source).unwrap();
    let mut session = Session::default();
    let settings = Settings::default();
    let first = session.check(&path, settings);
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    assert_eq!(
        first.inferred_contracts[id(&first, "forward")].as_deref(),
        Some("result == 2")
    );
    assert_eq!(session.check(&path, settings).cache.misses, 0);

    fs::write(&path, source.replace("a += 1", "a += 2")).unwrap();
    let edited = session.check(&path, settings);
    let clean = Session::default().check(&path, settings);
    assert_eq!(edited.cache.misses, 3);
    assert_eq!(edited.cache.hits, 1);
    assert_eq!(
        edited.inferred_contracts[id(&edited, "forward")].as_deref(),
        Some("result == 3")
    );
    assert_eq!(edited.diagnostics[0].status.as_deref(), Some("VIOLATION"));
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert_eq!(edited.summaries, clean.summaries);
    assert_eq!(edited.inferred_contracts, clean.inferred_contracts);
}

#[test]
fn symbolic_identity_and_ordinary_postconditions_grant_no_staged_runtime_capture() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    fs::write(&path, "fn stable(input: usize) -> usize { input - input }").unwrap();
    let normal = Session::default().check(&path, Settings::default());
    assert!(normal.diagnostics.is_empty(), "{:#?}", normal.diagnostics);
    assert_eq!(normal.inferred_contracts[0].as_deref(), Some("result == 0"));
    fs::write(
        &path,
        "fn staged(input: usize) -> usize { #(input - input) }",
    )
    .unwrap();
    let staged = Session::default().check(&path, Settings::default());
    assert_eq!(staged.diagnostics[0].code, "HUE-C001");
}

#[test]
fn unknown_returns_keep_exact_observations_from_bypassing_bounds() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    fs::write(
        &path,
        r#"
        fn bounded(flag: bool) -> usize {
            if flag { return 1 - 1; }
            1 + 2
        }
        fn unbounded(flag: bool, input: usize) -> usize {
            if flag { return 2; }
            input
        }
        fn read(flag: bool, input: usize) {
            let items = [10, 20, 30];
            let i = bounded(flag);
            items[i];
        }
        fn read_other(flag: bool, input: usize) {
            let items = [10, 20, 30];
            let i = unbounded(flag, input);
            items[i];
        }
    "#,
    )
    .unwrap();
    let checked = Session::default().check(&path, Settings::default());
    assert_eq!(
        checked.inferred_contracts[id(&checked, "bounded")].as_deref(),
        Some("result <= 3")
    );
    assert!(checked.inferred_contracts[id(&checked, "unbounded")].is_none());
    assert_eq!(checked.diagnostics.len(), 2, "{:#?}", checked.diagnostics);
    for diagnostic in &checked.diagnostics {
        assert_eq!(diagnostic.code, "HUE-M001");
        assert_eq!(diagnostic.status.as_deref(), Some("UNPROVEN"));
        assert!(!diagnostic.contradiction);
    }
    assert!(
        checked.diagnostics[0]
            .known
            .join(" ")
            .contains("0 <= i <= 3")
    );
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("hue-expression-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
