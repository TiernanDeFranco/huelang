use hue::{Session, Settings, native};
use std::{fs, path::Path, process::Command};

#[test]
fn hosted_clock_is_conditional_and_freestanding_clock_is_rejected() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let example = root.join("examples/os_clock");
    let checked = Session::default().check(&example, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let c = native::emit(&checked).unwrap();
    assert!(
        c.c_sources
            .iter()
            .any(|(path, _)| path.ends_with("os/native.c"))
    );
    let core = root.join("examples/core_freestanding");
    use hue::resolve::{PackageGraph, PackageKind, SourcePackage, TargetKind};
    let graph = PackageGraph {
        name: "core_freestanding".into(),
        root: SourcePackage {
            entry: core.join("src/main.hue"),
            source_root: core.join("src"),
            kind: PackageKind::Exe,
            dependencies: Default::default(),
        },
        dependencies: Default::default(),
        target: Some(TargetKind::Freestanding),
        firmware: Some(hue::target::FirmwareTarget::X86_64Qemu),
        ape: false,
        forbid_heap: true,
        asset_limits: Default::default(),
        native_interfaces: Default::default(),
        package_dirs: [core].into(),
    };
    let pure = Session::one_shot().check_package(&graph, Settings::default());
    assert!(pure.diagnostics.is_empty(), "{:#?}", pure.diagnostics);
    let firmware = native::emit_firmware_c(&pure, native::Optimizations::default()).unwrap();
    assert!(
        !firmware
            .c_sources
            .iter()
            .any(|(path, _)| path.ends_with("os/native.c"))
    );

    let dir = std::env::temp_dir().join(format!("hue-os-clock-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(dir.clone());
    fs::copy(example.join("main.hue"), dir.join("main.hue")).unwrap();
    fs::write(
        dir.join("hue.toml"),
        "name = \"clock\"\n[build]\nenvironment = \"freestanding\"\nheap = \"allow\"\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["verify", "--clean", "--json"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["diagnostics"][0]["code"], "HUE-R004", "{report}");
    assert!(
        report["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("requires a hosted target"),
        "{report}"
    );
}

#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[test]
#[ignore = "requires packaged Windows Hue or a native C toolchain"]
fn hosted_clock_runs_on_both_backends() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cli = std::env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for backend in ["c", "cranelift"] {
        let dir =
            std::env::temp_dir().join(format!("hue-clock-native-{}-{backend}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let out = dir.join(if cfg!(windows) { "clock.exe" } else { "clock" });
        let output = Command::new(&cli)
            .arg("build")
            .arg(root.join("examples/os_clock"))
            .args(["--backend", backend, "--release", "--out"])
            .arg(&out)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{backend}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(Command::new(&out).status().unwrap().success(), "{backend}");
    }
}

#[test]
#[ignore = "requires a native C compiler; on Windows set HUE_TEST_PORTABLE_CLI"]
fn native_clock_conversion_boundaries() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let compiler = std::env::var_os("HUE_TEST_NATIVE_CC")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            if cfg!(windows) {
                let cli =
                    std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("set HUE_TEST_PORTABLE_CLI");
                std::path::PathBuf::from(cli)
                    .parent()
                    .unwrap()
                    .join("libexec/llvm-mingw/bin/clang.exe")
            } else {
                "cc".into()
            }
        });
    let dir = std::env::temp_dir().join(format!("hue-clock-conversion-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let out = dir.join(if cfg!(windows) { "clock.exe" } else { "clock" });
    let result = Command::new(compiler)
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror"])
        .arg(root.join("tests/fixtures/os_clock_conversion.c"))
        .arg("-o")
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(Command::new(&out).status().unwrap().success());
}
