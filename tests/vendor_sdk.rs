#![cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]

use object::{Object, ObjectSymbol};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = env::temp_dir().join(format!(
            "hue-vendor-sdk-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        for name in [
            "main.hue",
            "vendor_sdk.h",
            "vendor_sdk.c",
            "vendor_sdk.cpp",
            "vendor_startup.cpp",
            "README.md",
            "hue.toml",
            "desktop.hue",
            "simulator.hue",
            "windows-hue.toml",
            "windows-vendor.toml",
            "linux-hue.toml",
            "linux-vendor.toml",
        ] {
            let source = fs::read(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("examples/vendor_sdk")
                    .join(name),
            )
            .unwrap();
            fs::write(root.join(name), source).unwrap();
        }
        Self { root }
    }

    fn target(&self, kind: &str) -> PathBuf {
        let prefix = if cfg!(windows) { "windows" } else { "linux" };
        self.root.join(format!("{prefix}-{kind}.toml"))
    }

    fn c_main_target(&self) -> PathBuf {
        let path = self.root.join("host-c-main.toml");
        let source = fs::read_to_string(self.target("hue")).unwrap();
        let source = source.replace(
            "entry = \"hue\"",
            "entry = \"c-main\"\nentry_symbol = \"game_main\"",
        );
        fs::write(&path, source).unwrap();
        path
    }

    fn command(&self, target: &Path, output: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_hue"));
        command
            .current_dir(&self.root)
            .args(["build", "hue.toml", "--target"])
            .arg(target)
            .args(["--out"])
            .arg(output)
            .arg("--json");
        command
    }

    fn build(&self, target: &Path, output: &Path, instrument: bool) -> (Output, Value) {
        let mut command = self.command(target, output);
        if instrument {
            command.arg("--instrument-trust");
        }
        let result = command.output().unwrap();
        let report = serde_json::from_slice(&result.stdout).unwrap_or_else(|error| {
            panic!(
                "expected JSON ({error}):\nstdout={}\nstderr={}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            )
        });
        (result, report)
    }

    fn output_name(&self, name: &str) -> PathBuf {
        self.root.join(if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        })
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn require_tools() {
    for tool in ["gcc", "g++", "clang"] {
        let available = Command::new(tool)
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success());
        assert!(
            available,
            "vendor SDK integration needs '{tool}' on PATH. Add the host C/C++ toolchain and clang, then rerun with --include-ignored"
        );
    }
}

fn symbols(path: &Path) -> BTreeSet<String> {
    let bytes = fs::read(path).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    file.symbols()
        .filter_map(|symbol| symbol.name().ok())
        .map(str::to_owned)
        .collect()
}

fn generated_dir(output: &Path) -> PathBuf {
    PathBuf::from(format!("{}.hue", output.display()))
}

#[test]
#[ignore = "requires gcc, g++, and clang on PATH for the external toolchain"]
fn external_target_builds_hue_c_cpp_round_trip_and_inspects_artifact() {
    require_tools();
    let fixture = Fixture::new();
    let hue_target = fixture.target("hue");
    let c_main_target = fixture.c_main_target();
    let vendor_target = fixture.target("vendor");

    for (name, target) in [
        ("hue-owned", hue_target),
        ("c-main", c_main_target),
        ("vendor-owned", vendor_target),
    ] {
        let output = fixture.output_name(name);
        let instrument = name == "c-main";
        let (build, report) = fixture.build(&target, &output, instrument);
        assert!(
            build.status.success(),
            "{name}: {report}\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        assert_eq!(report["status"], "BUILT", "{report}");
        assert_eq!(report["native"]["toolchain"], "external", "{report}");
        assert_eq!(
            report["native"]["checked_objects"],
            if name == "hue-owned" { 4 } else { 5 }
        );
        assert_eq!(report["native"]["instrument_trust"], instrument, "{report}");
        assert!(output.is_file(), "missing {}", output.display());

        let bridge = generated_dir(&output).join("hue_bridge.h");
        let header = fs::read_to_string(&bridge).unwrap_or_else(|error| {
            panic!("missing generated bridge {error}: {}", bridge.display())
        });
        assert!(header.contains("game_main"), "{header}");
        for invariant in [
            "sizeof(struct VendorPacket) == 12",
            "HUE_ALIGNOF(struct VendorPacket) == 4",
            "offsetof(struct VendorPacket, values) == 4",
            "values[2]",
        ] {
            assert!(
                header.contains(invariant),
                "{invariant} missing in {header}"
            );
        }
        assert!(header.contains("hue_cpp_tick"), "{header}");
        assert!(header.contains("hue_sum_packet"), "{header}");
        assert!(header.contains("extern \"C\""), "{header}");

        let run = Command::new(&output).output().unwrap();
        assert_eq!(run.status.code(), Some(0), "{name}: {run:?}");
        let expected = match name {
            "hue-owned" => "handle=33\nplatform=1 callback=12 roundtrip=33 caught=-901 packet=34\n",
            "c-main" => "platform=1 callback=12 roundtrip=33 caught=-901 packet=34\n",
            "vendor-owned" => {
                "vendor startup\nplatform=2 callback=12 roundtrip=33 caught=-901 packet=34\n"
            }
            _ => unreachable!(),
        };
        let actual = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(actual, expected, "{name}");

        let names = symbols(&output);
        for symbol in [
            "game_main",
            "hue_cpp_tick",
            "vendor_cpp_bridge",
            "vendor_cpp_observe",
            "vendor_run",
        ] {
            assert!(
                names.contains(symbol),
                "{name}: missing {symbol}: {names:?}"
            );
        }
    }
}

#[test]
#[ignore = "requires gcc, g++, and clang on PATH for the external toolchain"]
fn external_target_audit_reports_conditional_foreign_boundary_and_deny_policy() {
    require_tools();
    let fixture = Fixture::new();
    let target = fixture.target("hue");
    let mut command = Command::new(env!("CARGO_BIN_EXE_hue"));
    command
        .current_dir(&fixture.root)
        .args(["verify", "hue.toml", "--target"])
        .arg(&target)
        .args(["--audit", "--json"]);
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(report["ok"].as_bool().unwrap_or(false), "{report}");
    assert!(
        report["audit"]["foreign_boundaries"].as_array().is_some(),
        "{report}"
    );
    let target_name = if cfg!(windows) {
        "mock-windows-hue"
    } else {
        "mock-linux-hue"
    };
    assert_eq!(
        report["audit"]["target"]["external"]["name"], target_name,
        "{report}"
    );

    let mut denied = Command::new(env!("CARGO_BIN_EXE_hue"));
    denied
        .current_dir(&fixture.root)
        .args(["verify", "hue.toml", "--target"])
        .arg(&target)
        .args(["--audit", "--deny-trust", "--json"]);
    let output = denied.output().unwrap();
    assert!(!output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["status"], "REJECTED", "{report}");
    assert_eq!(
        report["audit"]["policy"]["diagnostic"], "HUE-V015",
        "{report}"
    );
}

#[test]
#[ignore = "requires gcc, g++, and clang on PATH for negative external-target builds"]
fn external_target_rejects_bad_cpp_signature_and_invalid_entry() {
    require_tools();

    let signature = Fixture::new();
    let target = signature.target("hue");
    let cpp = signature.root.join("vendor_sdk.cpp");
    let source = fs::read_to_string(&cpp).unwrap();
    fs::write(
        &cpp,
        source.replace(
            "extern \"C\" int32_t vendor_cpp_observe(int32_t input) noexcept",
            "extern \"C\" int64_t vendor_cpp_observe(int32_t input) noexcept",
        ),
    )
    .unwrap();
    let output = signature.output_name("bad-signature");
    let (build, report) = signature.build(&target, &output, false);
    assert!(
        !build.status.success(),
        "bad C++ ABI unexpectedly linked: {report}"
    );
    let diagnostics = format!(
        "{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(
        diagnostics.contains("conflicting")
            || diagnostics.contains("ambiguating")
            || diagnostics.contains("HUE-B006"),
        "{diagnostics}"
    );

    let invalid = Fixture::new();
    let invalid_target = invalid.root.join("invalid-entry.toml");
    let invalid_text = fs::read_to_string(invalid.target("vendor")).unwrap();
    let invalid_text = invalid_text
        .lines()
        .filter(|line| !line.trim_start().starts_with("entry_symbol"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&invalid_target, invalid_text).unwrap();
    let output = invalid.output_name("invalid-entry");
    let (build, report) = invalid.build(&invalid_target, &output, false);
    assert!(!build.status.success());
    assert!(
        report["diagnostics"]
            .as_array()
            .is_some_and(|diagnostics| diagnostics.iter().any(|entry| {
                entry["code"] == "HUE-TARGET001"
                    || entry["message"]
                        .as_str()
                        .is_some_and(|message| message.contains("entry"))
            })),
        "{report}"
    );
}

#[test]
#[ignore = "requires gcc, g++, and clang on PATH"]
fn sdk_include_directory_and_preprocessing_drive_generated_types_and_constants() {
    require_tools();
    let fixture = Fixture::new();
    let include = fixture.root.join("local sdk");
    fs::create_dir(&include).unwrap();
    let header = include.join("vendor_sdk.h");
    let source = fs::read_to_string(fixture.root.join("vendor_sdk.h")).unwrap();
    fs::remove_file(fixture.root.join("vendor_sdk.h")).unwrap();
    fs::write(&header, source
        .replace("struct VendorHandle;", "union VendorHandle { int32_t value; uint32_t flags; };")
        .replace("struct VendorHandle", "union VendorHandle")
        .replace("#define VENDOR_PACKET_CODE (1u << 2)",
        "#include \"options.h\"\n#if ENABLE_SDK && HAS_FEATURE\n#define VENDOR_PACKET_CODE (1u << 2)\n#else\n#define VENDOR_PACKET_CODE 3u\n#endif\nunion VendorHandle unsupported(union VendorHandle);\nint variadic(int n, ...);")).unwrap();
    let c = fixture.root.join("vendor_sdk.c");
    fs::write(
        &c,
        fs::read_to_string(&c)
            .unwrap()
            .replace("struct VendorHandle { int32_t value; };", "")
            .replace("struct VendorHandle", "union VendorHandle"),
    )
    .unwrap();
    let config = fixture.target("hue");
    let settings = format!(
        "{}\nincludes = [\"local sdk\"]\nflags = [\"-DENABLE_SDK=1\"]\n",
        fs::read_to_string(&config).unwrap()
    );
    fs::write(&config, &settings).unwrap();
    let output = fixture.output_name("sdk-include");
    // The same source, target path and warm proof cache see both the nested
    // header and the current preprocessor options on each invocation.
    for (has_feature, enabled, expected) in [(1, 1, 0), (0, 1, 1), (1, 0, 1)] {
        fs::write(
            include.join("options.h"),
            format!("#define HAS_FEATURE {has_feature}\n"),
        )
        .unwrap();
        fs::write(
            &config,
            settings.replace("ENABLE_SDK=1", &format!("ENABLE_SDK={enabled}")),
        )
        .unwrap();
        let (build, report) = fixture.build(&config, &output, false);
        assert!(build.status.success(), "{}", report["diagnostics"]);
        let warnings = report["c_header_diagnostics"].to_string();
        assert!(
            warnings.contains("variadic") && warnings.contains("union"),
            "{warnings}"
        );
        let bridge = fs::read_to_string(generated_dir(&output).join("hue_bridge.h")).unwrap();
        assert!(bridge.contains("union VendorHandle"), "{bridge}");
        assert!(!bridge.contains("unsupported("));
        let run = Command::new(&output).output().unwrap();
        assert_eq!(run.status.code(), Some(expected), "{run:?}");
        let text = String::from_utf8_lossy(&run.stdout);
        assert!(
            text.contains(if expected == 0 {
                "packet=34"
            } else {
                "packet=0"
            }),
            "{text}"
        );
    }
}
