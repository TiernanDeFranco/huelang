use hue::{Check, Session, Settings};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const ASSUME_HEAP: Settings = Settings {
    assume_allocation_success: true,
};

fn example(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(relative)
}

fn requirement<'a>(check: &'a Check, name: &str) -> Option<&'a str> {
    let id = check
        .functions
        .iter()
        .position(|function| function.signature.name == name)
        .unwrap_or_else(|| panic!("missing function {name}"));
    check.inferred_requirements[id].as_deref()
}

fn json_check(relative: &str) -> (bool, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("verify")
        .arg(example(relative))
        .arg("--json")
        .output()
        .unwrap();
    let json = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)));
    (output.status.success(), json)
}

#[test]
fn guard_can_live_in_callee_or_caller_and_requirements_propagate() {
    let path = example("valid/inferred_memory_requirements.hue");
    let check = Session::default().check(&path, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert_eq!(requirement(&check, "set_with_guard"), None);
    assert_eq!(requirement(&check, "set_at"), Some("i < items.len()"));
    assert_eq!(requirement(&check, "forward_set"), Some("i < items.len()"));
    assert_eq!(requirement(&check, "guard_the_call"), None);
    assert_eq!(requirement(&check, "get"), Some("i < items.len()"));
    assert_eq!(requirement(&check, "extract"), Some("value != None"));
    assert_eq!(
        requirement(&check, "forward_extract"),
        Some("value != None")
    );
    assert_eq!(requirement(&check, "read_if_present"), None);

    let (ok, json) = json_check("valid/inferred_memory_requirements.hue");
    assert!(ok, "{}", json["diagnostics"]);
    let setter = json["verification"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["function"].as_str().unwrap().ends_with("::set_at"))
        .unwrap();
    assert_eq!(setter["inferred_requires"][0], "i < items.len()");
    assert!(setter["requires"].as_array().unwrap().is_empty());

    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("verify")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("inferred req i < items.len()")
    );
}

#[test]
fn invalid_and_unknown_calls_show_the_bound_and_origin() {
    for (relative, status, call_source, facts) in [
        (
            "invalid/memory_requirement_bounds_violation.hue",
            "VIOLATION",
            "get(&items, 5)",
            "index = 5",
        ),
        (
            "invalid/memory_requirement_unknown_bound.hue",
            "UNPROVEN",
            "forward(&items, index)",
            "items.len() = 3",
        ),
    ] {
        let (ok, json) = json_check(relative);
        assert!(!ok, "{relative}");
        let diagnostic = json["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|diagnostic| diagnostic["code"] == "HUE-M009")
            .unwrap_or_else(|| panic!("{relative}: {json:#}"));
        assert_eq!(diagnostic["status"], status, "{relative}: {diagnostic:#}");
        assert!(
            diagnostic["location"]["source_line"]
                .as_str()
                .unwrap()
                .contains(call_source),
            "{diagnostic:#}"
        );
        assert!(
            diagnostic["required"]
                .to_string()
                .contains("index < items.len()")
        );
        assert!(diagnostic["known"].to_string().contains(facts));
        assert!(
            diagnostic["related"]
                .as_array()
                .unwrap()
                .iter()
                .any(|related| related["location"]["source_line"]
                    .as_str()
                    .is_some_and(|line| line.contains("items[index]"))),
            "{diagnostic:#}"
        );
        let help = diagnostic["help"].as_array().unwrap();
        assert!(!help.is_empty(), "{diagnostic:#}");
        assert!(
            help.iter()
                .all(|entry| !entry.as_str().unwrap().contains("Option")),
            "{diagnostic:#}"
        );
    }
}

#[test]
fn write_effects_invalidate_alias_values_and_stale_arguments_fail() {
    let check = Session::default().check(
        &example("invalid/memory_requirement_alias_value.hue"),
        Settings::default(),
    );
    assert_eq!(check.diagnostics.len(), 1, "{:#?}", check.diagnostics);
    assert_eq!(check.diagnostics[0].code, "HUE-M009");
    let location = check.diagnostics[0].span;
    assert!(
        check.sources.files[location.file].text[location.start..location.end]
            .contains("after == 0"),
        "{:#?}",
        check.diagnostics
    );
    for (relative, settings, code) in [
        (
            "invalid/memory_requirement_destroyed_argument.hue",
            ASSUME_HEAP,
            "HUE-M003",
        ),
        (
            "invalid/memory_requirement_relocated_argument.hue",
            ASSUME_HEAP,
            "HUE-M003",
        ),
        (
            "invalid/memory_requirement_uninitialized_argument.hue",
            Settings::default(),
            "HUE-M002",
        ),
    ] {
        let check = Session::default().check(&example(relative), settings);
        let diagnostic = check
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == code)
            .unwrap_or_else(|| panic!("{relative}: {:#?}", check.diagnostics));
        assert_eq!(
            diagnostic.status.as_deref(),
            Some("VIOLATION"),
            "{relative}"
        );
        assert!(
            !diagnostic.related.is_empty(),
            "{relative}: {diagnostic:#?}"
        );
        assert_eq!(requirement(&check, "overwrite"), None);
    }
}

#[test]
fn no_inference_hides_mutation_or_a_contradiction_and_absence_fails_at_the_call() {
    for (relative, function, code) in [
        (
            "invalid/memory_requirement_mutated_index.hue",
            "get_after_assignment",
            "HUE-M001",
        ),
        (
            "invalid/memory_requirement_contradiction.hue",
            "contradict_the_bound",
            "HUE-M009",
        ),
    ] {
        let check = Session::default().check(&example(relative), Settings::default());
        assert_eq!(requirement(&check, function), None);
        assert!(
            check
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == code),
            "{relative}: {:#?}",
            check.diagnostics
        );
    }
    let check = Session::default().check(
        &example("invalid/memory_requirement_absent_value.hue"),
        Settings::default(),
    );
    assert_eq!(requirement(&check, "extract"), Some("value != None"));
    assert_eq!(check.diagnostics[0].code, "HUE-M009");
    assert_eq!(check.diagnostics[0].status.as_deref(), Some("VIOLATION"));
}

#[test]
fn inferred_bound_changes_recheck_dependents_and_match_clean_verification() {
    let initial = r#"
        fn get(items: &[i32], i: usize) -> i32 { items[i] }
        fn forward(items: &[i32], i: usize) -> i32 { get(items, i) }
        fn entry() -> i32 {
            let items = [10, 20, 30];
            forward(&items, 1)
        }
        fn unrelated() -> i32 { 9 }
    "#;
    let edited = initial.replace("items[i]", "items[2]");
    let dir = TestDir::new();
    let path = dir.0.join("main.hue");
    fs::write(&path, initial).unwrap();
    let mut session = Session::default();
    let first = session.check(&path, Settings::default());
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    assert_eq!(requirement(&first, "get"), Some("i < items.len()"));
    assert_eq!(requirement(&first, "forward"), Some("i < items.len()"));

    let warm = session.check(&path, Settings::default());
    assert_eq!(warm.cache.misses, 0);

    fs::write(&path, edited).unwrap();
    let changed = session.check(&path, Settings::default());
    let clean = Session::default().check(&path, Settings::default());
    assert!(changed.diagnostics.is_empty(), "{:#?}", changed.diagnostics);
    assert_eq!(requirement(&changed, "get"), Some("2 < items.len()"));
    assert_eq!(requirement(&changed, "forward"), Some("2 < items.len()"));
    assert_eq!(changed.inferred_requirements, clean.inferred_requirements);
    assert_eq!(changed.diagnostics, clean.diagnostics);
    assert_eq!(changed.summaries, clean.summaries);
    assert!(
        changed.cache.hits >= 1 && changed.cache.misses >= 1,
        "expected reuse for unrelated code and rechecking for changed contracts: {:?}",
        changed.cache
    );
}

#[test]
fn fixing_a_writable_callee_rechecks_previously_rejected_calls() {
    let initial = r#"
        fn set(items: &mut [i32], i: usize) {
            if i < items.len() { items[i] = 7; }
            10 / 0;
        }
        fn entry() {
            let mut items = [1, 2];
            set(&mut items, 1);
        }
    "#;
    let dir = TestDir::new();
    let path = dir.0.join("main.hue");
    fs::write(&path, initial).unwrap();
    let mut session = Session::default();
    let rejected = session.check(&path, Settings::default());
    for code in ["HUE-M007", "HUE-M090"] {
        assert!(
            rejected
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == code),
            "{:#?}",
            rejected.diagnostics
        );
    }

    fs::write(&path, initial.replace("10 / 0", "10 / 2")).unwrap();
    let repaired = session.check(&path, Settings::default());
    let clean = Session::default().check(&path, Settings::default());
    assert!(
        repaired.diagnostics.is_empty(),
        "{:#?}",
        repaired.diagnostics
    );
    assert_eq!(repaired.cache.misses, 2);
    assert_eq!(repaired.diagnostics, clean.diagnostics);
    assert_eq!(repaired.summaries, clean.summaries);
}

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "hue-obligations-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
