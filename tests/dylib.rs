use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const VALID: &str = r#"
use std::ffi::CStr;
use std::dylib::{open, close};
@fn main() -> i32 {
    let mut status: i32 = 0;
    let h = open@(CStr::literal("./plugin.dll"), &mut status);
    if h.is_null() { return 1; }
    close(h);
    0
}
"#;

struct Workspace(PathBuf);
impl Workspace {
    fn new() -> Self {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = env::temp_dir().join(format!(
            "hue-dylib-{}-{time}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn write(&self, path: &str, text: &str) {
        fs::write(self.0.join(path), text).unwrap();
    }
    fn call(&self, cli: &Path, args: &[&str]) -> Output {
        Command::new(cli)
            .env(
                "HUE_STD_PATH",
                Path::new(env!("CARGO_MANIFEST_DIR")).join("std/src"),
            )
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }
    fn verify(&self, source: &str) -> Value {
        self.write("main.hue", source);
        let out = self.call(
            Path::new(env!("CARGO_BIN_EXE_hue")),
            &["verify", "main.hue", "--clean", "--json"],
        );
        serde_json::from_slice(&out.stdout).unwrap_or_else(|err| panic!("{err}: {out:?}"))
    }
    fn build(&self, cli: &Path, args: &[&str]) {
        let out = self.call(cli, args);
        assert!(out.status.success(), "{args:?}: {out:?}");
    }
    fn expect_exit(&self, name: &str, expected: i32) {
        let out = Command::new(self.0.join(name))
            .current_dir(&self.0)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(expected), "{name}: {out:?}");
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn loading_is_a_trust_boundary_even_without_a_call() {
    let dir = Workspace::new();
    let report = dir.verify(VALID);
    assert_eq!(report["status"], "CONDITIONAL", "{report}");
    let out = dir.call(
        Path::new(env!("CARGO_BIN_EXE_hue")),
        &[
            "build",
            "main.hue",
            "--out",
            "denied.exe",
            "--deny-trusted-c",
        ],
    );
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && errors.contains("HUE-B007") && errors.contains("std::dylib"),
        "{out:?}"
    );
    assert!(!dir.0.join("denied.exe").exists());
}

#[test]
fn null_release_and_escape_obligations_apply_to_dylib_aliases() {
    let dir = Workspace::new();
    for (body, code) in [
        ("close(h);", "HUE-F014"),
        ("if h.is_null() { return; }", "HUE-F015"),
        (
            "if h.is_null() { return; } let alias=h; close(h); close(alias);",
            "HUE-F014",
        ),
        (
            "if h.is_null() { return; } let alias=h; close(h); has@(alias,CStr::literal(\"test\"));",
            "HUE-F014",
        ),
        (
            "if h.is_null() { return; } let handles = [h]; close(h);",
            "HUE-F015",
        ),
    ] {
        let source = format!(
            r#"
            use std::dylib::{{open,has,close}};
            use std::ffi::CStr;
            @fn main() {{
                let mut status: i32 = 0;
                let h = open@(CStr::literal("./plugin.dll"), &mut status);
                {body}
            }}
        "#
        );
        let report = dir.verify(&source);
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["code"] == code),
            "{body}: {}",
            report["diagnostics"]
        );
    }
}

#[test]
fn loader_is_hosted_only_but_unused_code_is_not_a_requirement() {
    let dir = Workspace::new();
    let report = dir.verify(&format!("#[target(freestanding)]\n{VALID}"));
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["code"] == "HUE-PKG004"
                && e["message"].as_str().unwrap().contains("std::dylib::open")),
        "{}",
        report["diagnostics"]
    );
    let report = dir.verify(&format!(
        "#[target(freestanding)]\n{}\nfn main()->i32 {{ 0 }}",
        VALID.replace("@fn main()", "@fn unused()")
    ));
    assert_eq!(report["ok"], true, "{}", report["diagnostics"]);
    dir.write("hue.toml", "name = \"app\"\n[build]\ntarget = \"ape\"\n");
    dir.write("main.hue", VALID);
    let out = dir.call(Path::new(env!("CARGO_BIN_EXE_hue")), &["check"]);
    let errors = String::from_utf8_lossy(&out.stderr);
    // Apple Silicon cannot select the APE build host at all. On hosts
    // supporting APE, still require the specific reachable-provider denial.
    assert!(!out.status.success(), "{out:?}");
    if cfg!(target_os = "macos") {
        assert!(errors.contains("APE requires a Windows or Linux build host"), "{out:?}");
    } else {
        assert!(errors.contains("HUE-PKG004") && errors.contains("std::dylib::open"), "{out:?}");
    }
}

#[test]
#[ignore = "requires packaged Windows Hue or a supported Linux host with native tools"]
fn real_plugin_is_resolved_only_at_runtime_and_borrows_are_scoped() {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => PathBuf::from(path),
        None if cfg!(target_os = "linux") => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI to the packaged Windows hue.exe"),
    }
    .canonicalize()
    .unwrap();
    let dir = Workspace::new();
    dir.write("adapter.c", include_str!("../examples/dylib/adapter.c"));
    dir.write("main.hue", include_str!("../examples/dylib/main.hue"));
    let plugin = if cfg!(windows) {
        "plugin.dll"
    } else {
        "plugin.so"
    };
    let mut hosts = Vec::new();
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let name = format!("host-{backend}-{release}.exe");
            let mut args = vec!["build", "main.hue", "--backend", backend, "--out", &name];
            if release {
                args.push("--release");
            }
            dir.build(&cli, &args);
            // Build succeeds before the plugin even exists; loading fails at runtime.
            dir.expect_exit(&name, 10);
            hosts.push(name);
        }
    }
    dir.write("plugin.hue", include_str!("../examples/dylib/plugin.hue"));
    dir.build(
        &cli,
        &[
            "lib",
            "build",
            "plugin.hue",
            "--kind",
            "dynamic",
            "--out",
            plugin,
        ],
    );
    for name in &hosts {
        dir.expect_exit(name, 0);
    }

    let checks = r#"
use std::ffi::CStr;
use std::dylib::{open,has,close,invalid_path,open_failed};
@fn main() -> i32 {
    let mut status: i32 = 0;
    let bare = open@(CStr::literal("PLUGIN"),&mut status);
    if !bare.is_null() { close(bare); return 1; }
    if status != invalid_path() { return 2; }
    let missing = open@(CStr::literal("./not-here.bin"),&mut status);
    if !missing.is_null() { close(missing); return 3; }
    if status != open_failed() { return 4; }
    let first = open@(CStr::literal("./PLUGIN"),&mut status);
    if first.is_null() { return 5; }
    let second = open@(CStr::literal("./PLUGIN"),&mut status);
    close(first);
    if second.is_null() { return 6; }
    let good = has@(second,CStr::literal("transform"));
    let empty = has@(second,CStr::literal(""));
    close(second);
    if good == 1 && empty == 0 { 0 } else { 7 }
}
"#;
    dir.write("checks.hue", &checks.replace("PLUGIN", plugin));
    for backend in ["c", "cranelift"] {
        dir.build(
            &cli,
            &[
                "build",
                "checks.hue",
                "--backend",
                backend,
                "--out",
                "checks.exe",
            ],
        );
        dir.expect_exit("checks.exe", 0);
    }
    // The same program with a loadable file lacking the required export.
    dir.write("other.hue", "ffi export fn other(n:i32) -> i32 { n }");
    let alternate = if cfg!(windows) {
        "other.dll"
    } else {
        "other.so"
    };
    dir.build(
        &cli,
        &[
            "lib",
            "build",
            "other.hue",
            "--kind",
            "dynamic",
            "--out",
            alternate,
        ],
    );
    fs::copy(dir.0.join(alternate), dir.0.join(plugin)).unwrap();
    for name in &hosts {
        dir.expect_exit(name, 11);
    }
}
