use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let now = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root = env::temp_dir().join(format!("hue-layout-{}-{now}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn layout_obligations_reject_unsupported_or_false_queries() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("data.hue"),
        "export struct Sample { code: u8 }",
    )
    .unwrap();
    for (source, expected) in [
        ("fn main() { #assert size_of::<[u16; 4]>() == 8; }", None),
        (
            "fn main() { #assert size_of::<[u16; 4]>() == 7; }",
            Some("HUE-M009"),
        ),
        (
            "fn main() { let count = size_of::<@u8>(); }",
            Some("HUE-T044"),
        ),
        (
            "fn main() { let at = offset_of::<data::Sample>(code); }",
            Some("HUE-T044"),
        ),
        (
            "[#align: { 6 }] struct Item { id: i32 } fn main() {}",
            Some("HUE-P001"),
        ),
    ] {
        fs::write(fixture.0.join("main.hue"), source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&fixture.0)
            .args(["verify", "main.hue", "--json"])
            .output()
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.success(), expected.is_none(), "{json:#}");
        if let Some(code) = expected {
            assert_eq!(json["diagnostics"][0]["code"], code, "{json:#}");
        }
    }
}

#[test]
fn layout_edit_rechecks_folded_constants_with_a_persistent_cache() {
    let fixture = Fixture::new();
    let record = fixture.0.join("data.hue");
    fs::write(
        &record,
        "[#align: { 16 }] export struct Sample { code: u8 }",
    )
    .unwrap();
    fs::write(
        fixture.0.join("main.hue"),
        "fn main() { #assert size_of::<data::Sample>() == 16; }",
    )
    .unwrap();
    let check = |options: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&fixture.0)
            .args(["verify", "main.hue", "--json"])
            .args(options)
            .output()
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        (output.status.success(), json)
    };
    let cache = ["--proof-cache", "proofs.json"];
    assert!(check(&cache).0);
    fs::write(&record, "[#align: { 8 }] export struct Sample { code: u8 }").unwrap();
    let (valid, warm) = check(&cache);
    let (clean_valid, clean) = check(&["--clean"]);
    assert!(!valid && !clean_valid, "{warm:#}\n{clean:#}");
    assert_eq!(warm["diagnostics"], clean["diagnostics"]);
    assert_eq!(warm["diagnostics"][0]["code"], "HUE-M009");
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang and host C compiler"]
fn emitted_record_address_and_stride_match_layout_queries() {
    let compiler = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI"),
    };
    let fixture = Fixture::new();
    let source = fixture.0.join("main.hue");
    fs::write(&source, include_str!("../examples/native_layout/main.hue")).unwrap();
    let executable = fixture.0.join("layout.exe");
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let mut build = Command::new(&compiler);
            build
                .current_dir(&fixture.0)
                .args(["build", "main.hue", "--backend", backend, "--out"])
                .arg(&executable);
            if release {
                build.arg("--release");
            }
            let output = build.output().unwrap();
            assert!(
                output.status.success(),
                "{backend}:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                Command::new(&executable).status().unwrap().code(),
                Some(0),
                "{backend} release={release}"
            );
        }
    }
}
