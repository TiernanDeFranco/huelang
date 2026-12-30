//! The same record can be structurally Copy, have explicit behavior, and
//! opt into generated behavior. None of those supplies the other contracts.
use serde_json::Value;
use std::{env, fs, path::Path, process::Command, time::UNIX_EPOCH};

const EXAMPLE: &str = "examples/trait_policy";

fn report(operation: &str, input: &str) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_hue"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env(
            "HUE_STD_PATH",
            Path::new(env!("CARGO_MANIFEST_DIR")).join("std/src"),
        )
        .args([operation, input, "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn structural_copy_explicit_impl_and_derive_compose_without_trust() {
    let result = report("verify", EXAMPLE);
    assert_eq!(result["status"], "VERIFIED");
    let reports = result["verification"].as_array().unwrap();
    let find = |name| reports.iter().find(|r| r["function"] == name).unwrap();
    let copy = find("std::clone::copy_at");
    assert_eq!(copy["summary"]["allocation"], "free");
    let main = find("pkg::main::main");
    let calls = main["callees"].as_array().unwrap();
    for suffix in [
        "std::clone::copy_at",
        "::Sample::clone",
        "::Sample::serialize",
        "Option<pkg::main::Sample>::to_c",
        "Option<pkg::main::Sample>::from_c",
    ] {
        assert!(
            calls.iter().any(|c| c.as_str().unwrap().ends_with(suffix)),
            "{suffix}: {calls:?}"
        );
    }
}

#[test]
fn missing_or_conflicting_policies_fail_at_the_expected_site() {
    let r = report("test", "examples/trait_policy/rejected/policy.hue");
    let cases = r["tests"].as_array().unwrap();
    let expected = [
        ("HUE-M009", "precondition", "copy_at("),
        ("HUE-T015", "matching Copy type", "copy_one(value)"),
        (
            "HUE-T002",
            "no supported concrete implementation",
            "Clone::Sample",
        ),
        ("HUE-X011", "registered generator", "#[derive(Clone)]"),
        ("HUE-R009", "no implementation of CRepr", "CRepr::<Option"),
        ("HUE-R009", "overlapping implementation", "impl Serialize"),
        ("HUE-R013", "cleanup", "impl Drop"),
    ];
    assert_eq!(cases.len(), expected.len());
    for (case, (code, reason, site)) in cases.iter().zip(expected) {
        assert_eq!(case["status"], "EXPECTED_FAILURE", "{case}");
        let d = &case["diagnostics"][0];
        assert_eq!(d["code"], code);
        assert!(d["message"].as_str().unwrap().contains(reason), "{d}");
        assert!(
            d["location"]["source_line"]
                .as_str()
                .unwrap()
                .contains(site),
            "{d}"
        );
    }
}

#[test]
#[ignore = "requires a native host toolchain or HUE_TEST_PORTABLE_CLI"]
fn copy_clone_encoding_and_representation_keep_their_own_semantics() {
    let cli =
        env::var_os("HUE_TEST_PORTABLE_CLI").unwrap_or_else(|| env!("CARGO_BIN_EXE_hue").into());
    let nonce = UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch = env::temp_dir().join(format!("hue-trait-policy-{}-{nonce}", std::process::id()));
    fs::create_dir(&scratch).unwrap();
    for backend in ["c", "cranelift"] {
        let out = Command::new(&cli)
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env(
                "HUE_STD_PATH",
                Path::new(env!("CARGO_MANIFEST_DIR")).join("std/src"),
            )
            .args(["run", EXAMPLE, "--backend", backend, "--out"])
            .arg(scratch.join(format!("{backend}.exe")))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{backend}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    fs::remove_dir_all(scratch).unwrap();
}
