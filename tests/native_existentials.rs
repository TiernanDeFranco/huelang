use hue::{Session, Settings, native};
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

fn example() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/borrowed_shapes")
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn native_descriptors_dispatch_and_known_targets_call_directly() {
    let check = Session::default().check(&example(), Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);

    let c = native::emit_with_limit(&check, 1).unwrap();
    let unit = &c.units[0];
    assert!(c.header.contains("sizeof(hue_trait_ref) == 16"));
    assert_eq!(
        unit.matches("static const hue_trait_slot hue_trait_table_")
            .count(),
        2,
        "{unit}"
    );
    assert!(unit.contains(".witness[1]"));
    assert!(!unit.contains("malloc("), "{unit}");

    let object = native::emit_cranelift(&check, true, true).unwrap();
    let ir = object.code.ir.unwrap();
    let section = |name: &str| {
        ir.split_once(&format!("; {name} (hue_f"))
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap()
    };
    let dynamic = section("measure_at");
    assert!(dynamic.matches("call_indirect").count() >= 2, "{dynamic}");
    let static_call = section("known_circle");
    assert!(
        static_call.contains("call ") && !static_call.contains("call_indirect"),
        "{static_call}"
    );
    assert!(!ir.contains("malloc"), "{ir}");
}

#[test]
#[ignore = "requires packaged Windows Hue or host C compiler"]
fn borrowed_trait_values_execute_on_both_native_backends() {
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
        let root = env::temp_dir().join(format!(
            "hue-native-existentials-{}-{clock}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
