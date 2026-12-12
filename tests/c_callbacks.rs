use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = env::temp_dir().join(format!(
            "hue-c-callbacks-{}-{timestamp}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, file: &str, source: &str) {
        fs::write(self.0.join(file), source).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn rejects_unreviewed_or_unverified_callback_targets() {
    let project = Fixture::new();
    let boundary = "trusted ffi fn run(cb: fn(i32) -> i32, n: i32) -> i32 effects: [Call(cb)];";
    for (source, error) in [
        (
            "trusted ffi fn run(cb: fn(i32) -> i32, n: i32) -> i32 effects: [];".into(),
            "HUE-F011",
        ),
        (
            format!(
                "{boundary}\nfn needs(n: i32) -> i32 req: [n > 0] {{ n }}\nfn main() -> i32 {{ run(needs, 1) }}"
            ),
            "HUE-F012",
        ),
        (
            format!(
                "{boundary}\nfn from_c(n: i32) -> i32 {{ trusted C(n) -> i32 effects: [] {{ return n; }} }}\nfn main() -> i32 {{ run(from_c, 1) }}"
            ),
            "HUE-F012",
        ),
        (
            format!(
                "{boundary}\nfn recursive(n: i32) -> i32 {{ recursive(n) }}\nfn main() -> i32 {{ run(recursive, 1) }}"
            ),
            "HUE-F012",
        ),
        (
            format!("{boundary}\nfn caller(cb: fn(i32) -> i32) -> i32 {{ run(cb, 1) }}"),
            "HUE-M090",
        ),
    ] {
        project.write("main.hue", &source);
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&project.0)
            .args(["verify", "main.hue", "--json", "--clean"])
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(!output.status.success(), "{report}");
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|diagnostic| {
                    diagnostic["code"] == error
                        && !diagnostic["help"].as_array().unwrap().is_empty()
                }),
            "{source}\n{report:#}"
        );
    }
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang and a host C compiler"]
fn scalar_and_void_callbacks_round_trip_between_hue_and_c() {
    #[cfg(windows)]
    let hue = env::var_os("HUE_TEST_PORTABLE_CLI")
        .expect("set HUE_TEST_PORTABLE_CLI to the packaged Windows hue.exe");
    #[cfg(not(windows))]
    let hue =
        env::var_os("HUE_TEST_PORTABLE_CLI").unwrap_or_else(|| env!("CARGO_BIN_EXE_hue").into());
    let hue = fs::canonicalize(hue).unwrap();
    let project = Fixture::new();
    project.write(
        "callbacks.h",
        r#"
        #include <stdint.h>
        typedef int8_t (*Select)(int8_t);
        typedef void (*Visit)(int16_t);
        int32_t apply_narrow(Select callback, int8_t value);
        int32_t apply_void(Visit callback, int16_t value);
        "#,
    );
    project.write(
        "callbacks.c",
        r#"
        #include "callbacks.h"
        int32_t apply_narrow(Select callback, int8_t value) {
            return callback(value);
        }
        int32_t apply_void(Visit callback, int16_t value) {
            callback(value);
            return 5;
        }
        "#,
    );
    project.write(
        "main.hue",
        r#"
        use C "callbacks.c";
        use C "callbacks.h";

        trusted ffi fn apply_narrow(callback: Select, value: i8) -> i32
            effects: [Call(callback)];
        trusted ffi fn apply_void(callback: Visit, value: i16) -> i32
            effects: [Call(callback)];

        fn choose(value: i8) -> i8 { if value < 0 { -117 } else { 117 } }
        fn visit(value: i16) {}

        fn main() -> i32 {
            let input: i8 = -95;
            let narrow = apply_narrow(choose, input);
            let done = apply_void(visit, 27);
            let callback = choose;
            let inline = trusted C(callback, input) -> i8 effects: [Call(callback)] {
                return callback(input);
            };
            if narrow == -117 && done == 5 && inline == -117 { 0 } else { 1 }
        }
        "#,
    );

    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let output = if release { "release.exe" } else { "dev.exe" };
            let mut build = Command::new(&hue);
            build.current_dir(&project.0).args([
                "build",
                "main.hue",
                "--out",
                output,
                "--backend",
                backend,
                "--clean",
            ]);
            if release {
                build.arg("--release");
            }
            let built = build.output().unwrap();
            assert!(
                built.status.success(),
                "{backend}, release={release}: {}\n{}",
                String::from_utf8_lossy(&built.stdout),
                String::from_utf8_lossy(&built.stderr),
            );
            assert_eq!(
                Command::new(project.0.join(output))
                    .status()
                    .unwrap()
                    .code(),
                Some(0),
                "{backend}, release={release}",
            );
        }
    }
}
