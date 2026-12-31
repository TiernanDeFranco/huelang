use hue::{
    Session, Settings, native,
    resolve::{PackageGraph, PackageKind, SourcePackage, TargetKind},
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

const EXAMPLE: &str = "examples/firmware_portable_dependency";
const PKG: &str = "deps/packet/src/lib.hue";
const APP: &str = "src/main.hue";
const CORE_EXAMPLE: &str = "examples/core_freestanding";
const CALL: &str = r#"
use std::ffi::CStr;
use packet::lib::load_file;

@fn forward() -> i32 { load_file@(CStr::literal("packet.bin")) }
@fn main() -> i32 { forward@() }
"#;

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let time = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let fixture = Self(
            std::env::temp_dir().join(format!("hue-capability-{}-{time}", std::process::id())),
        );
        let original = Path::new(env!("CARGO_MANIFEST_DIR")).join(EXAMPLE);
        for path in ["hue.toml", APP, "deps/packet/hue.toml", PKG] {
            fixture.write(path, &fs::read_to_string(original.join(path)).unwrap());
        }
        fixture
    }

    fn write(&self, relative: &str, content: &str) {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn graph(&self, target: TargetKind, kind: PackageKind) -> PackageGraph {
        let packet = SourcePackage {
            entry: self.0.join(PKG),
            source_root: self.0.join("deps/packet/src"),
            kind: PackageKind::Lib,
            dependencies: Default::default(),
        };
        PackageGraph {
            name: "decode_firmware".into(),
            root: SourcePackage {
                entry: self.0.join(APP),
                source_root: self.0.join("src"),
                kind,
                dependencies: ["packet".into()].into(),
            },
            dependencies: [("packet".into(), packet)].into(),
            target: Some(target),
            firmware: (target == TargetKind::Freestanding && kind == PackageKind::Exe)
                .then_some(hue::target::FirmwareTarget::X86_64Qemu),
            ape: false,
            forbid_heap: false,
            asset_limits: Default::default(),
            native_interfaces: Default::default(),
            package_dirs: [self.0.join("deps/packet"), self.0.clone()].into(),
        }
    }

    fn check(&self, target: TargetKind, kind: PackageKind) -> hue::Check {
        Session::one_shot().check_package(&self.graph(target, kind), Settings::default())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn freestanding_checks_real_package_and_omits_hosted_code_and_c_sources() {
    let fixture = Fixture::new();
    let checked = fixture.check(TargetKind::Freestanding, PackageKind::Exe);
    assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
    assert!(
        checked
            .project
            .functions
            .iter()
            .any(|f| f.function.name == "load_file")
    );
    let src = native::emit_firmware_c(&checked, native::Optimizations::default()).unwrap();
    assert!(src.links.is_empty() && src.c_sources.is_empty() && src.foreign_units.is_empty());
    let emitted = src.units.join("\n");
    assert!(!emitted.contains("hue_fs_"));
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .current_dir(&fixture.0)
        .args(["check", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn reached_hosted_call_reports_the_trace_and_still_works_on_hosted_targets() {
    let fixture = Fixture::new();
    fixture.write(APP, CALL);
    let checked = fixture.check(TargetKind::Freestanding, PackageKind::Exe);
    let diagnostic = checked
        .diagnostics
        .iter()
        .find(|error| error.code == "HUE-R017")
        .unwrap_or_else(|| panic!("{:?}", checked.diagnostics));
    assert!(
        diagnostic.message.contains("provider 'FileSystem' has no implementation"),
        "{diagnostic:?}"
    );
    let trace = diagnostic
        .related
        .iter()
        .map(|item| item.message.as_str())
        .collect::<Vec<_>>();
    assert_eq!(trace.len(), 3, "{trace:?}");
    assert!(
        trace[0].contains("forward"),
        "{trace:?}"
    );
    assert!(
        trace[1].contains("load_file"),
        "{trace:?}"
    );
    assert!(
        trace[2].contains("unavailable provider(") && trace[2].contains("::read_all"),
        "{trace:?}"
    );
    assert!(native::emit_firmware_c(&checked, native::Optimizations::default()).is_err());
    let hosted = fixture.check(TargetKind::Hosted, PackageKind::Exe);
    assert!(hosted.diagnostics.is_empty(), "{:?}", hosted.diagnostics);
}

#[test]
fn hosted_backends_only_reference_reached_file_operations() {
    let fixture = Fixture::new();
    let dead = CALL.replace("forward@() }", "if false { forward@(); } 0 }");
    for (app, reads_file) in [(dead.as_str(), false), (CALL, true)] {
        fixture.write(APP, app);
        let checked = fixture.check(TargetKind::Hosted, PackageKind::Exe);
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);

        // The same std::fs translation unit implements both read and write.
        // Check the generated callers separately from the selected C source.
        let has_fs = |source: &native::NativeSource| {
            source
                .c_sources
                .iter()
                .any(|(path, _)| path.ends_with("fs/native.c"))
        };
        let c = native::emit(&checked).unwrap();
        assert_eq!(has_fs(&c), reads_file);
        let calls = c.units.join("\n");
        assert_eq!(calls.contains("hue_fs_read_all_into"), reads_file);
        assert!(!calls.contains("hue_fs_write_all_bytes"));

        #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
        {
            use object::{Object, ObjectSymbol};

            let direct = native::emit_cranelift(&checked, false, false).unwrap();
            assert_eq!(has_fs(&direct.foreign), reads_file);
            let file = object::File::parse(direct.code.bytes.as_slice()).unwrap();
            let imports = |name: &str| {
                file.symbols()
                    .any(|s| s.is_undefined() && s.name() == Ok(name))
            };
            assert_eq!(imports("hue_fs_read_all_into"), reads_file);
            assert!(!imports("hue_fs_write_all_bytes"));
        }
    }
}

#[test]
fn unknown_branch_is_conservative_but_literal_dead_branch_is_not_reached() {
    let fixture = Fixture::new();
    fixture.write(
        APP,
        &CALL.replace("forward@() }", "if false { forward@(); } 0 }"),
    );
    let checked = fixture.check(TargetKind::Freestanding, PackageKind::Exe);
    assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
    assert!(native::emit_firmware_c(&checked, native::Optimizations::default()).is_ok());

    fixture.write(
        APP,
        &CALL.replace(
            "@fn main() -> i32 { forward@() }",
            "@fn choose(enable: bool) -> i32 { if enable { forward@() } else { 0 } }
         @fn main() -> i32 { choose@(false) }",
        ),
    );
    let checked = fixture.check(TargetKind::Freestanding, PackageKind::Exe);
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-R017" && error.message.contains("provider 'FileSystem' has no implementation"))
    );
}

#[test]
fn native_exports_and_source_library_apis_are_not_discarded() {
    let fixture = Fixture::new();
    fixture.write(
        APP,
        "use std::fs::ok; fn main() -> i32 { 0 } ffi export fn status() -> i32 { ok() }",
    );
    let checked = fixture.check(TargetKind::Freestanding, PackageKind::Exe);
    let diagnostic = checked
        .diagnostics
        .iter()
        .find(|error| error.code == "HUE-PKG004")
        .unwrap_or_else(|| panic!("{:?}", checked.diagnostics));
    assert!(
        diagnostic
            .related
            .iter()
            .any(|item| item.message.contains("status"))
    );

    fixture.write(APP, "use std::fs::ok; pub fn status() -> i32 { ok() }");
    let checked = fixture.check(TargetKind::Freestanding, PackageKind::Lib);
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-PKG004")
    );
}

#[test]
fn rejects_indirect_edges_without_a_capability_proof() {
    let fixture = Fixture::new();
    fixture.write(
        APP,
        "use std::fs::ok; fn value() -> i32 { 0 } fn main() -> i32 { let callback = value; callback() }",
    );
    let checked = fixture.check(TargetKind::Freestanding, PackageKind::Exe);
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-PKG004" && error.message.contains("indirect dispatch")),
        "{:?}",
        checked.diagnostics
    );
}

#[test]
fn a_reachable_foreign_call_cannot_certify_the_filesystem_absent() {
    let fixture = Fixture::new();
    fixture.write(
        APP,
        "trusted ffi fn host_implementation() -> i32 effects: [];
         fn main() -> i32 { host_implementation() }",
    );
    let checked = fixture.check(TargetKind::Freestanding, PackageKind::Exe);
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-PKG004"
                && error.message.contains("outside Hue's call graph")),
        "{:?}",
        checked.diagnostics
    );
}

#[test]
fn portable_only_std_usage_does_not_reject_indirect_calls() {
    let fixture = Fixture::new();
    fixture.write(PKG, "pub fn value() -> i32 { 0 }");
    fixture.write(
        APP,
        "use std::ffi::CStr; use packet::lib::value;
         fn main() -> i32 { let callback = value; callback() }",
    );
    let checked = fixture.check(TargetKind::Freestanding, PackageKind::Exe);
    assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
}

#[test]
fn core_freestanding_example_checks_without_hosted_services() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(CORE_EXAMPLE);
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .current_dir(&root)
        .args(["check", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["ok"], true);
    assert_eq!(report["configuration"]["target"], "freestanding");
    assert_eq!(report["diagnostics"].as_array().unwrap().len(), 0);
}
