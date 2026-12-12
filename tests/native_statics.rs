use hue::{Session, Settings, native};
use std::{env, fmt::Write, fs, path::PathBuf, process::Command, time::SystemTime};

fn example() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/static_storage")
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn statics_lower_to_shared_native_symbols() {
    let check = Session::default().check(&example(), Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);

    let c = native::emit_with_limit(&check, 1).unwrap();
    let unit = &c.units[0];
    assert_eq!(unit.matches("static uint32_t hue_s").count(), 2, "{unit}");
    assert_eq!(
        unit.matches("static const int32_t hue_s").count(),
        0,
        "{unit}"
    );
    assert!(!unit.contains("malloc") && !unit.contains("lock"), "{unit}");

    let cranelift = native::emit_cranelift(&check, false, true).unwrap();
    let ir = cranelift.code.ir.unwrap();
    assert!(
        ir.contains("symbol_value.i64") && ir.contains("load.i32"),
        "{ir}"
    );
    assert!(ir.contains("store"), "{ir}");
    assert!(cranelift.foreign.units.is_empty() && cranelift.foreign.foreign_units.is_empty());
}

#[test]
fn c_units_share_one_definition_for_a_static() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let mut source = String::from("static mut count: u32 = 0;\n");
    for id in 0..2000 {
        writeln!(source, "fn step_{id}() {{ count = 1; }}").unwrap();
    }
    source.push_str("fn main() {\n");
    for id in 0..2000 {
        writeln!(source, "    step_{id}();").unwrap();
    }
    source.push_str("}\n");
    fs::write(&entry, source).unwrap();
    let check = Session::default().check(&entry, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let c = native::emit_with_limit(&check, 2).unwrap();
    assert_eq!(c.units.len(), 2);
    assert!(c.header.contains("extern uint32_t hue_s0;"));
    assert!(c.units[0].starts_with("uint32_t hue_s0 ="));
    assert!(!c.units[1].contains("uint32_t hue_s0 ="));
    assert!(c.units[0].contains("hue_s0 =") && c.units[1].contains("hue_s0 ="));
}

#[test]
#[ignore = "requires the packaged Windows CLI or host C compiler"]
fn statics_execute_on_both_native_backends() {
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
            build
                .current_dir(&fixture.0)
                .arg("build")
                .arg(example())
                .args(["--backend", backend, "--out"])
                .arg(&executable);
            if release {
                build.arg("--release");
            }
            let output = build.output().unwrap();
            assert!(
                output.status.success(),
                "{backend}: {}",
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
        let root =
            env::temp_dir().join(format!("hue-native-statics-{}-{clock}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
