//! Exercise a dynamic split, the completion boundary, and its trust assumptions.
use hue::{Session, Settings};
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::UNIX_EPOCH,
};

const EXAMPLE: &str = "examples/memory_relationships/workers";
const GOOD: &str = include_str!("../examples/memory_relationships/workers/main.hue");

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let nonce = UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = env::temp_dir().join(format!("hue-worker-scope-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn report(command: &str, file: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(EXAMPLE)
        .join(file);
    let out = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg(command)
        .arg(path)
        .arg("--json")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn submission_depends_on_the_native_barrier_but_the_two_callbacks_are_checked() {
    let result = report("verify", "main.hue");
    assert_eq!(result["status"], "CONDITIONAL");
    let functions = result["verification"].as_array().unwrap();
    let lookup = |name: &str| functions.iter().find(|f| f["function"] == name).unwrap();
    for (name, trusted) in [
        ("pkg::main::left", false),
        ("pkg::main::right", false),
        ("pkg::main::batch", true),
    ] {
        assert_eq!(
            lookup(name)["summary"]["assumes_foreign_contracts"],
            trusted,
            "{name}"
        );
    }
    let adapter = lookup("std::parallel::disjoint::hue_std_parallel_for_each_pair_u64_mut");
    assert_eq!(
        adapter["foreign_effects"]["spawned_partitions"],
        serde_json::json!([
            {"callback":2,"slice":1},{"callback":4,"slice":3}
        ])
    );
}

#[test]
fn rejected_relationships_point_at_the_intended_operation() {
    let result = report("test", "checks.hue");
    let cases = result["tests"].as_array().unwrap();
    let reasons = [
        ("HUE-F021", "partitions must be disjoint", "section[0..2]"),
        (
            "HUE-F018",
            "independent isolation proof",
            "&mut data, record",
        ),
        ("HUE-F022", "cannot borrow caller resources", "Start(job)"),
        ("HUE-M003", "invalidated storage", "pool, view, write"),
    ];
    assert_eq!(cases.len(), reasons.len());
    for (case, (code, message, site)) in cases.iter().zip(reasons) {
        assert_eq!(case["status"], "EXPECTED_FAILURE", "{case}");
        let d = &case["diagnostics"][0];
        assert_eq!(d["code"], code, "{d}");
        assert!(d["message"].as_str().unwrap().contains(message), "{d}");
        assert!(
            d["location"]["source_line"]
                .as_str()
                .unwrap()
                .contains(site),
            "{d}"
        );
    }
}

#[test]
fn incremental_submissions_recheck_partition_isolation_and_storage_lifetime() {
    let scratch = Scratch::new();
    let entry = scratch.0.join("main.hue");
    let mut session = Session::default();
    let edits = [
        (
            GOOD.replace("items[mid..items.len()]", "items[0..items.len()]"),
            "HUE-F021",
        ),
        (
            GOOD.replace("fn right(", "static mut total: u64 = 0;\nfn right(")
                .replace(
                    "*item = (*item % 100) * 2",
                    "total = n; *item = (*item % 100) * 2",
                ),
            "HUE-F018",
        ),
        (
            GOOD.replace("~owner;", "")
                .replace("if batch@((*owner)", "~owner;\n    if batch@((*owner)"),
            "HUE-M003",
        ),
    ];
    for (source, expected) in edits
        .iter()
        .flat_map(|(edit, code)| [(GOOD, None), (edit.as_str(), Some(*code))])
        .chain([(GOOD, None)])
    {
        fs::write(&entry, source).unwrap();
        let first = session.check(&entry, Settings::default());
        let warm = session.check(&entry, Settings::default());
        let clean = Session::one_shot().check(&entry, Settings::default());
        assert_eq!(first.diagnostics, clean.diagnostics);
        assert_eq!(warm.diagnostics, clean.diagnostics);
        if let Some(code) = expected {
            assert!(
                clean.diagnostics.iter().any(|d| d.code == code),
                "{:?}",
                clean.diagnostics
            );
        } else {
            assert!(clean.diagnostics.is_empty(), "{:?}", clean.diagnostics);
            assert_eq!(warm.summaries, clean.summaries);
            assert!(warm.cache.hits > 0);
        }
    }
}

#[test]
#[ignore = "requires a packaged Windows CLI or a Linux native toolchain"]
fn run_guarded_workers_before_reuse_and_release() {
    let compiler = if cfg!(windows) {
        PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged hue.exe"))
    } else {
        PathBuf::from(env!("CARGO_BIN_EXE_hue"))
    };
    let scratch = Scratch::new();
    let entry = scratch.0.join("main.hue");
    fs::write(&entry, GOOD).unwrap();
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let exe = scratch.0.join(format!("{backend}-{release}.exe"));
            let mut cmd = Command::new(&compiler);
            cmd.arg("build")
                .arg(&entry)
                .args(["--clean", "--backend", backend, "--out"])
                .arg(&exe);
            if release {
                cmd.arg("--release");
            }
            let build = cmd.output().unwrap();
            assert!(
                build.status.success(),
                "{backend} release={release}: {build:?}"
            );
            let run = Command::new(&exe).status().unwrap();
            assert_eq!(run.code(), Some(0), "{backend} release={release}");
        }
    }
}
