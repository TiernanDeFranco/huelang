use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/value_generics")
}
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let p = env::temp_dir().join(format!(
            "hue-value-generic-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        for file in ["main.hue", "ops.hue"] {
            fs::copy(example().join(file), p.join(file)).unwrap();
        }
        Self(p)
    }
    fn request(&self, cmd: &str, opts: &[&str], ok: bool) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&self.0)
            .arg(cmd)
            .args(["main.hue", "--json"])
            .args(opts)
            .output()
            .unwrap();
        let r: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.success(), ok, "{r}");
        r
    }
    fn source(&self, file: &str, text: &str) {
        fs::write(self.0.join(file), text).unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn explicit_value_arguments_select_concrete_functions() {
    let f = Fixture::new();
    let r = f.request(
        "verify",
        &["--audit", "--deny-trust", "--deny-unchecked"],
        true,
    );
    assert_eq!(r["status"], "VERIFIED");
    let raw = f.request("ir", &[], true);
    let optimized = f.request("ir", &["--optimized"], true);
    assert!(raw["ir"].as_str().unwrap().contains("duplicate::<2>"));
    assert!(raw["ir"].as_str().unwrap().contains("duplicate::<5>"));
    let ir = optimized["ir"].as_str().unwrap();
    let instances = ir
        .split("\n    Function {\n        id:")
        .filter(|s| s.contains("name: \"duplicate::<"))
        .collect::<Vec<_>>();
    assert_eq!(instances.len(), 2);
    for instance in instances {
        assert!(!instance.contains("Le,"), "known branch not folded");
    }
}
#[test]
fn invalid_value_arguments_and_contracts_are_rejected() {
    let f = Fixture::new();
    let main = fs::read_to_string(example().join("main.hue")).unwrap();
    let ops = fs::read_to_string(example().join("ops.hue")).unwrap();
    for extent in ["N / (N-N)", "N - 3", "N * 3000", "M * 2"] {
        f.source("ops.hue", &ops.replace("N * 2", extent));
        assert!(
            f.request("verify", &[], false)["diagnostics"]
                .to_string()
                .contains("extent")
        );
    }
    f.source("ops.hue", &ops);
    for (old, new) in [
        ("duplicate::<2>(input)", "duplicate::<3>(input)"),
        ("at::<4>(&a, 3)", "at::<4>(&a, 4)"),
        ("extent::<5>()", "extent::<0>()"),
        ("extent::<5>()", "extent()"),
    ] {
        f.source("main.hue", &main.replace(old, new));
        f.request("verify", &[], false);
    }
    f.source("main.hue", &main);
    f.source("ops.hue", &ops.replace("pub fn duplicate", "fn duplicate"));
    f.request("verify", &[], false);
    f.source(
        "ops.hue",
        &ops.replace(
            "let first = input[0];",
            "let N:usize = 1; let first = input[0];",
        ),
    );
    f.request("verify", &[], false);
}
#[test]
fn inferred_extents_and_nested_returns_need_no_explicit_specialization() {
    let f = Fixture::new();
    let main = fs::read_to_string(example().join("main.hue")).unwrap();
    let inferred = main
        .replace("\r\n", "\n")
        .replace("duplicate::<2>(input)", "duplicate(input)")
        .replace("ops::duplicate::<5>(longer)", "ops::duplicate(longer)")
        .replace("at::<4>(&a, 3)", "at(&a, 3)")
        .replace(
            "    0
}",
            "    let c: [u8; 8] = duplicate(a); if c[7] != 9 {return 5;} 0
}",
        );
    f.source("main.hue", &inferred);
    f.request(
        "verify",
        &["--audit", "--deny-trust", "--deny-unchecked"],
        true,
    );
    let ir = f.request("ir", &["--optimized"], true);
    for n in [2, 4, 5] {
        assert!(
            ir["ir"]
                .as_str()
                .unwrap()
                .contains(&format!("duplicate::<{n}>"))
        );
    }
    f.source("main.hue", &inferred.replace("at(&a, 3)", "at(&a, 4)"));
    f.request("verify", &[], false);
}

#[test]
fn inferred_extent_warm_edit_rechecks_the_selected_signature_and_contract() {
    use hue::{Session, Settings};
    let f = Fixture::new();
    let source = r#"
        fn take<T:Copy; N>(a:&[T;N],idx:usize)->T req:[idx<N] { a[idx] }
        fn main()->i32 {
            let a:[i32;4]=[1,2,3,4];
            take(&a,3)
        }
    "#;
    f.source("main.hue", source);
    let path = f.0.join("main.hue");
    let mut session = Session::default();
    let first = session.check(&path, Settings::default());
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    let warm = session.check(&path, Settings::default());
    assert!(warm.diagnostics.is_empty(), "{:#?}", warm.diagnostics);
    assert_eq!(warm.cache.misses, 0);
    f.source(
        "main.hue",
        &source.replace("[i32;4]=[1,2,3,4]", "[i32;2]=[1,2]"),
    );
    let edited = session.check(&path, Settings::default());
    let clean = Session::default().check(&path, Settings::default());
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert!(
        edited.diagnostics.iter().any(|d| d.code == "HUE-M009"),
        "{:#?}",
        edited.diagnostics
    );
    f.source("main.hue", source);
    assert!(
        session
            .check(&path, Settings::default())
            .diagnostics
            .is_empty()
    );
}

#[test]
#[ignore = "requires portable native Hue CLI"]
fn native_value_generic_instances() {
    let f = Fixture::new();
    let main = fs::read_to_string(example().join("main.hue")).unwrap();
    f.source(
        "main.hue",
        &main
            .replace("duplicate::<2>(input)", "duplicate(input)")
            .replace("ops::duplicate::<5>(longer)", "ops::duplicate(longer)")
            .replace("at::<4>(&a, 3)", "at(&a, 3)"),
    );
    let cli = PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("portable CLI"));
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let path =
                f.0.join(format!("{backend}-{release}{}", env::consts::EXE_SUFFIX));
            let mut cmd = Command::new(&cli);
            cmd.current_dir(&f.0)
                .args(["build", "main.hue", "--backend", backend, "--out"])
                .arg(&path)
                .arg("--json");
            if release {
                cmd.arg("--release");
            }
            let output = cmd.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            assert_eq!(Command::new(path).status().unwrap().code(), Some(0));
        }
    }
}
