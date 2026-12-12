use hue::{Session, Settings, native};
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = env::temp_dir().join(format!("hue-scoped-alloc-{}-{stamp}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn example(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(name)
}

#[test]
fn provider_selection_emits_separate_direct_call_paths() {
    let check = Session::default().check(&example("scoped_allocation"), Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let c = native::emit(&check).unwrap().units.join("\n");
    assert_eq!(c.matches("malloc(sizeof(int32_t))").count(), 1, "{c}");
    let code = native::emit_cranelift(&check, true, true)
        .unwrap()
        .code
        .ir
        .unwrap();
    assert!(code.matches("; allocate (hue_f").count() >= 2, "{code}");
}

#[test]
fn invalid_scopes_and_stale_backing_are_rejected() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let mut session = Session::default();
    for (code, source) in [
        (
            "HUE-M014",
            "struct Heap { x: i32 } @fn main() { [#allocator: { Heap }] let a = try_alloc@(0); }",
        ),
        (
            "HUE-T046",
            "fn main() { let a = 1; [#allocator: { std::alloc::Refuse }] }",
        ),
        (
            "HUE-M013",
            "[#target: { freestanding }] [#allocator: { std::alloc::Heap }] fn main() {}",
        ),
        (
            "HUE-M010",
            "@fn main() { [#allocator: { std::alloc::Refuse }] let a = @1; }",
        ),
        (
            "HUE-M010",
            "[#allocator: { std::alloc::Refuse }] @fn main() { let a = @1; }",
        ),
        (
            "HUE-M003",
            "@fn main() -> i32 { let a = try_alloc@([1, 2]); if a == None { return 0; } let owner = a.inner(); let old = &(*owner)[0]; ~owner; *old }",
        ),
    ] {
        fs::write(&entry, source).unwrap();
        let check = session.check(
            &entry,
            Settings {
                assume_allocation_success: true,
            },
        );
        assert!(
            check.diagnostics.iter().any(|item| item.code == code),
            "{source}\n{:#?}",
            check.diagnostics
        );
    }
}

#[test]
fn changing_provider_alias_invalidates_verified_block() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let imports = fixture.0.join("provider.hue");
    fs::write(
        &entry,
        r#"

@fn main() {
    [#allocator: { provider::Selected }]
    let result = try_alloc@(1);
    #assert result == None;
}
"#,
    )
    .unwrap();
    let mut session = Session::default();
    fs::write(&imports, "export use std::alloc::Refuse as Selected;").unwrap();
    assert!(
        session
            .check(&entry, Settings::default())
            .diagnostics
            .is_empty()
    );
    fs::write(&imports, "export use std::alloc::Heap as Selected;").unwrap();
    let cached = session.check(&entry, Settings::default());
    let clean = Session::default().check(&entry, Settings::default());
    assert_eq!(cached.diagnostics, clean.diagnostics);
    assert!(
        cached
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "HUE-M009")
    );
}

#[test]
#[ignore = "requires packaged Windows Hue or host C compiler"]
fn emits_scoped_providers_and_fallible_buffer_growth_on_both_backends() {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI"),
    };
    let fixture = Fixture::new();
    let executable = fixture.0.join("alloc.exe");
    for name in ["scoped_allocation", "owned_buffer_growth"] {
        for backend in ["c", "cranelift"] {
            for release in [false, true] {
                let mut build = Command::new(&cli);
                build.arg("build").arg(example(name));
                build.args(["--backend", backend, "--out"]).arg(&executable);
                if release {
                    build.arg("--release");
                }
                let output = build.output().unwrap();
                assert!(
                    output.status.success(),
                    "{name} {backend}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                assert_eq!(
                    Command::new(&executable).status().unwrap().code(),
                    Some(0),
                    "{name} {backend} release={release}"
                );
            }
        }
    }
}
