use hue::{Session, Settings, native};
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

fn example() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/trait_forwarding")
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn known_forwarding_and_whole_program_dispatch_use_the_captured_target() {
    let check = Session::default().check(&example(), Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let emitted = native::emit_with_limit(&check, 1).unwrap();
    let code = &emitted.units[0];
    let function_id = |name: &str| {
        check
            .functions
            .iter()
            .find(|function| function.signature.name == name)
            .unwrap()
            .id
    };
    let adapter = |name: &str| {
        check
            .functions
            .iter()
            .find(|function| {
                function
                    .signature
                    .name
                    .starts_with(&format!("pkg::{name}::impl"))
            })
            .unwrap()
            .id
    };
    let captured = adapter("adapter_a");
    let section = |id: usize| {
        let prefix = format!("int8_t hue_f{id}(");
        let head = code
            .lines()
            .find(|line| line.starts_with(&prefix) && line.ends_with(" {"))
            .unwrap();
        code.split_once(head)
            .unwrap()
            .1
            .split("\n}\n")
            .next()
            .unwrap()
    };
    for caller in ["known_direct", "known_named"] {
        let direct = section(function_id(caller));
        assert!(direct.contains(&format!("hue_f{captured}(")), "{direct}");
        assert!(!direct.contains("hue_trait_table_"), "{direct}");
    }
    let scoped = section(function_id("default_score"));
    assert!(scoped.contains(&format!("hue_f{}(", adapter("adapter_b"))));
    assert!(!scoped.contains("hue_trait_table_"));
    let effectful = section(function_id("known_direct"));
    let first = format!("hue_f{}(", function_id("first"));
    let second = format!("hue_f{}(", function_id("second"));
    let target = format!("hue_f{captured}(");
    assert_eq!(effectful.matches(&first).count(), 1);
    assert_eq!(effectful.matches(&second).count(), 1);
    assert!(effectful.find(&first).unwrap() < effectful.find(&second).unwrap());
    assert!(effectful.find(&second).unwrap() < effectful.find(&target).unwrap());

    let reordered = section(function_id("reordered"));
    assert!(reordered.contains(&format!("hue_f{}(", function_id("swap"))));
    let shared = section(function_id("read"));
    assert!(shared.contains(&format!("hue_f{captured}(")), "{shared}");
    assert!(!shared.contains(".witness[0]"), "{shared}");

    let object = native::emit_cranelift(&check, false, true).unwrap();
    let ir = object.code.ir.unwrap();
    let section = |name: &str| {
        ir.split_once(&format!("; {name} (hue_f"))
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap()
    };
    assert_eq!(section("known_direct").matches("call fn").count(), 3);
    assert_eq!(section("known_named").matches("call fn").count(), 1);
    assert!(!section("known_direct").contains("call_indirect"));
    assert!(!section("read").contains("call_indirect"));
    // Release now inlines the independently verified direct memory helpers.
    let optimized = native::emit_cranelift(&check, true, true).unwrap().code.ir.unwrap();
    for (name, loads) in [("known_direct", 6), ("known_named", 1), ("read", 1)] {
        let body=optimized.split_once(&format!("; {name} (hue_f")).unwrap().1.split("\n; ").next().unwrap();
        assert!(!body.contains("call fn") && !body.contains("call_indirect"), "{body}");
        assert!(body.matches("load.").count() >= loads, "{body}");
    }
}

#[test]
fn a_false_forwarder_proof_blocks_native_emission() {
    let fixture = Fixture::new();
    for name in ["main.hue", "model.hue", "adapter_a.hue", "adapter_b.hue"] {
        fs::copy(example().join(name), fixture.0.join(name)).unwrap();
    }
    let source = fs::read_to_string(example().join("consumer.hue")).unwrap();
    assert!(source.contains("#[assert(1 < 2)];"));
    fs::write(
        fixture.0.join("consumer.hue"),
        source.replace("#[assert(1 < 2)];", "#[assert(1 > 2)];"),
    )
    .unwrap();
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(
        check
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M009")
    );
    assert!(native::emit(&check).is_err());
    assert!(native::emit_cranelift(&check, true, true).is_err());
}

#[test]
#[ignore = "requires the packaged Windows CLI or host C compiler"]
fn forwarding_keeps_evaluation_order_on_both_backends() {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI"),
    };
    let fixture = Fixture::new();
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let output = fixture.0.join(format!("{backend}-{release}.exe"));
            let mut build = Command::new(&cli);
            build
                .current_dir(&fixture.0)
                .arg("build")
                .arg(example())
                .args(["--backend", backend, "--out"])
                .arg(&output);
            if release {
                build.arg("--release");
            }
            let result = build.output().unwrap();
            assert!(
                result.status.success(),
                "{backend}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            assert_eq!(
                Command::new(&output).status().unwrap().code(),
                Some(0),
                "{backend} release={release}"
            );
        }
    }
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root = env::temp_dir().join(format!("hue-forwarding-{}-{stamp}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
