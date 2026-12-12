#![cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]

use cranelift_object::object::{File, Object};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let clock = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let root = env::temp_dir().join(format!(
            "hue-native-ffi-{}-{}-{sequence}",
            std::process::id(),
            clock.as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.0.join(name), text).unwrap();
    }

    fn build(&self, hue: &Path, backend: &str, flags: &[&str]) -> PathBuf {
        let output = self.0.join(format!("{backend}.exe"));
        let build = Command::new(hue)
            .current_dir(&self.0)
            .args(["build", "main.hue", "--backend", backend, "--clean"])
            .args(flags)
            .arg("--out")
            .arg(&output)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{backend}: {}\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        assert_eq!(Command::new(&output).status().unwrap().code(), Some(0));
        output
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
            assert!(!cfg!(windows), "set HUE_TEST_PORTABLE_CLI to packaged Hue");
            PathBuf::from(env!("CARGO_BIN_EXE_hue"))
        });
    fs::canonicalize(compiler).unwrap()
}

#[test]
#[ignore = "requires packaged Windows Hue or a host C compiler"]
fn exports_and_callbacks_use_native_small_integer_float_and_void_abi() {
    let project = Fixture::new();
    let hue = hue();
    project.write(
        "main.hue",
        r#"
        use C "bridge.c";
        trusted ffi fn check_abi(ready: fn(), echo: fn(f64) -> f64) -> i32
            effects: [Call(ready), Call(echo)];

        ffi fn ready() {}
        ffi fn local_echo(value: f64) -> f64 { value }
        ffi export fn small(value: i8) -> i8 symbol: "hue_native_i8" { value }
        ffi export fn real(value: f32) -> f32 symbol: "hue_native_f32" { value }

        fn main() -> i32 { check_abi(ready, local_echo) }
        "#,
    );
    project.write(
        "bridge.c",
        r#"
        #include <stdint.h>
        extern int8_t hue_native_i8(int8_t);
        extern float hue_native_f32(float);
        int32_t check_abi(void (*ready)(void), double (*echo)(double)) {
            ready();
            if (hue_native_i8(INT8_MIN) != INT8_MIN) return 1;
            if (hue_native_f32(9.25f) != 9.25f) return 2;
            if (echo(-5.75) != -5.75) return 3;
            return 0;
        }
        "#,
    );
    for backend in ["c", "cranelift"] {
        let output = project.build(&hue, backend, &["--release"]);
        let image = fs::read(output).unwrap();
        let file = File::parse(image.as_slice()).unwrap();
        let exports: Vec<_> = file.exports().unwrap().collect::<Result<_, _>>().unwrap();
        for symbol in [b"hue_native_i8".as_slice(), b"hue_native_f32"] {
            assert!(
                exports
                    .iter()
                    .any(|entry| entry.name().into_name() == Some(symbol)),
                "{backend}"
            );
        }
        assert!(
            !exports
                .iter()
                .any(|entry| entry.name().into_name() == Some(b"ready".as_slice()))
        );
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires packaged Windows Hue and bundled Clang"]
fn links_an_exact_dll_without_an_import_archive() {
    let project = Fixture::new();
    let hue = hue();
    project.write(
        "main.hue",
        r#"
        trusted ffi from "hue_native_fixture.dll" {
            abi: System;
            fn dll_answer() -> i32 symbol: "fixture_answer" effects: [];
        }
        fn main() -> i32 { if dll_answer() == 73 { 0 } else { 1 } }
        "#,
    );
    project.write(
        "dll.c",
        "#include <stdint.h>\n__declspec(dllexport) int32_t fixture_answer(void) { return 73; }\n",
    );
    let tools = hue.parent().unwrap().join("libexec/llvm-mingw/bin");
    let mut clang = Command::new(tools.join("clang.exe"));
    hue::installation::configure_native_tool(&mut clang, &tools);
    let output = clang
        .current_dir(&project.0)
        .args(["-shared", "dll.c", "-o", "hue_native_fixture.dll"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // The archive path must not be consulted when the requested DLL is present.
    project.write("libhue_native_fixture.a", "invalid archive");
    for backend in ["c", "cranelift"] {
        project.build(&hue, backend, &["--c-library-path", "."]);
    }
}

#[test]
#[ignore = "requires packaged Windows Hue or a host C compiler"]
fn raw_buffers_and_c_records_cross_verified_native_boundaries() {
    let project = Fixture::new();
    project.write(
        "main.hue",
        r#"
        use C "bridge.c";
        use C "bridge.h";

        trusted ffi fn run_bridge(probe: Probe) -> i32 effects: [Call(probe)];

        ffi fn probe(p: ^i32) -> i32 {
            if p.is_null() { 0 } else { 1 }
        }

        trusted ffi export fn read_word(p: ^i32) -> i32
            req: [Readable(p, 1)]
        { *p }

        trusted ffi export fn init_word(p: ^mut i32)
            req: [Writable(p, 1), Uninitialized(p, 1)]
            ens: [Initialized(p, 1)]
        { init(p, 31); }

        trusted ffi export fn update_word(p: ^mut i32)
            req: [Writable(p, 1), Initialized(p, 1)]
        { *p = 42; }

        ffi export fn reorder(pair: Pair) -> Pair {
            Pair { first: pair.second, second: pair.first }
        }

        fn main() -> i32 {
            let swapped = reorder(Pair { first: 3, second: 5 });
            if swapped.first != 5 { return 9; }
            run_bridge(probe)
        }
    "#,
    );
    project.write(
        "bridge.h",
        r#"
        #include <stdint.h>
        typedef int32_t (*Probe)(const int32_t *);
        typedef struct Pair { uint32_t first, second; } Pair;
        int32_t read_word(const int32_t *p);
        void init_word(int32_t *p);
        void update_word(int32_t *p);
        Pair reorder(Pair pair);
        int32_t run_bridge(Probe probe);
    "#,
    );
    project.write(
        "bridge.c",
        r#"
        #include "bridge.h"
        int32_t run_bridge(Probe probe) {
            int32_t word;
            init_word(&word);
            if (read_word(&word) != 31) return 1;
            update_word(&word);
            if (word != 42) return 4;
            if (probe(0) != 0 || probe(&word) != 1) return 2;
            Pair result = reorder((Pair){19, 23});
            return result.first == 23 && result.second == 19 ? 0 : 3;
        }
    "#,
    );
    for backend in ["c", "cranelift"] {
        project.build(&hue(), backend, &["--release"]);
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires packaged Windows Hue"]
fn windows_record_return_uses_native_indirect_abi() {
    let project = Fixture::new();
    project.write(
        "main.hue",
        r#"
        use C "large.c";
        use C "large.h";
        trusted ffi fn check_big() -> i32 effects: [];
        ffi export fn swap_big(value: Wide) -> Wide {
            Wide { a: value.b, b: value.a }
        }
        fn main() -> i32 { check_big() }
    "#,
    );
    project.write(
        "large.h",
        r#"
        #include <stdint.h>
        typedef struct Wide { uint64_t a, b; } Wide;
        Wide swap_big(Wide);
        int32_t check_big(void);
    "#,
    );
    project.write(
        "large.c",
        r#"
        #include "large.h"
        int32_t check_big(void) {
            Wide value = swap_big((Wide){0xaabbcc, 0x123456789abc});
            return value.a == 0x123456789abc && value.b == 0xaabbcc ? 0 : 1;
        }
    "#,
    );
    for backend in ["c", "cranelift"] {
        project.build(&hue(), backend, &["--release"]);
    }
}
