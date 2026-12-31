use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        Self::at(SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos())
    }

    fn at(now: u128) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let directory = env::temp_dir().join(format!(
            "hue-byte-io-{}-{now}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&directory).unwrap();
        Self(directory)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn byte_io_fixtures_are_independent_in_one_clock_tick() {
    let tick = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let first = Fixture::at(tick);
    let second = Fixture::at(tick);
    assert_ne!(first.0, second.0);
    drop(first);
    assert!(second.0.is_dir());
}

const VIEW: &str = r#"
use std::ffi::CStr;
fn main() -> i32 {
    let mut bytes: [u8; 4] = [6, 1, 2, 7];
    let mut window = bytes[1..3];
    let label = CStr::literal("ok");
    let status = trusted C(window, label) -> i32 effects: [Write(window), Read(label)] {
        if (window_len != 2 || strcmp(label, "ok") != 0) return 1;
        window_data[0] = 90;
        window_data[1] = 91;
        return 0;
    };
    #[assert(bytes[0] == 6 && bytes[3] == 7)];
    if status == 0 && bytes[1] == 90 && bytes[2] == 91 { 0 } else { 1 }
}
"#;

#[test]
fn foreign_view_write_invalidates_only_the_written_window() {
    let fixture = Fixture::new();
    let source = fixture.0.join("main.hue");
    fs::write(&source, VIEW).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["verify", "--json"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );

    fs::write(
        &source,
        VIEW.replace(
            "#[assert(bytes[0] == 6 && bytes[3] == 7)];",
            "#[assert(bytes[1] == 1)];",
        ),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["verify"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(!out.status.success(), "a write invalidates the old byte");
    assert!(String::from_utf8_lossy(&out.stderr).contains("assert"));
}

#[test]
fn pure_asset_primitives_check_on_freestanding_targets() {
    let fixture = Fixture::new();
    let source = fixture.0.join("main.hue");
    let pure = r#"
#[target(freestanding)]
use std::bits::read_bits;
use std::compress::predict::restore_delta_u16;
fn main() {
    let bytes: [u8; 2] = [6, 0];
    let delta = read_bits(&bytes, 1, 3) ?? 0;
    let _sample = restore_delta_u16(21, i32(delta % 10));
}
"#;
    let with_file_import = pure.replace(
        "use std::bits::read_bits;",
        "use std::bits::read_bits; use std::fs::File;",
    );
    let with_file_call = with_file_import
        .replace("fn main() {", "use std::ffi::CStr; @fn main() {")
        .replace(
            "let bytes: [u8; 2]",
            r#"let mut data: [u8; 4] = [0, 0, 0, 0];
    let _transfer = File::read_all@(CStr::literal("asset.bin"), &mut data);
    let bytes: [u8; 2]"#,
        );
    let with_zstd_import = pure.replace(
        "use std::bits::read_bits;",
        "use std::bits::read_bits; use std::compress::zstd;",
    );
    for (program, expected_error) in [
        (pure.to_string(), None),
        (with_file_import, None),
        (with_file_call, Some(("HUE-R017", "provider 'FileSystem' has no implementation"))),
        (with_zstd_import, Some(("HUE-R004", "std::compress::zstd"))),
    ] {
        fs::write(&source, program).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .arg("verify")
            .arg(&source)
            .arg("--json")
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        if let Some((code, api)) = expected_error {
            assert!(!output.status.success(), "{report}");
            let diagnostic = &report["diagnostics"][0];
            assert_eq!(diagnostic["code"], code, "{report}");
            let message = diagnostic["message"].as_str().unwrap();
            assert!(
                message.contains(api) && (code == "HUE-R017" || message.contains("requires a hosted target")),
                "{report}"
            );
        } else {
            assert!(output.status.success(), "{report}");
            assert_eq!(report["status"], "VERIFIED");
        }
    }
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang and a host C compiler"]
fn foreign_views_and_c_strings_run_with_both_backends() {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI to packaged hue.exe"),
    };
    let fixture = Fixture::new();
    let source = fixture.0.join("main.hue");
    fs::write(&source, VIEW).unwrap();
    let executable = fixture.0.join("native.exe");
    for backend in ["c", "cranelift"] {
        let out = Command::new(&cli)
            .current_dir(&fixture.0)
            .arg("build")
            .arg(&source)
            .args(["--backend", backend, "--out"])
            .arg(&executable)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{backend}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            Command::new(&executable).status().unwrap().code(),
            Some(0),
            "{backend}"
        );
        let example =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/packed_animation/main.hue");
        let result = Command::new(&cli)
            .current_dir(&fixture.0)
            .arg("build")
            .arg(example)
            .args(["--backend", backend, "--deny-trusted-c", "--out"])
            .arg(&executable)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "pure {backend}\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            Command::new(&executable).status().unwrap().code(),
            Some(0),
            "pure {backend}"
        );
    }
}
