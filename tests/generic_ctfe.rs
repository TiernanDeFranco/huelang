use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/generic_ctfe")
}
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let p = env::temp_dir().join(format!(
            "hue-generic-ctfe-{}-{}-{}",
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
fn generic_scalar_optional_and_value_specializations_fold() {
    let f = Fixture::new();
    let check = f.request(
        "verify",
        &["--audit", "--deny-trust", "--deny-unchecked"],
        true,
    );
    assert_eq!(check["status"], "VERIFIED");
    let ir = f.request("ir", &["--optimized"], true);
    let main = ir["ir"]
        .as_str()
        .unwrap()
        .split("\n    Function {\n        id:")
        .find(|s| s.contains("name: \"main\""))
        .unwrap();
    assert!(!main.contains("Call("), "{main}");
    assert!(!main.contains("Comptime("), "{main}");
}

#[test]
fn generic_staging_does_not_relax_contracts_or_effect_restrictions() {
    let f = Fixture::new();
    let main = fs::read_to_string(example().join("main.hue")).unwrap();
    f.source(
        "main.hue",
        &main.replace("#checked[9,true]", "#checked[9,false]"),
    );
    let r = f.request("verify", &[], false);
    assert!(r["diagnostics"].to_string().contains("precondition"), "{r}");
    f.source(
        "main.hue",
        "fn choose<T:Copy>(a:T,b:T)->T {a} fn test(runtime:i32)->i32 {#choose[runtime,1]}",
    );
    let r = f.request("verify", &[], false);
    assert!(
        r["diagnostics"].to_string().contains("runtime local"),
        "{r}"
    );
    f.source(
        "main.hue",
        "fn choose<T:Copy>(a:T,b:T)->T {a} fn main() {let a= #choose[[1,2],[3,4]]; #[assert(a[0]==1 && a[1]==2)];}",
    );
    f.request("verify", &[], true);
    f.source("main.hue", "fn main(){#{let mut a:[i32;1024];1};}");
    let r = f.request("verify", &[], false);
    assert!(
        r["diagnostics"]
            .to_string()
            .contains("HUE-C001"),
        "{r}"
    );
    f.source(
        "main.hue",
        "fn forever<T:Copy>(value:T)->T {forever(value)} fn main(){let x=#forever[7];}",
    );
    let r = f.request("verify", &[], false);
    assert!(
        r["diagnostics"].to_string().contains("call or frame limit"),
        "{r}"
    );
}

#[test]
fn warm_transitive_generic_stage_edit_checks_new_result() {
    use hue::{Session, Settings};
    let f = Fixture::new();
    let original = "fn leaf<T:Copy>(a:T,b:T)->T {a} fn via<T:Copy>(a:T,b:T)->T {leaf(a,b)} fn main(){let v=#via[1,2]; #[assert(v==1)];}";
    f.source("main.hue", original);
    let path = f.0.join("main.hue");
    let mut session = Session::default();
    let first = session.check(&path, Settings::default());
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    let warm = session.check(&path, Settings::default());
    assert!(warm.diagnostics.is_empty());
    assert_eq!(warm.cache.misses, 0);
    f.source("main.hue", &original.replace("{a}", "{b}"));
    let changed = session.check(&path, Settings::default());
    let clean = Session::default().check(&path, Settings::default());
    assert_eq!(changed.diagnostics, clean.diagnostics);
    assert!(!changed.diagnostics.is_empty());
}

#[test]
#[ignore = "requires portable native Hue CLI"]
fn generic_ctfe_native_both_backends() {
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
