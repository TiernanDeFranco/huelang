use hue::{Session, Settings};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let time = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = env::temp_dir().join(format!("hue-binary-{}-{time}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, source: &str) -> PathBuf {
        let path = self.0.join("main.hue");
        fs::write(&path, source).unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn integer_conversions_and_shifts_require_representable_results() {
    let directory = Fixture::new();
    let source = directory.write(
        "
fn pack(value: u8, count: usize) -> Option<u16> {
    if count >= 8 { return None; }
    u16(value).shl(count)
}
fn main() -> i32 {
    #[assert(i64(i8(-1)) == -1)];
    #[assert(u8(u16(255)) == 255)];
    #[assert(u32(16).shr(2).bit_and(7).bit_xor(6).bit_or(8) == 10)];
    let baked = #u64[1].shl(63);
    #[assert(baked == 9223372036854775808)];
    let field = #pack[255, 7];
    #[assert(field != None)];
    #[assert(field.inner() == 32640)];
    0
}
",
    );
    let accepted = Session::default().check(&source, Settings::default());
    assert!(
        accepted.diagnostics.is_empty(),
        "{:#?}",
        accepted.diagnostics
    );

    for (source, expected) in [
        ("fn bad(value: u32) -> u8 { u8(value) }", "conversion"),
        (
            "fn bad(count: usize) -> u32 { u32(1).shl(count) }",
            "Shift count",
        ),
        ("fn bad() -> u8 { u8(128).shl(1) }", "Left shift"),
        ("fn bad() -> u64 { u64(1).shr(64) }", "Shift count"),
    ] {
        let path = directory.write(source);
        let rejected = Session::default().check(&path, Settings::default());
        assert!(
            rejected.diagnostics.iter().any(|diagnostic| {
                diagnostic.code == "HUE-M007" && diagnostic.message.contains(expected)
            }),
            "{source}: {:#?}",
            rejected.diagnostics,
        );
    }
}

#[test]
fn binary_example_checks_without_trust_or_allocation() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/binary_io/main.hue");
    let check = Session::default().check(&root, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let mut checked = 0;
    for (function, summary) in check.functions.iter().zip(&check.summaries) {
        let module = check.project.functions[function.id].module;
        let path = check.project.qualified_module(module);
        if matches!(path.as_str(), "std::bits" | "std::io") {
            checked += 1;
            assert!(!summary.assumes_foreign_contracts);
            assert!(!summary.effects.may_allocate);
            assert!(!summary.effects.may_deallocate);
        }
    }
    assert!(checked >= 22, "expected both binary library modules");
}

#[test]
#[ignore = "requires packaged Hue on Windows or a host native linker and C compiler"]
fn binary_round_trip_and_error_cases_run_in_both_backends() {
    let hue = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI to the packaged Windows hue.exe"),
    };
    let directory = Fixture::new();
    let source = directory.write(include_str!("../examples/binary_io/main.hue"));
    for backend in ["cranelift", "c"] {
        for release in [false, true] {
            let output = directory.0.join("roundtrip.exe");
            let mut command = Command::new(&hue);
            command.current_dir(&directory.0);
            command.arg("build").arg(&source).arg("--out").arg(&output);
            command.args(["--backend", backend, "--clean"]);
            if release {
                command.arg("--release");
            }
            let result = command.output().unwrap();
            assert!(
                result.status.success(),
                "{backend} {release}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            assert_eq!(
                Command::new(output).status().unwrap().code(),
                Some(0),
                "{backend} {release}"
            );
        }
    }
}
