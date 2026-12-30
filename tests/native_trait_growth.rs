#![cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]

use hue::{Session, Settings, native};
use std::{env, path::PathBuf, process::Command, time::SystemTime};

fn example() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/growable_shapes")
}

#[test]
fn passing_an_inline_trait_moves_the_callers_value() {
    let example = example().parent().unwrap().join("inline_trait_api");
    let source = std::fs::read_to_string(example.join("main.hue")).unwrap();
    let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = env::temp_dir().join(format!("hue-trait-move-{}-{stamp}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("main.hue");
    for name in ["api.hue", "input.hue"] {
        std::fs::copy(example.join(name), dir.join(name)).unwrap();
    }
    let source = source.replace(
        "if api::read(dot) != 7 { return 1; }",
        "let borrowed = &dot;\n    if api::read(dot) != 7 { return 1; }\n    if borrowed.score() != 7 { return 3; }",
    );
    std::fs::write(&path, source).unwrap();
    let check = Session::default().check(&path, Settings::default());
    for name in ["main.hue", "api.hue", "input.hue"] {
        std::fs::remove_file(dir.join(name)).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();
    assert!(
        check.diagnostics.iter().any(|d| d.code == "HUE-M003"),
        "{:#?}",
        check.diagnostics
    );
    assert!(native::emit(&check).is_err());
    assert!(native::emit_cranelift(&check, true, false).is_err());
}

#[test]
fn known_inline_witness_calls_directly_and_mixed_iteration_dispatches() {
    let check = Session::default().check(&example(), Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let c = native::emit_with_limit(&check, 1).unwrap();
    assert!(c.header.contains("sizeof(hue_trait_inline) == 32"));
    assert!(!c.units[0].contains("malloc("));
    let ir = native::emit_cranelift(&check, false, true)
        .unwrap()
        .code
        .ir
        .unwrap();
    let known = ir
        .split_once("; known_shape (hue_f")
        .unwrap()
        .1
        .split("\n; ")
        .next()
        .unwrap();
    assert_eq!(known.matches("call fn").count(), 1, "{known}");
    assert!(!known.contains("call_indirect"), "{known}");
    assert!(ir.contains("call_indirect"));
    let release = native::emit_cranelift(&check, true, true).unwrap().code.ir.unwrap();
    let known=release.split_once("; known_shape (hue_f").unwrap().1.split("\n; ").next().unwrap();
    assert!(!known.contains("call fn")&&!known.contains("call_indirect")&&known.contains("load.i8"), "{known}");
    assert!(release.contains("call_indirect"));
}

#[test]
#[ignore = "requires packaged Windows Hue or a host C compiler"]
fn mixed_arrays_run_on_both_backends() {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => PathBuf::from(path),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI"),
    };
    let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    for (suite, project) in [
        example(),
        example().parent().unwrap().join("inline_trait_api"),
    ]
    .into_iter()
    .enumerate()
    {
        for backend in ["c", "cranelift"] {
            for release in [false, true] {
                let binary = env::temp_dir().join(format!(
                    "hue-trait-growth-{}-{stamp}-{suite}-{backend}-{release}.exe",
                    std::process::id()
                ));
                let mut build = Command::new(&cli);
                build
                    .arg("build")
                    .arg(&project)
                    .args(["--backend", backend, "--out"])
                    .arg(&binary);
                if release {
                    build.arg("--release");
                }
                let result = build.output().unwrap();
                assert!(
                    result.status.success(),
                    "{}",
                    String::from_utf8_lossy(&result.stderr)
                );
                let status = Command::new(&binary).status().unwrap().code();
                std::fs::remove_file(binary).unwrap();
                assert_eq!(status, Some(0), "{backend} release={release}");
            }
        }
    }
}
