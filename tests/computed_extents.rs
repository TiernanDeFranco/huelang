use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/computed_extents/main.hue")
}
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let p = env::temp_dir().join(format!(
            "hue-computed-extent-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        fs::copy(example(), p.join("main.hue")).unwrap();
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
    fn source(&self, text: &str) {
        fs::write(self.0.join("main.hue"), text).unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn computed_extents_and_ordinary_branches_are_independently_proven() {
    let f = Fixture::new();
    let r = f.request(
        "verify",
        &["--audit", "--deny-trust", "--deny-unchecked"],
        true,
    );
    assert_eq!(r["status"], "VERIFIED");
    assert_eq!(r["audit"]["summary"]["fully_proven_functions"], 3);
    let raw = f.request("ir", &[], true);
    let optimized = f.request("ir", &["--optimized"], true);
    for fragment in raw["ir"]
        .as_str()
        .unwrap()
        .split("\n    Function {\n        id:")
        .filter(|s| s.contains("::duplicate\""))
    {
        assert!(
            fragment.contains("Le,"),
            "ordinary N branch missing in raw IR"
        );
    }
    let ir = optimized["ir"].as_str().unwrap();
    for fragment in ir
        .split("\n    Function {\n        id:")
        .filter(|s| s.contains("::duplicate\""))
    {
        assert!(
            !fragment.contains("Le,"),
            "constant branch remained in optimized IR"
        );
    }
    assert!(
        ir.contains("[u8; 4]>::[u8; 2]::duplicate")
            && ir.contains("[i32; 10]>::[i32; 5]::duplicate")
    );
}
#[test]
fn computed_extent_failures_are_compile_time_errors() {
    let f = Fixture::new();
    let s = fs::read_to_string(example()).unwrap();
    for extent in [
        "N / (N - N)",
        "N - 3",
        "N * 340282366920938463463374607431768211455",
        "N * 3000",
        "M * 2",
    ] {
        f.source(&s.replace("N * 2", extent));
        let r = f.request("verify", &[], false);
        assert!(r["diagnostics"].to_string().contains("extent"), "{r}");
    }
    f.source("fn main() {let a: [u8; 1 / 0] = [0];}");
    assert!(
        f.request("verify", &[], false)["diagnostics"]
            .to_string()
            .contains("division by zero")
    );
}
#[test]
#[ignore = "requires portable native Hue CLI"]
fn computed_extents_native_both_backends_and_profiles() {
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
