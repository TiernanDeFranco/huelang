use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/value_forwarding")
}
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let p = env::temp_dir().join(format!(
            "hue-value-forward-{}-{}-{}",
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
fn symbolic_arguments_generate_only_reached_checked_specializations() {
    let f = Fixture::new();
    let r = f.request(
        "verify",
        &["--audit", "--deny-trust", "--deny-unchecked"],
        true,
    );
    assert_eq!(r["status"], "VERIFIED");
    let ir = f.request("ir", &["--optimized"], true);
    for key in [
        "quadruple::<3>",
        "quadruple::<2>",
        "duplicate::<3>",
        "duplicate::<6>",
        "duplicate::<2>",
        "duplicate::<4>",
        "area::<3,2>",
        "area::<3,6>",
    ] {
        assert!(ir["ir"].as_str().unwrap().contains(key), "{key}");
    }
    assert!(!ir["ir"].as_str().unwrap().contains("duplicate::<1>"));
}

#[test]
fn symbolic_argument_errors_and_runaway_specialization_are_rejected() {
    let f = Fixture::new();
    let ops = fs::read_to_string(example().join("ops.hue")).unwrap();
    let main = fs::read_to_string(example().join("main.hue")).unwrap();
    for value in ["N*3", "N/(N-N)", "N*3000", "unknown"] {
        f.source(
            "ops.hue",
            &ops.replace("duplicate::<N*2>", &format!("duplicate::<{value}>")),
        );
        f.request("verify", &[], false);
    }
    f.source("ops.hue", &ops);
    f.source(
        "main.hue",
        &main
            .replace("quadruple::<1+2>(input)", "quadruple::<runtime>(input)")
            .replace("let input:", "let runtime=3; let input:"),
    );
    assert!(
        f.request("verify", &[], false)["diagnostics"]
            .to_string()
            .contains("extent")
    );
    f.source(
        "main.hue",
        "fn runaway<; N>() -> usize {runaway::<N+1>()} fn main(){let x=runaway::<1>();}",
    );
    let r = f.request("verify", &[], false);
    assert!(r["diagnostics"].to_string().contains("256 instance"), "{r}");
}

#[test]
fn warm_symbolic_forwarding_edit_rechecks_shape() {
    use hue::{Session, Settings};
    let f = Fixture::new();
    let path = f.0.join("main.hue");
    let mut session = Session::default();
    let first = session.check(&path, Settings::default());
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    let warm = session.check(&path, Settings::default());
    assert!(warm.diagnostics.is_empty());
    assert_eq!(warm.cache.misses, 0);
    let ops = fs::read_to_string(example().join("ops.hue")).unwrap();
    f.source(
        "ops.hue",
        &ops.replace("duplicate::<N*2>", "duplicate::<N*3>"),
    );
    let edited = session.check(&path, Settings::default());
    let clean = Session::default().check(&path, Settings::default());
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert!(!edited.diagnostics.is_empty());
}

#[test]
#[ignore = "requires portable native Hue CLI"]
fn native_value_forwarding_both_backends() {
    let f = Fixture::new();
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
