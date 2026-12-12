use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

const INTERFACE: &str = r"
trusted ffi @fn handle_make(value: i32) -> ^mut ()
    effects: [Alloc, Acquire(handle_close)];
trusted ffi fn handle_get(handle: ^mut ()) -> i32
    effects: [BorrowHandle(handle, handle_close)];
trusted ffi fn handle_close(handle: ^mut ())
    effects: [Release(handle)];
";

const EXERCISE: &str = r"
@fn exercise(input: i32) -> i32 {
    let handle = handle_make@(input);
    let alias = handle;
    if alias.is_null() { return -1; }
    let result = handle_get(handle);
    handle_close(alias);
    result
}

@fn main() -> i32 {
    let success = exercise@(42);
    let failure = exercise@(-1);
    if success == 42 && failure == -1 { 0 } else { 1 }
}
";

const SOURCE: &str = r"
#include <stdint.h>
#include <stdlib.h>

void *handle_make(int32_t value) {
    if (value < 0) {
        return NULL;
    }
    int32_t *payload = malloc(sizeof(*payload));
    if (payload != NULL) {
        *payload = value;
    }
    return payload;
}

int32_t handle_get(void *handle) {
    return *(int32_t *)handle;
}

void handle_close(void *handle) {
    free(handle);
}
";

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let timestamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root = env::temp_dir().join(format!(
            "hue-c-handles-{}-{timestamp}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn write(&self, path: &str, source: &str) {
        fs::write(self.0.join(path), source).unwrap();
    }

    fn run(&self, executable: &Path, args: &[&str]) -> (Output, Value) {
        let output = Command::new(executable)
            .current_dir(&self.0)
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        let report = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "{error}\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output, report)
    }

    fn verify_rejected(&self, source: &str, code: &str) -> Value {
        self.write("main.hue", source);
        let cli = Path::new(env!("CARGO_BIN_EXE_hue"));
        let (status, report) = self.run(cli, &["verify", "main.hue", "--clean"]);
        assert_eq!(status.status.code(), Some(1), "{source}\n{report:#}");
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|diagnostic| diagnostic["code"] == code)
            .unwrap_or_else(|| panic!("expected {code}\n{source}\n{report:#}"))
            .clone()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn guarded_handle_can_be_used_through_an_alias_and_closed() {
    let fixture = Fixture::new();
    fixture.write("main.hue", &format!("{INTERFACE}{EXERCISE}"));
    let cli = Path::new(env!("CARGO_BIN_EXE_hue"));
    let (status, report) = fixture.run(cli, &["verify", "main.hue", "--clean"]);
    assert!(status.status.success(), "{report:#}");
    assert_eq!(report["status"], "CONDITIONAL");
    let exercise = report["verification"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["function"] == "pkg::main::exercise")
        .unwrap();
    assert_eq!(exercise["summary"]["assumes_foreign_contracts"], true);
}

#[test]
fn handle_checks_reject_nullable_stale_leaked_and_escaping_addresses() {
    let fixture = Fixture::new();
    for (body, code, explanation) in [
        (
            "let h = handle_make@(1); handle_get(h);",
            "HUE-F014",
            "return null",
        ),
        (
            "let h = handle_make@(1); if h.is_null() { handle_get(h); } else { handle_close(h); }",
            "HUE-F014",
            "null on this path",
        ),
        (
            "let h = handle_make@(1); if h.is_null() { return; } let alias = h; handle_close(h); handle_get(alias);",
            "HUE-F014",
            "released",
        ),
        (
            "let h = handle_make@(1); if h.is_null() { return; } let alias = h; handle_close(h); handle_close(alias);",
            "HUE-F014",
            "released",
        ),
        (
            "let h = handle_make@(1); if h.is_null() { return; } handle_close(h); let alias = h;",
            "HUE-F014",
            "released",
        ),
        (
            "let h = handle_make@(1); if h.is_null() { return; } handle_close(h); if h.is_null() { return; }",
            "HUE-F014",
            "released",
        ),
        (
            "let h = handle_make@(1); if h.is_null() { return; } handle_get(h);",
            "HUE-F015",
            "still live",
        ),
        (
            "let h = handle_make@(1);",
            "HUE-F015",
            "may have returned a live handle",
        ),
    ] {
        let diagnostic =
            fixture.verify_rejected(&format!("{INTERFACE}\n@fn main() {{ {body} }}"), code);
        assert!(
            diagnostic["known"][0]
                .as_str()
                .unwrap()
                .contains(explanation),
            "{diagnostic:#}"
        );
        assert!(!diagnostic["required"].as_array().unwrap().is_empty());
        assert!(!diagnostic["help"].as_array().unwrap().is_empty());
        assert!(
            diagnostic["related"]
                .as_array()
                .unwrap()
                .iter()
                .any(|related| {
                    related["location"]["source_line"]
                        .as_str()
                        .is_some_and(|line| line.contains("handle_make@(1)"))
                }),
            "{diagnostic:#}"
        );
    }

    fixture.verify_rejected(
        &format!("{INTERFACE}\n@fn leak() -> ^mut () {{ handle_make@(1) }}"),
        "HUE-F015",
    );
    for expression in ["&h", "[h]"] {
        fixture.verify_rejected(
            &format!("{INTERFACE}\n@fn escape() {{ let h = handle_make@(1); let _nested = {expression}; }}"),
            "HUE-F015",
        );
    }
    fixture.verify_rejected(
        &format!(
            "{INTERFACE}\n@fn leak(some_path: bool) {{
            let h = handle_make@(1);
            if h.is_null() {{ return; }}
            if some_path {{ handle_close(h); }}
        }}"
        ),
        "HUE-F015",
    );
}

#[test]
fn handle_annotations_require_a_matching_close_function() {
    let fixture = Fixture::new();
    fixture.verify_rejected(
        &INTERFACE.replace("Acquire(handle_close)", "Acquire(handle_get)"),
        "HUE-F013",
    );
    fixture.verify_rejected(
        &format!(
            "{INTERFACE}\ntrusted ffi fn close_other(h: ^mut ()) effects: [Release(h)];
        @fn main() {{
            let h = handle_make@(1);
            if h.is_null() {{ return; }}
            close_other(h);
        }}"
        ),
        "HUE-F014",
    );
}

#[test]
fn native_backends_cannot_emit_invalid_handle_use() {
    let fixture = Fixture::new();
    fixture.write("handles.c", SOURCE);
    fixture.write("result.exe", "previous executable");
    fixture.write(
        "main.hue",
        &format!(
            "use C \"handles.c\";\n{INTERFACE}\n@fn main() -> i32 {{ let handle = handle_make@(1); handle_get(handle) }}"
        ),
    );
    let cli = Path::new(env!("CARGO_BIN_EXE_hue"));
    for backend in ["c", "cranelift"] {
        let (status, report) = fixture.run(
            cli,
            &[
                "build",
                "main.hue",
                "--out",
                "result.exe",
                "--backend",
                backend,
            ],
        );
        assert_eq!(status.status.code(), Some(1), "{report:#}");
        assert_eq!(report["diagnostics"][0]["code"], "HUE-F014", "{report:#}");
        assert!(report["native"].is_null());
        assert_eq!(
            fs::read_to_string(fixture.0.join("result.exe")).unwrap(),
            "previous executable"
        );
    }
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang and a host C compiler"]
fn native_handles_support_success_and_null_paths_in_both_backends() {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI to the packaged Windows hue.exe"),
    };
    let fixture = Fixture::new();
    fixture.write("handles.c", SOURCE);
    fixture.write(
        "main.hue",
        &format!("use C \"handles.c\";\n{INTERFACE}{EXERCISE}"),
    );
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let mut args = vec![
                "build",
                "main.hue",
                "--out",
                "result.exe",
                "--backend",
                backend,
            ];
            if release {
                args.push("--release");
            }
            let (status, report) = fixture.run(&cli, &args);
            assert!(
                status.status.success(),
                "{backend} release={release}\n{report:#}"
            );
            assert_eq!(
                Command::new(fixture.0.join("result.exe"))
                    .current_dir(&fixture.0)
                    .status()
                    .unwrap()
                    .code(),
                Some(0),
                "{backend} release={release}"
            );
        }
    }
}
