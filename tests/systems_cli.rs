use hue::{Session, Settings};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

const PROJECT: &str = "examples/systems_cli";

#[test]
fn systems_cli_source_verifies_without_a_native_toolchain() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(PROJECT)
        .join("main.hue");
    let check = Session::default().check(&root, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!("hue-systems-cli-{}-{id}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn build(&self, cli: &Path, backend: &str) -> PathBuf {
        let output = self.0.join(format!("systems-cli-{backend}.exe"));
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).join(PROJECT);
        let result = Command::new(cli)
            .current_dir(&self.0)
            .args([
                "build",
                project.to_str().unwrap(),
                "--backend",
                backend,
                "--clean",
                "--out",
            ])
            .arg(&output)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        output
    }

    fn run(&self, executable: &Path, name: &str, manifest: &[u8]) -> Output {
        let directory = self.0.join(name);
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("manifest.hue"), manifest).unwrap();
        Command::new(executable)
            .current_dir(directory)
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "requires packaged Hue and native toolchains"]
fn systems_cli_runs_inputs_on_both_native_backends() {
    let cli = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .expect("set HUE_TEST_PORTABLE_CLI to the packaged hue.exe");
    let cli = fs::canonicalize(cli).unwrap();
    let fixture = Fixture::new();
    let oversized = format!("version=1\n{}", "x".repeat(200));
    type Case<'a> = (&'a str, &'a [u8], i32, Option<&'a [u8]>);
    let cases: [Case<'_>; 7] = [
        (
            "zero",
            b"version=0\nname=hue\n",
            0,
            Some(b"version=0\nstatus=ok\n"),
        ),
        (
            "one_crlf",
            b"version=7\r\nname=hue\r\n",
            0,
            Some(b"version=7\nstatus=ok\n"),
        ),
        (
            "two_later",
            b"version=42\nname=hue\nextra=true\n",
            0,
            Some(b"version=42\nstatus=ok\n"),
        ),
        (
            "three",
            b"version=255\nname=hue\n",
            0,
            Some(b"version=255\nstatus=ok\n"),
        ),
        ("bad_digit", b"version=25x\n", 2, None),
        ("out_of_range", b"version=256\n", 2, None),
        ("oversized", oversized.as_bytes(), 1, None),
    ];

    for backend in ["c", "cranelift"] {
        let executable = fixture.build(&cli, backend);
        for (name, manifest, code, expected_report) in &cases {
            let output = fixture.run(&executable, &format!("{backend}-{name}"), manifest);
            assert_eq!(output.status.code(), Some(*code), "{backend}/{name}");
            let report = fixture.0.join(format!("{backend}-{name}/manifest.report"));
            match expected_report {
                Some(expected) => {
                    assert_eq!(fs::read(report).unwrap(), *expected, "{backend}/{name}")
                }
                None => assert!(!report.exists(), "{backend}/{name}"),
            }
        }
    }
}
