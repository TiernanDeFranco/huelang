#![cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]

use hue::{Session, Settings, VerificationStatus, native};
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

fn example() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/grouped_shapes")
}

#[test]
fn grouped_storage_allocates_once_and_preserves_concrete_dispatch() {
    let check = Session::default().check(&example(), Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(check.summaries.iter().all(|summary| {
        summary.status == VerificationStatus::Verified
            && !summary.assumes_allocation_success
            && !summary.assumes_foreign_contracts
    }));

    let c = native::emit_with_limit(&check, 1).unwrap();
    assert_eq!(c.units[0].matches("malloc(").count(), 1);
    assert!(c.header.contains("_Alignas(16)"), "{}", c.header);

    let native = native::emit_cranelift(&check, true, true).unwrap();
    let ir = native.code.ir.unwrap();
    let section = |name: &str| {
        ir.split_once(&format!("; {name} (hue_f"))
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap()
    };
    let ordered = section("checksum_ordered");
    assert_eq!(ordered.matches("call_indirect").count(), 3, "{ordered}");
    let grouped = section("checksum_grouped");
    assert!(grouped.contains("call "), "{grouped}");
    assert!(!grouped.contains("call_indirect"), "{grouped}");
}

#[test]
fn releasing_group_storage_invalidates_all_borrowed_descriptors() {
    let fixture = Fixture::new();
    let source = fixture.0.join("stale.hue");
    let passing = include_str!("../examples/grouped_shapes/main.hue");
    let failing = passing.replace(
        "    if checksum_ordered(&order)",
        "    ~storage;\n    if checksum_ordered(&order)",
    );
    assert_ne!(passing, failing);
    fs::write(&source, failing).unwrap();
    let check = Session::default().check(&source, Settings::default());
    let stale = check
        .diagnostics
        .iter()
        .find(|issue| issue.code == "HUE-M003")
        .unwrap_or_else(|| panic!("expected an invalidated receiver\n{:#?}", check.diagnostics));
    assert!(stale.contradiction);
    let messages: Vec<_> = stale
        .related
        .iter()
        .map(|note| note.message.as_str())
        .collect();
    assert!(messages.contains(&"Storage originated here"));
    assert!(messages.contains(&"Pointer created here"));
    assert!(messages.contains(&"Allocation destroyed here"));
    assert!(
        stale
            .help
            .iter()
            .any(|help| help.contains("before invalidation")),
        "{stale:#?}"
    );
}

#[test]
#[ignore = "requires packaged Windows Hue or host C compiler"]
fn grouped_shapes_execute_on_both_backends_and_profiles() {
    let compiler = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI to packaged hue.exe"),
    };
    let fixture = Fixture::new();
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let executable = fixture.0.join(format!("{backend}-{release}.exe"));
            let mut build = Command::new(&compiler);
            build.current_dir(&fixture.0).arg("build").arg(example());
            build.args(["--backend", backend, "--out"]).arg(&executable);
            if release {
                build.arg("--release");
            }
            let output = build.output().unwrap();
            assert!(
                output.status.success(),
                "{backend} release={release}: {}",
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

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let clock = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path =
            env::temp_dir().join(format!("hue-native-grouped-{}-{clock}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
