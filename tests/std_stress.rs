//! Model and boundary checks for std. The normal test runs the verifier.
//! The opt-in test executes all four builds of each workload.
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

const WORKLOADS: [&str; 5] = ["arena", "pool", "copy", "ffi", "ranges"];

fn source(workload: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/std_stress_{workload}.hue"))
}

#[test]
fn std_keeps_unchecked_reads_and_local_assumptions_out_of_the_library() {
    let run = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args([
            "verify",
            "std/src/lib.hue",
            "--audit",
            "--deny-unchecked",
            "--json",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&run.stdout).unwrap();
    assert!(run.status.success(), "{}", report["diagnostics"]);
    assert_eq!(report["assumes_local_trust"], false);
    let audit = &report["audit"];
    for name in [
        "unchecked_sites",
        "inactive_unchecked_sites",
        "missing_contracts",
    ] {
        assert_eq!(audit["summary"][name], 0, "{name}");
    }
    for site in audit["sites"].as_array().unwrap() {
        assert!(
            matches!(
                site["kind"].as_str(),
                Some("c_source" | "foreign_contract" | "trusted_c")
            ),
            "Review new std boundary: {site}"
        );
    }
    for name in [
        "std::clone::copy_slice",
        "std::clone::copy_within",
        "std::memory::copy_prefix",
    ] {
        let helper = audit["functions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["function"] == name)
            .unwrap();
        assert_eq!(helper["status"], "VERIFIED", "{name}");
        assert!(helper["transitive_sites"].as_array().unwrap().is_empty());
    }
}

#[test]
fn std_stress_programs_keep_their_expected_verification_boundaries() {
    for workload in WORKLOADS {
        let mut verify = Command::new(env!("CARGO_BIN_EXE_hue"));
        verify
            .arg("verify")
            .arg(source(workload))
            .args(["--deny-unchecked", "--audit", "--json"]);
        if workload != "ffi" {
            verify.arg("--deny-trust");
        }
        let run = verify.output().unwrap();
        let report: Value = serde_json::from_slice(&run.stdout).unwrap_or_else(|e| {
            panic!("{workload}: {e}: {}", String::from_utf8_lossy(&run.stderr))
        });
        assert!(
            run.status.success(),
            "{workload}: {}",
            report["diagnostics"]
        );
        let audit = &report["audit"];
        assert_eq!(audit["summary"]["unchecked_sites"], 0);
        assert_eq!(audit["summary"]["missing_contracts"], 0);
        assert_eq!(report["assumes_local_trust"], false, "{workload}");
        if workload == "ffi" {
            assert_eq!(audit["status"], "CONDITIONAL");
            assert!(
                audit["sites"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|s| s["kind"] == "foreign_contract")
            );
        } else {
            assert_eq!(audit["status"], "VERIFIED", "{workload}");
            assert_eq!(audit["summary"]["conditional_sites"], 0);
        }
    }
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "requires the packaged Windows tools or a native Linux toolchain"]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn native_std_stress_matrix() {
    let cli = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let cli = fs::canonicalize(cli).unwrap();
    let root = env::temp_dir().join(format!(
        "hue-std-stress-{}-{}",
        std::process::id(),
        SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    let root = Scratch(root);
    for workload in WORKLOADS {
        for backend in ["c", "cranelift"] {
            for profile in ["dev", "release"] {
                let label = format!("{workload}-{backend}-{profile}");
                let exe = root.0.join(format!("{label}.exe"));
                let mut build = Command::new(&cli);
                build
                    .current_dir(&root.0)
                    .arg("build")
                    .arg(source(workload))
                    .args(["--backend", backend, "--clean", "--out"])
                    .arg(&exe);
                if profile == "release" {
                    build.arg("--release");
                }
                let built = build.output().unwrap();
                assert!(
                    built.status.success(),
                    "{label}: {} {}",
                    String::from_utf8_lossy(&built.stdout),
                    String::from_utf8_lossy(&built.stderr)
                );
                let run = Command::new(&exe).current_dir(&root.0).status().unwrap();
                assert_eq!(run.code(), Some(0), "{label}: {run}");
                eprintln!("{label} passed");
            }
        }
    }

    // A lease's slot is in range even when the lease is stale. Show that the
    // runtime oracle catches this distinct bug in a private copy of the module.
    let pool = include_str!("../std/src/alloc/pool.hue");
    let broken = pool.replacen(
        "!slot.occupied || slot.generation != lease.generation",
        "!slot.occupied",
        1,
    );
    assert_ne!(pool, broken, "update the stale-read mutation");
    let fixture = include_str!("fixtures/std_stress_pool.hue");
    let local = fixture.replace("use std::alloc::pool;", "use pool;");
    assert_ne!(fixture, local, "update the local pool import");
    fs::write(root.0.join("main.hue"), local).unwrap();
    for (label, module, expected) in [("control", pool, 0), ("stale", broken.as_str(), 35)] {
        fs::write(root.0.join("pool.hue"), module).unwrap();
        let verify = Command::new(&cli)
            .current_dir(&root.0)
            .args([
                "verify",
                "main.hue",
                "--deny-trust",
                "--deny-unchecked",
                "--clean",
            ])
            .output()
            .unwrap();
        assert!(
            verify.status.success(),
            "{label}: {} {}",
            String::from_utf8_lossy(&verify.stdout),
            String::from_utf8_lossy(&verify.stderr)
        );
        for backend in ["c", "cranelift"] {
            let exe = root.0.join(format!("pool-{label}-{backend}.exe"));
            let build = Command::new(&cli)
                .current_dir(&root.0)
                .args([
                    "build",
                    "main.hue",
                    "--backend",
                    backend,
                    "--clean",
                    "--release",
                    "--out",
                ])
                .arg(&exe)
                .output()
                .unwrap();
            assert!(
                build.status.success(),
                "{label}/{backend}: {} {}",
                String::from_utf8_lossy(&build.stdout),
                String::from_utf8_lossy(&build.stderr)
            );
            let run = Command::new(&exe).current_dir(&root.0).status().unwrap();
            assert_eq!(run.code(), Some(expected), "{label}/{backend}: {run}");
            eprintln!("pool-{label}-{backend} exit {expected} as expected");
        }
    }
}
