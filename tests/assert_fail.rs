use serde_json::Value;
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = env::temp_dir().join(format!(
            "hue-assert-fail-{}-{stamp}.hue",
            std::process::id()
        ));
        Self(path)
    }

    fn run(&self, source: &str, command: &str, success: bool) -> Value {
        fs::write(&self.0, source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .arg(command)
            .arg(&self.0)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(
            output.status.success(),
            success,
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[test]
fn independent_blocks_match_exact_diagnostics_at_original_lines() {
    let file = Fixture::new();
    let code = include_str!("../examples/failure_types/assert_fail.hue");
    let report = file.run(code, "test", true);
    assert_eq!(report["passed"], 3);
    assert_eq!(report["tests"][0]["diagnostics"][0]["code"], "HUE-M001");
    assert_eq!(report["tests"][0]["diagnostics"][0]["location"]["line"], 4);
    assert_eq!(report["tests"][1]["diagnostics"][0]["code"], "HUE-M009");
    assert_eq!(report["tests"][1]["diagnostics"][0]["location"]["line"], 12);
    file.run(code, "check", false);
}

#[test]
fn accepted_code_wrong_code_and_additional_errors_do_not_pass() {
    let file = Fixture::new();
    for (case, status) in [
        (
            r#"#[assert_fail("HUE-M009", { fn f() { #[assert_eq(1, 1)]; } })]"#,
            "UNEXPECTED_SUCCESS",
        ),
        (
            r#"#[assert_fail("HUE-M001", { fn f() { #[assert_eq(1, 2)]; } })]"#,
            "WRONG_DIAGNOSTIC",
        ),
        (
            r#"#[assert_fail("HUE-M009", { fn f() { #[assert_eq(1, 2)]; } fn g(a: &[i32], i: usize) -> i32 { return a[i]; } })]"#,
            "WRONG_DIAGNOSTIC",
        ),
    ] {
        let report = file.run(case, "test", false);
        assert_eq!(report["tests"][0]["status"], status, "{report}");
    }
}

#[test]
fn malformed_wrappers_and_non_test_source_fail_without_running_any_block() {
    let file = Fixture::new();
    for case in [
        "",
        "fn main() {}",
        r#"#[assert_fail("stuff", { fn f() {} })]"#,
        r#"#assert_fail("HUE-M009") { fn f() {}"#,
        r#"#[assert_fail("HUE-M009", { fn f() { #[assert_eq(1, 2)]; } })] fn main() {}"#,
    ] {
        let report = file.run(case, "test", false);
        assert_eq!(report["tests"].as_array().unwrap().len(), 0);
        assert_eq!(report["diagnostics"][0]["code"], "HUE-TEST001");
    }
}

#[test]
fn unpinned_failure_reports_the_code_but_still_requires_exactly_one_local_failure() {
    let fixture = Fixture::new();
    let found = fixture.run(
        "#[assert_fail({ fn f() { #[assert_ne(1, 1)]; } })]",
        "test",
        true,
    );
    assert!(found["tests"][0]["expected_code"].is_null());
    assert_eq!(found["tests"][0]["actual_code"], "HUE-M009");
    assert_eq!(found["tests"][0]["status"], "FAILURE_FOUND");

    let accepted = fixture.run("#[assert_fail({ fn f() {} })]", "test", false);
    assert_eq!(accepted["tests"][0]["status"], "UNEXPECTED_SUCCESS");
    assert!(accepted["tests"][0]["actual_code"].is_null());

    let ambiguous = fixture.run(
        "#[assert_fail({ fn f() { #[assert_ne(1, 1)]; } fn g() { #[assert_eq(2, 3)]; } })]",
        "test",
        false,
    );
    assert_eq!(ambiguous["tests"][0]["status"], "AMBIGUOUS_FAILURE");
    assert_eq!(
        ambiguous["tests"][0]["diagnostics"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn paired_memory_examples_reject_one_precise_error_and_accept_the_fix() {
    let file = Fixture::new();
    let pairs = [
        (
            include_str!("../examples/failure_types/memory_alias_fail.hue"),
            include_str!("../examples/failure_types/memory_alias_fixed.hue"),
            "HUE-M001",
        ),
        (
            include_str!("../examples/failure_types/memory_disjoint_fail.hue"),
            include_str!("../examples/failure_types/memory_disjoint_fixed.hue"),
            "HUE-M009",
        ),
        (
            include_str!("../examples/failure_types/memory_lifetime_fail.hue"),
            include_str!("../examples/failure_types/memory_lifetime_fixed.hue"),
            "HUE-M003",
        ),
    ];

    for (rejected, fixed, code) in pairs {
        let report = file.run(rejected, "test", true);
        assert_eq!(report["passed"], 1, "{report}");
        let test = &report["tests"][0];
        assert_eq!(test["actual_code"], code, "{report}");
        assert_eq!(test["diagnostics"].as_array().unwrap().len(), 1, "{report}");
        file.run(fixed, "check", true);
    }
}

#[test]
fn bracketed_proofs_keep_contract_and_runtime_guard_semantics() {
    let file = Fixture::new();
    file.run(
        include_str!("../examples/contract_calls.hue"),
        "check",
        true,
    );
    let report = file.run(
        r#"#[assert_fail({
            fn next(index: usize) -> usize req: [index < 3] ens: [result < 4] { index + 1 }
            fn bad() -> usize { next(3) }
        })]
        #[assert_fail("HUE-M009", {
            fn bad() { #[assert(false)]; }
        })]"#,
        "test",
        true,
    );
    assert_eq!(report["passed"], 2, "{report}");
}

#[test]
fn bracketed_builtins_and_staged_names_share_the_compiler_path() {
    let file = Fixture::new();
    file.run(
        r#"#[target(freestanding)]
        #[align(8)]
        struct Word { value: i32 }
        fn twice(x: i32) -> i32 req: [x >= 0, x <= 100] { x + x }
        macro identity { ($x:expr) => { $x } }
        #[ensures(result == 6)]
        fn main() -> i32 {
            let value = #twice(3);
            #[assert_eq(value, #identity[6])];
            #[assert_ne(value, 0)];
            value
        }"#,
        "check",
        true,
    );
}
