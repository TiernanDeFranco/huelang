use serde_json::Value;
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let p = env::temp_dir().join(format!(
            "hue-dce-{}-{}",
            std::process::id(),
            SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn run(
    p: &Scratch,
    file: &str,
    flag: bool,
    profile: bool,
    backend: &str,
    want: bool,
) -> (Value, PathBuf) {
    let app = p.0.join(format!("app-{flag}-{profile}-{backend}.exe"));
    let mut c = Command::new(env!("CARGO_BIN_EXE_hue"));
    c.current_dir(&p.0)
        .args([
            "build",
            file,
            "--clean",
            "--backend",
            backend,
            "--jobs",
            "2",
            "--json",
            "--timings",
            "--out",
        ])
        .arg(&app);
    if flag {
        c.arg("--retain-unused-verified");
    }
    if profile {
        c.arg("--release");
    }
    let out = c.output().unwrap();
    assert_eq!(
        out.status.success(),
        want,
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (serde_json::from_slice(&out.stdout).unwrap(), app)
}
#[test]
#[ignore = "actual host native C/Cranelift toolchain"]
fn benchmark_retains_only_eligible_unused_functions_without_changing_runtime() {
    let p = Scratch::new();
    fs::write(
        p.0.join("main.hue"),
        r#"
    fn unused_scalar()->i32{7}
    fn unused_slice(items:&[i32],index:usize)->i32{if index<items.len(){items[index]}else{0}}
    fn unused_record()->i32{unused_scalar()}
    fn open_template<T:Copy>(item:T)->T{item}
    trusted ffi fn never_linked()->i32 effects: [];
    fn unused_foreign()->i32{never_linked()}
    fn main()->i32{6}
 "#,
    )
    .unwrap();
    let backends = if cfg!(all(
        target_arch = "x86_64",
        any(windows, target_os = "linux")
    )) {
        vec!["c", "cranelift"]
    } else {
        vec!["c"]
    };
    for backend in backends {
        for profile in [false, true] {
            let (normal, app) = run(&p, "main.hue", false, profile, backend, true);
            assert_eq!(Command::new(app).status().unwrap().code(), Some(6));
            let (retained, app) = run(&p, "main.hue", true, profile, backend, true);
            assert_eq!(Command::new(app).status().unwrap().code(), Some(6));
            assert_eq!(normal["native"]["functions"], 1);
            assert_eq!(retained["native"]["functions"], 4);
            assert_eq!(retained["native"]["retain_unused_verified"], true);
        }
    }
    // An authored dormant erroneous body still fails semantic verification
    // even when the executable would never reference it.
    fs::write(
        p.0.join("bad.hue"),
        "fn invalid(items:&[i32],index:usize)->i32{items[index]} fn main()->i32{6}",
    )
    .unwrap();
    for flag in [false, true] {
        let (bad, app) = run(&p, "bad.hue", flag, false, "c", false);
        assert!(
            bad["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "HUE-M001" || d["code"] == "HUE-M009")
        );
        assert!(app.is_file(), "previous artifact must remain intact");
        assert_eq!(Command::new(app).status().unwrap().code(), Some(6));
    }
}
