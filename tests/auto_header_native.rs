#![cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = env::temp_dir().join(format!(
            "hue-auto-header-native-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.0.join(name), text).unwrap();
    }

    fn build(&self, hue: &Path, backend: &str, output: &Path, clean: bool) -> std::process::Output {
        let mut command = Command::new(hue);
        command
            .current_dir(&self.0)
            .args(["build", "hue.toml", "--backend", backend, "--emit-header"])
            .args(clean.then_some("--clean"))
            .args(["--out"])
            .arg(output);
        command.output().unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn hue() -> PathBuf {
    let compiler = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            #[cfg(windows)]
            panic!("set HUE_TEST_PORTABLE_CLI to packaged Hue");
            #[cfg(not(windows))]
            PathBuf::from(env!("CARGO_BIN_EXE_hue"))
        });
    fs::canonicalize(compiler).unwrap()
}

#[test]
#[ignore = "requires packaged Windows Hue and its native tools, or a host C toolchain"]
fn generated_bridge_header_drives_c_and_cranelift_native_roundtrip() {
    let project = Fixture::new();
    project.write(
        "hue.toml",
        r#"name = "auto_header_native"
entry = "main.hue"

[build]

[build.c_contracts]
sdk_value = "effects: []"
"#,
    );
    project.write(
        "sdk.h",
        r#"#pragma once
#include <stdint.h>
#define SDK_BIAS 2
int32_t sdk_value(int32_t value);
"#,
    );
    project.write(
        "sdk.c",
        r#"#include "sdk.h"
/* This declaration intentionally stays in the vendor source. A changed
   generated Hue export must reject this stale native adapter. */
extern int32_t hue_entry(int32_t value);
#include "hue_bridge.h"
int32_t sdk_value(int32_t value) { return hue_entry(value) + SDK_BIAS; }
"#,
    );
    project.write(
        "main.hue",
        r#"use C "sdk.h";
use C "sdk.c";

ffi export fn hue_entry(value: i32) -> i32 { if value == 40 { 41 } else { 0 } }
fn main() -> i32 { sdk_value(40) }
"#,
    );

    let compiler = hue();
    let mut initial_bridge = None;
    for backend in ["c", "cranelift"] {
        let output = project.0.join(format!("{backend}.exe"));
        let build = project.build(&compiler, backend, &output, true);
        assert!(
            build.status.success(),
            "{backend}: {}\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        assert_eq!(Command::new(&output).status().unwrap().code(), Some(43));

        let generated = output.with_extension("exe.hue");
        let bridge = generated.join("hue_bridge.h");
        assert!(bridge.is_file(), "missing {}", bridge.display());
        let header = fs::read_to_string(&bridge).unwrap();
        assert!(header.contains("sdk_value"), "{header}");
        assert!(header.contains("hue_entry"), "{header}");
        assert!(
            header.contains("extern \"C\"") || !cfg!(windows),
            "{header}"
        );
        if backend == "c" {
            initial_bridge = Some((output, bridge, header));
        }
    }

    // The SDK header is a transitive input to sdk.c. A warm build must
    // recompile it and publish a binary with the changed vendor behavior.
    project.write(
        "sdk.h",
        r#"#pragma once
#include <stdint.h>
#define SDK_BIAS 4
int32_t sdk_value(int32_t value);
"#,
    );
    for backend in ["c", "cranelift"] {
        let output = project.0.join(format!("{backend}.exe"));
        let build = project.build(&compiler, backend, &output, false);
        assert!(
            build.status.success(),
            "warm {backend}: {}\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        assert_eq!(Command::new(&output).status().unwrap().code(), Some(45));
    }

    // Edit only the Hue export. sdk.c still carries the old adapter
    // declaration, so the generated bridge must reject the stale ABI.
    project.write(
        "main.hue",
        r#"use C "sdk.h";
use C "sdk.c";

ffi export fn hue_entry(value: i64) -> i64 { if value == 40 { 41 } else { 0 } }
fn main() -> i32 { sdk_value(40) }
"#,
    );
    let (output, bridge, old_header) = initial_bridge.unwrap();
    let stale = project.build(&compiler, "c", &output, false);
    assert!(!stale.status.success(), "stale ABI unexpectedly linked");
    let diagnostics = format!(
        "{}\n{}",
        String::from_utf8_lossy(&stale.stdout),
        String::from_utf8_lossy(&stale.stderr)
    );
    assert!(
        diagnostics.contains("conflicting")
            || diagnostics.contains("incompatible")
            || diagnostics.contains("HUE-B006"),
        "{diagnostics}"
    );

    // Fix the adapter and rebuild at the same output path. The published
    // bridge must change with the Hue signature.
    project.write(
        "sdk.c",
        r#"#include "sdk.h"
extern int64_t hue_entry(int64_t value);
#include "hue_bridge.h"
int32_t sdk_value(int32_t value) { return (int32_t)(hue_entry(value) + SDK_BIAS); }
"#,
    );
    let fixed = project.build(&compiler, "c", &output, false);
    assert!(
        fixed.status.success(),
        "fixed adapter: {}\n{}",
        String::from_utf8_lossy(&fixed.stdout),
        String::from_utf8_lossy(&fixed.stderr)
    );
    assert_eq!(Command::new(&output).status().unwrap().code(), Some(45));
    let new_header = fs::read_to_string(&bridge).unwrap();
    assert_ne!(old_header, new_header);
    assert!(new_header.contains("int64_t hue_entry"), "{new_header}");
}
