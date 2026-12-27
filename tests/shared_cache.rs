use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "hue-shared-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        for name in ["a", "b"] {
            fs::create_dir(path.join(name)).unwrap();
        }
        Self(path)
    }
    fn write(&self, project: &str, name: &str, source: &str) {
        fs::write(self.0.join(project).join(name), source).unwrap();
    }
    fn run(&self, cli: &Path, project: &str, args: &[&str], shared: bool) -> Value {
        let mut cmd = Command::new(cli);
        cmd.current_dir(self.0.join(project))
            .env_remove("HUE_CACHE_DIR")
            .args(args)
            .arg("--json");
        if shared {
            cmd.arg("--shared-cache").arg(self.0.join("cache"));
        }
        let out = cmd.output().unwrap();
        assert!(
            matches!(out.status.code(), Some(0 | 1)),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "{e}: stdout={} stderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        })
    }
    fn verify(&self, project: &str, args: &[&str], shared: bool) -> Value {
        let mut flags = vec!["verify", "main.hue", "--cache-explain", "--audit"];
        flags.extend_from_slice(args);
        self.run(
            Path::new(env!("CARGO_BIN_EXE_hue")),
            project,
            &flags,
            shared,
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn decision<'a>(report: &'a Value, name: &str) -> &'a Value {
    &report["verification_cache"]["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["function"] == name)
        .unwrap()["decision"]
}
fn equivalent(actual: &Value, clean: &Value) {
    for key in ["ok", "status", "diagnostics", "verification", "audit"] {
        assert_eq!(actual[key], clean[key], "{key}");
    }
}

#[test]
fn shared_proofs_reuse_relocated_sources_and_keep_edited_variants() {
    let f = Fixture::new();
    let src = "fn independent() -> i32 { 7 }\nfn main() -> i32 { independent() }";
    for p in ["a", "b"] {
        f.write(p, "main.hue", src);
    }
    let cold = f.verify("a", &[], true);
    assert_eq!(cold["ok"], true, "{cold:#}");
    assert_ne!(decision(&cold, "pkg::main::independent"), "persistent_hit");
    let relocated = f.verify("b", &[], true);
    assert_eq!(
        decision(&relocated, "pkg::main::independent"),
        "persistent_hit",
        "{relocated:#}"
    );
    equivalent(&relocated, &f.verify("b", &["--clean"], false));
    f.write("b", "main.hue", &src.replace("7", "8"));
    let edit = f.verify("b", &[], true);
    assert_ne!(decision(&edit, "pkg::main::independent"), "persistent_hit");
    equivalent(&edit, &f.verify("b", &["--clean"], false));
    // Both worktrees keep their independent version without ping-pong invalidation.
    for p in ["a", "b"] {
        let warm = f.verify(p, &[], true);
        assert_eq!(decision(&warm, "pkg::main::independent"), "persistent_hit");
    }
    let snapshot = f.0.join("cache/proofs-v1.json");
    let prior = fs::read(&snapshot).unwrap();
    f.verify("b", &["--clean"], true);
    assert_eq!(fs::read(&snapshot).unwrap(), prior);
    fs::write(&snapshot, b"corrupt cache").unwrap();
    let corrupt = f.verify("a", &[], true);
    assert_ne!(
        decision(&corrupt, "pkg::main::independent"),
        "persistent_hit"
    );
    equivalent(&corrupt, &f.verify("a", &["--clean"], false));
}

#[test]
fn shared_proof_checks_changed_contracts_and_trust_policy() {
    let f = Fixture::new();
    let source = "use helper::Meter;\nfn main() { let meter = Meter {used: 2, total: 2}; }\nfn unrelated() -> i32 { 9 }";
    let helper = "contract Fits(a: usize, b: usize) { a <= b }\n#invariant[Fits(used, total)]\npub struct Meter { pub used: usize, pub total: usize }";
    for p in ["a", "b"] {
        f.write(p, "main.hue", source);
        f.write(p, "helper.hue", helper);
    }
    assert_eq!(f.verify("a", &[], true)["ok"], true);
    let warm = f.verify("b", &[], true);
    assert_eq!(decision(&warm, "pkg::main::main"), "persistent_hit");
    f.write("b", "helper.hue", &helper.replace("a <= b", "a <  b"));
    let invalid = f.verify("b", &[], true);
    assert_eq!(invalid["ok"], false);
    assert_ne!(decision(&invalid, "pkg::main::main"), "persistent_hit");
    assert_eq!(decision(&invalid, "pkg::main::unrelated"), "persistent_hit");
    equivalent(&invalid, &f.verify("b", &["--clean"], false));
    f.write(
        "b",
        "main.hue",
        "fn main(i: usize) { #trust[i < 4, reason = \"external input\"]; }",
    );
    let denied = f.verify("b", &["--deny-trust"], true);
    assert_eq!(denied["ok"], false);
    equivalent(&denied, &f.verify("b", &["--deny-trust", "--clean"], false));
}

#[test]
#[ignore = "requires bundled Windows C compiler"]
fn shared_generated_c_objects_cross_project_and_invalidate() {
    if !cfg!(windows) {
        return;
    }
    let f = Fixture::new();
    let cli = PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let src = "fn main() -> i32 { 0 }";
    for p in ["a", "b"] {
        f.write(p, "main.hue", src);
    }
    let flags = ["build", "main.hue", "--backend", "c", "--out", "app.exe"];
    let cold = f.run(&cli, "a", &flags, true);
    assert_eq!(cold["ok"], true, "{cold:#}");
    let warm = f.run(&cli, "b", &flags, true);
    assert_eq!(warm["ok"], true, "{warm:#}");
    assert!(
        warm["native"]["c_cache_hits"].as_u64().unwrap() > 0,
        "{warm:#}"
    );
    let run = |p: &str| {
        Command::new(f.0.join(p).join("app.exe"))
            .status()
            .unwrap()
            .code()
    };
    assert_eq!(run("a"), Some(0));
    assert_eq!(run("b"), Some(0));
    f.write("b", "main.hue", &src.replace("0", "7"));
    let changed = f.run(&cli, "b", &flags, true);
    assert_eq!(changed["ok"], true, "{changed:#}");
    assert_eq!(run("b"), Some(7));
    let mut release = flags.to_vec();
    release.push("--release");
    let changed_profile = f.run(&cli, "a", &release, true);
    assert_eq!(changed_profile["native"]["c_cache_hits"], 0);
    assert_eq!(run("a"), Some(0));
    release.push("--clean");
    let clean = f.run(&cli, "a", &release, true);
    assert_eq!(clean["native"]["c_cache_hits"], 0);
    assert_eq!(run("a"), Some(0));
}

#[test]
#[ignore = "requires the native Windows or Linux x64 toolchain"]
fn cranelift_cache_reuses_objects_but_freshly_checks_and_links() {
    if !cfg!(all(
        target_arch = "x86_64",
        any(windows, target_os = "linux")
    )) {
        return;
    }
    let f = Fixture::new();
    let cli = PathBuf::from(
        std::env::var_os("HUE_TEST_PORTABLE_CLI")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_hue").into()),
    );
    let src = "fn main() -> i32 { 0 }";
    for p in ["a", "b"] {
        f.write(p, "main.hue", src);
    }
    let flags = [
        "build",
        "main.hue",
        "--backend",
        "cranelift",
        "--out",
        "app.exe",
    ];
    let run = |p: &str| {
        Command::new(f.0.join(p).join("app.exe"))
            .status()
            .unwrap()
            .code()
    };
    let cold = f.run(&cli, "a", &flags, true);
    assert_eq!(cold["ok"], true, "{cold:#}");
    assert_eq!(cold["native"]["cranelift_cache_hit"], false);
    let warm = f.run(&cli, "b", &flags, true);
    assert_eq!(warm["ok"], true, "{warm:#}");
    assert_eq!(warm["native"]["cranelift_cache_hit"], true, "{warm:#}");
    assert_eq!(warm["native"]["machine_codegen_ms"], 0.0);
    assert_eq!(run("b"), Some(0));
    let mut clean = flags.to_vec();
    clean.push("--clean");
    assert_eq!(
        f.run(&cli, "b", &clean, true)["native"]["cranelift_cache_hit"],
        false
    );
    assert_eq!(run("b"), Some(0));
    f.write("b", "main.hue", &src.replace("0", "7"));
    assert_eq!(
        f.run(&cli, "b", &flags, true)["native"]["cranelift_cache_hit"],
        false
    );
    assert_eq!(run("b"), Some(7));
    assert_eq!(
        f.run(&cli, "a", &flags, true)["native"]["cranelift_cache_hit"],
        true
    );
    let mut release = flags.to_vec();
    release.push("--release");
    assert_eq!(
        f.run(&cli, "a", &release, true)["native"]["cranelift_cache_hit"],
        false
    );
    let mut instrument = flags.to_vec();
    instrument.push("--instrument-trust");
    assert_eq!(
        f.run(&cli, "a", &instrument, true)["native"]["cranelift_cache_hit"],
        false
    );
    for entry in fs::read_dir(f.0.join("cache/cranelift-objects-v1")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "obj") {
            fs::write(path, vec![0; 42]).unwrap();
        }
    }
    assert_eq!(
        f.run(&cli, "a", &flags, true)["native"]["cranelift_cache_hit"],
        false
    );
    assert_eq!(run("a"), Some(0));
    f.write("b", "main.hue", "fn main() -> i32 { #assert[false]; 0 }");
    let invalid = f.run(&cli, "b", &flags, true);
    assert_eq!(invalid["ok"], false, "{invalid:#}");
    assert_eq!(run("b"), Some(7)); // failed build leaves the prior executable intact
}

#[test]
fn shared_cache_environment_respects_clean_and_explicit_local_cache() {
    let f = Fixture::new();
    f.write("a", "main.hue", "fn main() -> i32 { 0 }");
    let do_verify = |flags: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(f.0.join("a"))
            .env("HUE_CACHE_DIR", f.0.join("cache"))
            .args(["verify", "main.hue", "--json", "--cache-explain"])
            .args(flags)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    do_verify(&["--clean"]);
    assert!(!f.0.join("cache").exists());
    do_verify(&[]);
    assert_eq!(
        decision(&do_verify(&[]), "pkg::main::main"),
        "persistent_hit"
    );
    let local = do_verify(&["--proof-cache", "local.proof"]);
    assert_ne!(decision(&local, "pkg::main::main"), "persistent_hit");
    assert!(f.0.join("a/local.proof").is_file());
}
