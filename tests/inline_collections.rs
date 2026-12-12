use hue::{Session, Settings, VerificationStatus, native};
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

const SCENE: &str = include_str!("../examples/inline_scene/scene.hue");
const APP: &str = include_str!("../examples/inline_scene/main.hue");
const BUFFER: &str = include_str!("../examples/valid/buffer_edit.hue");

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let clock = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = env::temp_dir().join(format!(
            "hue-inline-collections-{}-{clock}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn collection_examples_are_verified_and_emit_without_heap_operations() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    fs::write(fixture.0.join("scene.hue"), SCENE).unwrap();
    for source in [APP, BUFFER] {
        fs::write(&entry, source).unwrap();
        let report = Session::default().check(&entry, Settings::default());
        assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
        for (summary, function) in report.summaries.iter().zip(&report.project.functions) {
            if report.project.is_std_module(function.module) {
                continue;
            }
            assert_eq!(summary.status, VerificationStatus::Verified);
            assert!(!summary.effects.may_allocate);
            assert!(!summary.assumes_foreign_contracts);
        }
        let c = native::emit(&report).unwrap().units.join("\n");
        assert!(!c.contains("malloc(") && !c.contains("free("));
        let native = native::emit_cranelift(&report, false, false).unwrap();
        assert!(!native.code.bytes.is_empty());
    }
}

#[test]
fn removal_invalidates_a_present_slot_proof() {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fail/buffer_stale_element.hue");
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("verify")
        .arg(path)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let failure = &report["diagnostics"][0];
    assert_eq!(failure["code"], "HUE-M006");
    assert_eq!(failure["status"], "UNPROVEN");
    assert_eq!(failure["location"]["line"], 7);
    assert_eq!(failure["related"][0]["location"]["line"], 6);
    assert!(failure["help"][0].as_str().unwrap().contains("None"));
}

#[test]
fn an_out_of_bounds_scene_edit_fails_warm_and_clean() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let implementation = fixture.0.join("scene.hue");
    fs::write(&entry, APP).unwrap();
    fs::write(&implementation, SCENE).unwrap();
    let settings = Settings::default();
    let mut session = Session::default();
    assert!(session.check(&entry, settings).diagnostics.is_empty());
    let unchanged = session.check(&entry, settings);
    assert_eq!(unchanged.cache.misses, 0);
    let edited = SCENE.replacen(
        "if key.slot >= scene.len() {",
        "let positions = [0, 0, 0, 0]; let outside = positions[4]; if key.slot >= scene.len() {",
        1,
    );
    assert_ne!(edited, SCENE);
    fs::write(implementation, edited).unwrap();
    let warm = session.check(&entry, settings);
    let clean = Session::default().check(&entry, settings);
    assert_eq!(warm.diagnostics, clean.diagnostics);
    let error = warm
        .diagnostics
        .iter()
        .find(|error| error.code == "HUE-M001")
        .unwrap();
    assert_eq!(error.status.as_deref(), Some("VIOLATION"));
    assert!(native::emit(&warm).is_err());
    assert!(native::emit_cranelift(&warm, false, false).is_err());
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang and host C compiler"]
fn collection_examples_execute_on_both_native_backends() {
    let compiler = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI"),
    };
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let executable = fixture.0.join("collections.exe");
    fs::write(fixture.0.join("scene.hue"), SCENE).unwrap();
    for (example, source) in [("inline scene", APP), ("generic buffer", BUFFER)] {
        fs::write(&entry, source).unwrap();
        for backend in ["c", "cranelift"] {
            for release in [false, true] {
                let mut build = Command::new(&compiler);
                build.current_dir(&fixture.0).arg("build").arg(&entry);
                build.args(["--backend", backend, "--out"]).arg(&executable);
                if release {
                    build.arg("--release");
                }
                let output = build.output().unwrap();
                assert!(
                    output.status.success(),
                    "{example} {backend}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                assert_eq!(
                    Command::new(&executable).status().unwrap().code(),
                    Some(0),
                    "{example} {backend} release={release}"
                );
            }
        }
    }
}
