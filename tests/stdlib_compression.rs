use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let timestamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let directory = env::temp_dir().join(format!(
            "hue-stdlib-compression-{}-{timestamp}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("main.hue"), source).unwrap();
        Self(directory)
    }

    fn run(&self, compiler: &Path, arguments: &[&str]) -> (Output, Value) {
        let output = Command::new(compiler)
            .current_dir(&self.0)
            .args(arguments)
            .arg("--json")
            .output()
            .unwrap();
        let report = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}\n{:?}", output));
        (output, report)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn native_codec_calls_reject_overlapping_input_and_output() {
    let fixture = Fixture::new(
        r#"
        use std::compress::zstd::decode_raw;
        @fn main() {
            let mut bytes: [u8; 4] = [1, 2, 3, 4];
            let decoded = decode_raw@(&bytes, &mut bytes, 4);
        }
        "#,
    );
    let compiler = Path::new(env!("CARGO_BIN_EXE_hue"));
    let (output, report) = fixture.run(compiler, &["verify", "main.hue", "--clean"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                diagnostic["code"] == "HUE-M009"
                    && diagnostic["required"].to_string().contains("Disjoint")
            }),
        "{report:#}"
    );
}

#[test]
fn pure_rle_compiles_without_a_foreign_assumption() {
    let fixture = Fixture::new(
        r#"
        [#target: { freestanding }]
        use std::compress::rle::parse;
        use std::compress::rle::expand;

        fn main() -> i32 {
            let encoded: [u8; 2] = [4, 77];
            let mut output: [u8; 4] = [0, 0, 0, 0];
            let result = expand(parse(&encoded), &mut output, 4);
            if result.status == 0 && output[3] == 77 { 0 } else { 1 }
        }
        "#,
    );
    let compiler = Path::new(env!("CARGO_BIN_EXE_hue"));
    let (output, report) = fixture.run(compiler, &["verify", "main.hue", "--clean"]);
    assert!(output.status.success(), "{report:#}");
    assert_eq!(report["assumes_foreign_contracts"], false, "{report:#}");
}

#[test]
#[ignore = "requires the packaged Windows compiler or a Linux native C toolchain"]
fn compression_interop_round_trips_on_both_backends() {
    let compiler = if cfg!(windows) {
        PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged hue.exe"))
    } else {
        PathBuf::from(env!("CARGO_BIN_EXE_hue"))
    };
    let compiler = fs::canonicalize(compiler).unwrap();
    let fixture = Fixture::new(include_str!("../examples/compression/main.hue"));
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let mut arguments = vec![
                "build",
                "main.hue",
                "--backend",
                backend,
                "--out",
                "codec.exe",
                "--clean",
            ];
            if release {
                arguments.push("--release");
            }
            let (output, report) = fixture.run(&compiler, &arguments);
            assert!(output.status.success(), "{report:#}");
            assert!(
                !report["trusted_c_interfaces"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
            let run = Command::new(fixture.0.join("codec.exe")).status().unwrap();
            assert_eq!(run.code(), Some(0), "{backend}, release {release}");
        }
    }
}
