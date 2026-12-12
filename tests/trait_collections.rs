use hue::{Session, Settings, native};
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = env::temp_dir().join(format!(
            "hue-trait-collections-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn scoped(&self, provider: &str) {
        for (name, source) in [
            (
                "model.hue",
                r#"
export trait Score { export fn score(&self) -> u32; }
export struct Tile { export value: u32 }
"#,
            ),
            (
                "a.hue",
                r#"
export use pkg::model::Score;
use pkg::model::Tile;
export impl Score for Tile { fn score(&self) -> u32 { (*self).value } }
"#,
            ),
            (
                "b.hue",
                r#"
export use pkg::model::Score;
use pkg::model::Tile;
export impl Score for Tile { fn score(&self) -> u32 { 9 } }
"#,
            ),
            (
                "consumer.hue",
                r#"
use pkg::b as B;
use pkg::model::Score;
use impl B::Score for pkg::model::Tile;
export fn read(value: &Score) -> u32 { value.score() }
"#,
            ),
        ] {
            fs::write(self.0.join(name), source).unwrap();
        }
        fs::write(
            self.0.join("main.hue"),
            SCOPED.replace("SELECTED", provider),
        )
        .unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const SCOPED: &str = r#"
use a as A;
use b as B;
use model::Score;
use impl SELECTED::Score for model::Tile;
fn main() -> i32 {
    let value = model::Tile { value: 2 };
    let witness: &Score = &value;
    if consumer::read(witness) == 2 { 0 } else { 1 }
}
"#;

fn collection_example() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/trait_collections")
}

#[test]
fn concrete_slice_contract_and_borrowed_dispatch_verify_together() {
    let check = Session::default().check(&collection_example(), Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let concrete = check
        .functions
        .iter()
        .find(|function| {
            function.signature.name.contains("score_concrete::<")
                && function.signature.name.contains("Circle")
        })
        .unwrap();
    assert_eq!(concrete.callees.len(), 1);
    let erased = check
        .functions
        .iter()
        .find(|function| function.signature.name == "score_erased")
        .unwrap();
    assert!(erased.callees.is_empty());
}

#[test]
fn edited_scoped_selection_matches_a_clean_native_check() {
    let fixture = Fixture::new();
    let mut session = Session::default();
    fixture.scoped("A");
    let before = session.check(&fixture.0, Settings::default());
    assert!(before.diagnostics.is_empty(), "{:#?}", before.diagnostics);
    let original = native::emit(&before).unwrap().units;
    fixture.scoped("B");
    let warm = session.check(&fixture.0, Settings::default());
    let clean = Session::default().check(&fixture.0, Settings::default());
    assert!(warm.diagnostics.is_empty(), "{:#?}", warm.diagnostics);
    let updated = native::emit(&warm).unwrap().units;
    assert_eq!(updated, native::emit(&clean).unwrap().units);
    assert_ne!(original, updated);
}

#[test]
fn edited_trait_guarantee_invalidates_dynamic_caller_proof() {
    let fixture = Fixture::new();
    let body = r#"
        use shapes::Score;
        fn use_score(value: &Score) {
            let score = value.score();
            #assert score <= 4;
        }
        fn main() {
            let tile = shapes::Tile { code: 7 };
            use_score(&tile);
        }
    "#;
    fs::write(fixture.0.join("main.hue"), body).unwrap();
    let shapes = fixture.0.join("shapes.hue");
    let source = r#"
        export trait Score { export fn score(&self) -> i32 ens: [0 <= result, result <= LIMIT]; }
        export struct Tile { export code: i32 }
        impl Score for Tile { fn score(&self) -> i32 { 4 } }
    "#;
    fs::write(&shapes, source.replace("LIMIT", "4")).unwrap();
    let mut session = Session::default();
    let accepted = session.check(&fixture.0, Settings::default());
    assert!(
        accepted.diagnostics.is_empty(),
        "{:#?}",
        accepted.diagnostics
    );
    fs::write(&shapes, source.replace("LIMIT", "8")).unwrap();
    let warm = session.check(&fixture.0, Settings::default());
    let clean = Session::default().check(&fixture.0, Settings::default());
    assert_eq!(warm.diagnostics, clean.diagnostics);
    assert!(
        warm.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "HUE-M009")
    );
}

#[test]
#[ignore = "requires the packaged Windows CLI or a host C compiler"]
fn ordered_collection_and_captured_witness_execute_on_both_backends() {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI"),
    };
    let fixture = Fixture::new();
    fixture.scoped("A");
    let output = fixture.0.join("example.exe");
    for project in [collection_example(), fixture.0.clone()] {
        for backend in ["c", "cranelift"] {
            for release in [false, true] {
                let mut build = Command::new(&cli);
                build
                    .arg("build")
                    .arg(&project)
                    .args(["--backend", backend, "--out"])
                    .arg(&output);
                if release {
                    build.arg("--release");
                }
                let result = build.output().unwrap();
                assert!(
                    result.status.success(),
                    "{backend}: {}",
                    String::from_utf8_lossy(&result.stderr)
                );
                assert_eq!(Command::new(&output).status().unwrap().code(), Some(0));
            }
        }
    }
}
