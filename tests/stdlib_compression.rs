use hue::{
    Session, Settings,
    native::{self, Optimizations},
};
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

fn native_compiler() -> PathBuf {
    let compiler = if cfg!(windows) {
        PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged hue.exe"))
    } else {
        PathBuf::from(env!("CARGO_BIN_EXE_hue"))
    };
    fs::canonicalize(compiler).unwrap()
}

#[test]
#[ignore = "requires the packaged Windows compiler or a Linux native C toolchain"]
fn compression_interop_round_trips_on_both_backends() {
    let compiler = native_compiler();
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

#[test]
fn decoder_guards_cover_the_whole_condition_only_on_request() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/std_stress_ffi.hue");
    let check = Session::one_shot().check(&path, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(
        !check
            .runtime_entry_summary()
            .unwrap()
            .independently_verified()
    );
    for instrument_trust in [false, true] {
        let opts = Optimizations {
            instrument_trust,
            ..Default::default()
        };
        let c = native::emit_c(&check, 1, opts).unwrap();
        let source = c.units.join("\n");
        let count = if instrument_trust { 2 } else { 0 };
        assert_eq!(c.instrumented_postconditions.len(), count);
        assert_eq!(source.matches("__builtin_trap()").count(), count);
        for symbol in ["hue_std_deflate_encode(", "hue_std_deflate_decode("] {
            assert_eq!(source.matches(symbol).count(), 1, "{symbol}");
        }
        #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
        for release in [false, true] {
            let out = native::emit_cranelift_with_options(&check, release, true, opts).unwrap();
            let ir = out.code.ir.unwrap();
            assert_eq!(ir.matches("trapz ").count(), count);
        }
    }
}

#[test]
#[ignore = "requires C and Cranelift tools and traps in child processes"]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn decoder_faults_distinguish_a_false_bound_from_an_in_range_wrong_answer() {
    let cli = native_compiler();
    // Keep faults out of the installed library. Use the actual wrapper,
    // dependencies and bridge with only the indicated C statement edited.
    let program = include_str!("fixtures/std_stress_ffi.hue")
        .replace("use std::compress::deflate;", "use pkg::compress::deflate;");
    let fixture = Fixture::new(&program);
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("std/src");
    let vendor = "compress/vendor/zlib";
    fs::create_dir_all(fixture.0.join(vendor)).unwrap();
    for file in [
        "compress.hue",
        "compress/deflate.hue",
        "compress/codec_bridge.h",
    ] {
        fs::copy(src.join(file), fixture.0.join(file)).unwrap();
    }
    for entry in fs::read_dir(src.join(vendor)).unwrap() {
        let file = entry.unwrap();
        if file.file_type().unwrap().is_file() {
            fs::copy(file.path(), fixture.0.join(vendor).join(file.file_name())).unwrap();
        }
    }
    let bridge = include_str!("../std/src/compress/deflate_bridge.c");
    let capacity = "size_t capacity = hue_codec_min((size_t)output_len, (size_t)max_output);";
    let lie = |condition: &str| {
        assert_eq!(bridge.matches(capacity).count(), 1);
        bridge.replace(
            capacity,
            &format!("if ({condition}) return 512;\n    {capacity}"),
        )
    };
    let trailing = "return consumed == input_len ? written : hue_codec_error(HUE_CODEC_INVALID);";
    assert_eq!(bridge.matches(trailing).count(), 1);
    for (case, edited, exit) in [
        ("original", bridge.to_owned(), Some(0)),
        // Still in bounds. The independent behavior test must catch this.
        (
            "trailing",
            bridge.replace(trailing, "return written;"),
            Some(10),
        ),
        // Each false scalar violates exactly one conjunct. Neither stub
        // writes to memory or uses the fabricated count as an index.
        (
            "extent",
            lie("output_len == 511 && max_output == 512"),
            None,
        ),
        (
            "budget",
            lie("output_len == 512 && max_output == 511"),
            None,
        ),
    ] {
        fs::write(fixture.0.join("compress/deflate_bridge.c"), edited).unwrap();
        let (out, audit) = fixture.run(
            &cli,
            &[
                "verify",
                "main.hue",
                "--clean",
                "--audit",
                "--deny-unchecked",
            ],
        );
        assert!(out.status.success(), "{case}: {}", audit["diagnostics"]);
        assert_eq!(audit["audit"]["status"], "CONDITIONAL");
        for backend in ["c", "cranelift"] {
            let (out, build) = fixture.run(
                &cli,
                &[
                    "build",
                    "main.hue",
                    "--clean",
                    "--release",
                    "--backend",
                    backend,
                    "--instrument-trust",
                    "--out",
                    "decoder.exe",
                ],
            );
            assert!(
                out.status.success(),
                "{case} {backend}: {}",
                build["diagnostics"]
            );
            let guards = build["native"]["instrumented_postconditions"]
                .as_array()
                .unwrap();
            assert_eq!(guards.len(), 2);
            assert!(guards.iter().any(|g| {
                g["source_line"]
                    .as_str()
                    .unwrap()
                    .contains("result <= output.len() && result <= max_output")
            }));
            let status = Command::new(fixture.0.join("decoder.exe"))
                .current_dir(&fixture.0)
                .status()
                .unwrap();
            eprintln!("{case} {backend}: {status}");
            if let Some(code) = exit {
                assert_eq!(status.code(), Some(code), "{case} {backend}");
            } else {
                #[cfg(windows)]
                assert_eq!(
                    status.code().map(|v| v as u32),
                    Some(0xc000001d),
                    "{case} {backend}"
                );
                #[cfg(target_os = "linux")]
                {
                    use std::os::unix::process::ExitStatusExt;
                    assert_eq!(status.signal(), Some(4), "{case} {backend}");
                }
            }
        }
    }
}
