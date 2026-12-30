use hue::{
    Session, Settings,
    native::{self, Optimizations},
};
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/foreign_index")
}

fn options() -> Optimizations {
    Optimizations {
        target_cpu: hue::native::TargetCpu::Baseline,
        instrument_trust: true,
        ..Default::default()
    }
}

const SCALAR: &str = r#"
fn read(a: &[i32; 4], slot: usize) -> i32 {
    #[trust(slot < 4, reason = "Hardware reports a two-bit slot")];
    (*a)[slot]
}
fn main() -> i32 {
    let a: [i32; 4] = [3, 2, 1, 0];
    read(&a, 3)
}
"#;

#[test]
fn scalar_trust_is_erased_by_default_and_checked_before_access_on_request() {
    let path = example().join("main.hue");
    let check = Session::one_shot().check_edited_entry(
        &path,
        Settings::default(),
        &Default::default(),
        SCALAR.into(),
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(check.runtime_entry_summary().unwrap().assumes_local_trust);
    for instrument in [false, true] {
        let opts = Optimizations {
            target_cpu: hue::native::TargetCpu::Baseline,
            instrument_trust: instrument,
            ..Default::default()
        };
        let c = native::emit_c(&check, 1, opts).unwrap();
        let source = c.units.join("\n");
        assert_eq!(c.instrumented_local_trust.len(), usize::from(instrument));
        assert_eq!(source.contains("__builtin_trap()"), instrument, "{source}");
        assert!(!source.contains("Hardware reports"), "{source}");
        #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
        for release in [false, true] {
            let output = native::emit_cranelift_with_options(&check, release, true, opts).unwrap();
            let ir = output.code.ir.unwrap();
            assert_eq!(ir.contains("trapz "), instrument, "{ir}");
            if instrument {
                let (prefix, suffix) = ir.split_once("trapz ").unwrap();
                assert!(prefix.contains("icmp"), "{ir}");
                assert!(suffix.contains("load.i32"), "{ir}");
            } else {
                assert!(!ir.contains("brif") && !ir.contains("trap"), "{ir}");
            }
        }
    }
}

#[test]
#[ignore = "requires native tools and traps on a deliberately false local premise"]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn instrumented_scalar_premise_fails_before_use_on_both_backends() {
    let cli = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let root = env::temp_dir().join(format!(
        "hue-scalar-trust-{}-{}",
        std::process::id(),
        SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    let file = root.join("main.hue");
    for backend in ["c", "cranelift"] {
        for (instrument, bad) in [(false, false), (true, false), (true, true)] {
            // Both fixtures stay in bounds even if a backend misses the trap.
            let input = if bad { 4 } else { 3 };
            let scalar = format!(
                r#"
                fn inspect(slot: usize, limit: usize) -> i32 {{
                    #[trust(slot < limit, reason = "two-bit slot")];
                    0
                }}
                fn main() -> i32 {{ inspect({input}, 4) }}
            "#
            );
            let generic = include_str!("fixtures/conditional_copy.hue")
                .replace("1, 2, 99", &format!("1, 2, {input}"));
            for (case, source, reason, line, expected) in [
                ("scalar", scalar, "two-bit slot", 3, 0),
                ("copy", generic, "Two-bit device code", 5, 4),
            ] {
                let exe = root.join(format!("{case}-{backend}-{instrument}-{bad}.exe"));
                fs::write(&file, source).unwrap();
                let mut command = Command::new(&cli);
                command
                    .arg("build")
                    .arg(&file)
                    .args(["--release", "--backend", backend, "--json", "--out"])
                    .arg(&exe);
                if instrument {
                    command.arg("--instrument-trust");
                }
                let output = command.output().unwrap();
                assert!(
                    output.status.success(),
                    "{backend}: {} {}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                let report: Value = serde_json::from_slice(&output.stdout).unwrap();
                let guards = report["native"]["instrumented_local_trust"]
                    .as_array()
                    .unwrap();
                assert_eq!(guards.len(), usize::from(instrument));
                if instrument {
                    assert_eq!(guards[0]["reason"], reason);
                    assert_eq!(guards[0]["location"]["line"], line);
                }
                let status = Command::new(&exe).current_dir(&root).status().unwrap();
                if bad {
                    #[cfg(windows)]
                    assert_eq!(
                        status.code().map(|v| v as u32),
                        Some(0xc000001d),
                        "{backend} {status}"
                    );
                    #[cfg(target_os = "linux")]
                    {
                        use std::os::unix::process::ExitStatusExt;
                        assert_eq!(status.signal(), Some(4), "{backend} {status}");
                    }
                } else {
                    assert_eq!(status.code(), Some(expected), "{case}/{backend}");
                }
            }
        }
    }
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn trust_is_conditional_even_when_the_test_guard_exists() {
    let entry = example();
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("verify")
        .arg(&entry)
        .args(["--audit", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let audit = &report["audit"];
    assert_eq!(audit["status"], "CONDITIONAL");
    let sites = audit["sites"].as_array().unwrap();
    let premise = sites
        .iter()
        .find(|s| s["kind"] == "foreign_contract")
        .unwrap();
    assert_eq!(premise["postconditions"][0], "result < 4");
    let functions = audit["functions"].as_array().unwrap();
    let entry = functions
        .iter()
        .find(|f| f["function"] == "pkg::main::main")
        .unwrap();
    assert_eq!(entry["status"], "CONDITIONAL");
    assert!(
        entry["transitive_sites"]
            .as_array()
            .unwrap()
            .contains(&premise["id"])
    );
    assert!(
        functions
            .iter()
            .any(|f| f["function"] == "pkg::main::next_index" && f["status"] == "VERIFIED")
    );

    let check = Session::one_shot().check(&example(), Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    for instrument in [false, true] {
        let opts = if instrument {
            options()
        } else {
            Optimizations::default()
        };
        let c = native::emit_c(&check, 1, opts).unwrap();
        assert_eq!(c.instrumented_postconditions.len(), usize::from(instrument));
        let source = c.units.join("\n");
        assert_eq!(source.matches("hue_find_index(").count(), 1, "{source}");
        assert_eq!(source.contains("__builtin_trap()"), instrument, "{source}");
        #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
        for release in [false, true] {
            let output = native::emit_cranelift_with_options(&check, release, true, opts).unwrap();
            let ir = output.code.ir.unwrap();
            assert_eq!(ir.contains("trapz "), instrument, "{ir}");
            if instrument {
                let (first, rest) = ir.split_once("trapz ").unwrap();
                assert!(
                    first.contains("call ") && first.contains("icmp ult"),
                    "{ir}"
                );
                assert!(rest.contains("load.i8"), "{ir}");
            }
        }
    }
}

#[test]
fn instrumentation_rejects_unmodeled_result_predicates_and_contradictions() {
    let path = example().join("main.hue");
    let source = include_str!("../examples/foreign_index/main.hue");
    for (condition, code) in [
        ("result < 4, result <= result", "HUE-N003"),
        ("result < 4, result < 4 || result <= result", "HUE-N003"),
        ("result < 0", "HUE-F008"),
    ] {
        let edit = source.replace("result < 4", condition);
        let check = Session::one_shot().check_edited_entry(
            &path,
            Settings::default(),
            &Default::default(),
            edit,
        );
        if code == "HUE-N003" {
            assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
            assert!(native::emit(&check).is_ok());
            let err = native::emit_c(&check, 1, options()).err().unwrap();
            assert_eq!(err.code, code);
            assert!(err.reason.iter().any(|s| s.contains("--instrument-trust")));
        } else {
            assert!(
                check.diagnostics.iter().any(|d| d.code == code),
                "{:#?}",
                check.diagnostics
            );
            assert!(native::emit(&check).is_err());
        }
    }
}

#[test]
#[ignore = "requires native C and Cranelift tools"]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn guard_uses_the_evaluated_argument_exactly_once() {
    let cli = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let root = env::temp_dir().join(format!(
        "hue-snapshot-{}-{}",
        std::process::id(),
        SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    // Repeating next() would change both the argument and the counter.
    fs::write(
        root.join("main.hue"),
        r#"
use C "sample.c";
trusted ffi fn snapshot(limit: usize, out: &mut [u8]) -> usize
    ens: [result == limit && (result <= out.len() || result == 3)]
    effects: [Write(out)];

fn next(counter: &mut usize) -> usize {
    if *counter == 0 {
        *counter = 1;
        return 3;
    };
    *counter = 2;
    1
}

fn main() -> i32 {
    let mut calls: usize = 0;
    let mut out: [u8; 2] = [0,0];
    let result = snapshot(next(&mut calls), &mut out);
    if calls != 1 || result != 3 || out[1] != 77 { return 1; }
    0
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("sample.c"),
        r#"
#include <stdint.h>
uint64_t snapshot(uint64_t limit, uint8_t *out, uint64_t n) {
    if (n == 2) out[1] = 77;
    return limit;
}
"#,
    )
    .unwrap();
    for backend in ["c", "cranelift"] {
        let exe = root.join(format!("{backend}.exe"));
        let build = Command::new(&cli)
            .arg("build")
            .arg(root.join("main.hue"))
            .args([
                "--backend",
                backend,
                "--clean",
                "--instrument-trust",
                "--release",
                "--out",
            ])
            .arg(&exe)
            .output()
            .unwrap();
        assert!(build.status.success(), "{backend}: {build:?}");
        assert_eq!(
            Command::new(&exe)
                .current_dir(&root)
                .status()
                .unwrap()
                .code(),
            Some(0),
            "{backend}"
        );
    }
    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires native C and Cranelift tools, exercises an intentional trap in each child"]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn native_ffi_checks_stop_a_bad_index_before_the_load() {
    let cli = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let root = env::temp_dir().join(format!(
        "hue-trust-{}-{}",
        std::process::id(),
        SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    for backend in ["c", "cranelift"] {
        for (instrument, bad) in [(false, false), (true, false), (true, true)] {
            let exe = root.join(format!("probe-{backend}-{instrument}-{bad}.exe"));
            let mut build = Command::new(&cli);
            build
                .arg("build")
                .arg(example())
                .args([
                    "--json",
                    "--release",
                    "--clean",
                    "--backend",
                    backend,
                    "--out",
                ])
                .arg(&exe);
            if instrument {
                build.arg("--instrument-trust");
            }
            if bad {
                build.args(["--c-define", "HUE_BAD_INDEX=1"]);
            }
            let output = build.output().unwrap();
            assert!(
                output.status.success(),
                "{backend}: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let report: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(report["native"]["instrument_trust"], instrument);
            let guards = report["native"]["instrumented_postconditions"]
                .as_array()
                .unwrap();
            assert_eq!(guards.len(), usize::from(instrument));
            if instrument {
                assert!(
                    guards[0]["source_line"]
                        .as_str()
                        .unwrap()
                        .contains("result < 4")
                );
            }
            let status = Command::new(&exe).current_dir(&root).status().unwrap();
            if bad {
                #[cfg(windows)]
                assert_eq!(
                    status.code().map(|v| v as u32),
                    Some(0xc000001d),
                    "{backend} {status}"
                );
                #[cfg(target_os = "linux")]
                {
                    use std::os::unix::process::ExitStatusExt;
                    assert_eq!(status.signal(), Some(4), "{backend} {status}");
                }
            } else {
                assert_eq!(status.code(), Some(0), "{backend}");
            }
        }
    }
    fs::remove_dir_all(&root).unwrap();
}
