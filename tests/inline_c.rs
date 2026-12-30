use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let timestamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = env::temp_dir().join(format!(
            "hue-inline-c-{}-{timestamp}-{id}",
            std::process::id()
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, file: &str, source: &str) {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }

    fn run(&self, cli: &Path, args: &[&str]) -> (Output, Value) {
        let out = Command::new(cli)
            .current_dir(&self.0)
            .env("HUE_CACHE_DIR", self.0.join("default-cache"))
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        let report = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| {
            panic!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (out, report)
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn trusted_result_facts_are_propagated_conditionally() {
    let project = Project::new();
    project.write(
        "main.hue",
        r"
        fn byte(x: u8) -> u32 ens: [result <= 255] {
            trusted C(x) -> u32 ens: [result <= 255] effects: [] { return (uint32_t)x; }
        }
        fn main() -> i32 {
            let x: u8 = 42;
            let result = byte(x);
            #[assert(result <= 255)];
            0
        }
    ",
    );
    let cli = Path::new(env!("CARGO_BIN_EXE_hue"));
    let (status, report) = project.run(cli, &["verify", "main.hue"]);
    assert!(status.status.success(), "{report:#}");
    assert_eq!(report["status"], "CONDITIONAL");
    let rows = report["verification"].as_array().unwrap();
    let row = |name: &str| rows.iter().find(|row| row["function"] == name).unwrap();
    let byte = row("pkg::main::byte");
    assert_eq!(byte["trusted_c"][0]["line"], 3);
    assert_eq!(
        byte["conditional_ensures"],
        serde_json::json!(["result <= 255"])
    );
    assert_eq!(byte["verified_ensures"], serde_json::json!([]));
    assert_eq!(
        row("pkg::main::main")["summary"]["assumes_foreign_contracts"],
        true
    );
}

#[test]
fn c_requires_capture_types_effects_and_provenance_are_checked() {
    let project = Project::new();
    let cli = Path::new(env!("CARGO_BIN_EXE_hue"));
    let precondition =
        "fn f(x: u32) -> u32 { trusted C(x) -> u32 req: [x > 0] effects: [] { return x; } }";
    let accepted = precondition.replace("-> u32 { trusted", "-> u32 req: [x > 0] { trusted");
    project.write("main.hue", &accepted);
    let (status, report) = project.run(cli, &["check", "main.hue"]);
    assert!(status.status.success(), "{report:#}");

    for (source, code, status) in [
        (precondition, "HUE-M009", Some("UNPROVEN")),
        (
            "fn f() { let x: u32 = 0; trusted C(x) req: [x > 0] effects: [] { (void)x; } }",
            "HUE-M009",
            Some("VIOLATION"),
        ),
        (
            "fn f(x: &i32) { trusted C(x) effects: [] { (void)x; } }",
            "HUE-F008",
            None,
        ),
        (
            "fn f(img: ^i32) { trusted C(img) effects: [Read(img)] { (void)*img; } }",
            "HUE-M021",
            Some("UNPROVEN"),
        ),
        (
            "fn f(x: &i32) { trusted C(x) effects: [Write(x)] { *x = 4; } }",
            "HUE-T041",
            None,
        ),
        (
            "fn f() { let x = Some(1); trusted C(x) effects: [] { (void)x; } }",
            "HUE-F002",
            None,
        ),
        (
            "fn f(x: i32, y: i32) { trusted C(x) req: [y > 0] effects: [] { (void)x; } }",
            "HUE-T002",
            None,
        ),
        (
            "fn f() -> i32 { #trusted C() -> i32 effects: [] { return 0; } }",
            "HUE-C001",
            None,
        ),
    ] {
        project.write("main.hue", source);
        let (out, report) = project.run(cli, &["verify", "main.hue"]);
        assert_eq!(out.status.code(), Some(1), "{source}: {report:#}");
        let diagnostics = report["diagnostics"].as_array().unwrap();
        assert!(
            diagnostics
                .iter()
                .any(|diag| diag["code"] == code && diag["status"].as_str() == status),
            "{source}: {report:#}"
        );
    }
}

#[test]
fn imported_c_and_file_scope_blocks_are_visible_to_build_policy() {
    let project = Project::new();
    let cli = Path::new(env!("CARGO_BIN_EXE_hue"));
    project.write(
        "main.hue",
        "use C \"support.c\"; trusted C { static int helper(void) { return 1; } } fn main() {} ",
    );
    project.write("support.c", "#define SUPPORT 1\n");
    let (status, report) = project.run(cli, &["check", "main.hue"]);
    assert!(status.status.success(), "{report:#}");
    assert_eq!(report["status"], "CONDITIONAL");
    assert_eq!(report["c_modules"][0]["module"], "pkg::main");
    assert_eq!(
        report["c_modules"][0]["sources"].as_array().unwrap().len(),
        1
    );
    let (status, report) = project.run(
        cli,
        &["build", "main.hue", "--out", "app.exe", "--deny-trusted-c"],
    );
    assert_eq!(status.status.code(), Some(1));
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diag| diag["code"] == "HUE-B007")
    );
}

#[test]
fn foreign_requirements_and_writes_apply_at_hue_call_sites() {
    let project = Project::new();
    let cli = Path::new(env!("CARGO_BIN_EXE_hue"));
    let demo =
        include_str!("../examples/inline_c/main.hue").replace("use C \"vendor/image.h\";", "");
    project.write(
        "vendor/image.h",
        include_str!("../examples/inline_c/vendor/image.h"),
    );
    project.write(
        "vendor/image.c",
        include_str!("../examples/inline_c/vendor/image.c"),
    );
    for (source, expected_code) in [
        (demo.replace("width: 17", "width: 0"), "HUE-M009"),
        (
            demo.replace(
                "let level = luminance(91);",
                "#[assert(color.r == 7)]; let level = luminance(91);",
            ),
            "HUE-M009",
        ),
        (
            demo.replace("\n        ens: [result <= 255]", ""),
            "HUE-M009",
        ),
        (
            String::from(
                "fn f() { let mut x: i32; let p = ^mut x; trusted C(p) effects: [Write(p)] { *p = 4; } }",
            ),
            "HUE-M002",
        ),
    ] {
        project.write("main.hue", &source);
        let (status, report) = project.run(cli, &["verify", "main.hue"]);
        assert_eq!(status.status.code(), Some(1), "{report:#}");
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|diag| diag["code"] == expected_code),
            "{report:#}"
        );
    }
}

fn native_cli() -> PathBuf {
    env::var_os("HUE_TEST_PORTABLE_CLI").map_or_else(
        || {
            assert!(
                !cfg!(windows),
                "set HUE_TEST_PORTABLE_CLI to the packaged hue.exe"
            );
            PathBuf::from(env!("CARGO_BIN_EXE_hue"))
        },
        PathBuf::from,
    )
}

#[test]
#[ignore = "requires the packaged Windows C toolchain or a Unix host C compiler"]
fn native_inline_c_captures_headers_layout_and_header_edits() {
    let project = Project::new();
    let cli = native_cli();
    let hue = include_str!("../examples/inline_c/main.hue");
    let header = include_str!("../examples/inline_c/vendor/image.h");
    project.write("main.hue", hue);
    project.write("vendor/image.h", header);
    project.write(
        "vendor/image.c",
        include_str!("../examples/inline_c/vendor/image.c"),
    );
    let output = project.0.join("app.exe");
    let run = || {
        Command::new(&output)
            .current_dir(&project.0)
            .status()
            .unwrap()
            .code()
    };
    let common = [
        "build",
        "main.hue",
        "--out",
        "app.exe",
        "--allow-trusted-c",
        "pkg::main",
    ];
    for release in [false, true] {
        let mut args = common.to_vec();
        if release {
            args.push("--release");
        }
        let (out, report) = project.run(&cli, &args);
        assert!(out.status.success(), "{report:#}");
        assert_eq!(report["native"]["c_units"], 2);
        assert_eq!(run(), Some(0));
    }

    if cfg!(windows) {
        let mut cache = common.to_vec();
        // The ordinary installed build now caches by default. Use a fresh
        // shared root for an actual cold-to-warm measurement.
        cache.extend(["--c-cache", "--shared-cache", "explicit-cache"]);
        let (out, report) = project.run(&cli, &cache);
        assert!(out.status.success(), "{report:#}");
        assert_eq!(report["native"]["c_cache_hits"], 0);
        let (out, report) = project.run(&cli, &cache);
        assert!(out.status.success(), "{report:#}");
        assert_eq!(report["native"]["c_cache_hits"], 2);
        project.write("vendor/image.h", &header.replace("5u", "6u"));
        let (out, report) = project.run(&cli, &cache);
        assert!(out.status.success(), "{report:#}");
        assert!(report["native"]["c_cache_hits"].as_u64().unwrap() < 2);
        assert_eq!(run(), Some(1));
    }

    project.write(
        "vendor/image.h",
        &header.replace("int32_t width", "uint32_t width"),
    );
    let prior = fs::read(&output).unwrap();
    let (out, mismatched) = project.run(&cli, &common);
    assert_eq!(out.status.code(), Some(1), "{mismatched:#}");
    assert!(
        mismatched["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("width")
    );
    assert_eq!(fs::read(&output).unwrap(), prior);

    project.write("main.hue", "fn main() -> i32 {\n    trusted C() -> i32 effects: [] {\n        return missing_identifier;\n    }\n}\n");
    let (out, failed) = project.run(&cli, &common);
    assert_eq!(out.status.code(), Some(1), "{failed:#}");
    let error = &failed["diagnostics"][0];
    assert_eq!(error["code"], "HUE-B006");
    assert_eq!(error["location"]["line"], 3, "{error:#}");
    assert_eq!(error["location"]["column"], 16, "{error:#}");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("missing_identifier")
    );
}
