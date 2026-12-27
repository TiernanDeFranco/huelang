use serde_json::Value;
use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = env::temp_dir().join(format!(
            "hue-audit-boundary-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("main.hue"), source).unwrap();
        Self(path)
    }

    fn audit(&self) -> (bool, Value) {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&self.0)
            .args(["verify", "main.hue", "--audit", "--json"])
            .output()
            .unwrap();
        let report = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)));
        (output.status.success(), report)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn audit_records_bidirectional_boundary_contracts_without_proving_native_code() {
    let fixture = Fixture::new(
        r#"
trusted ffi fn vendor(cb: fn(i32) -> i32, handle: ^mut ()) -> i32
    effects: [Call(cb), BorrowHandle(handle, close_handle)];
trusted ffi fn close_handle(handle: ^mut ()) effects: [Release(handle)];
ffi export fn hue_entry(value: i32) -> i32 { value }
fn main() -> i32 { 0 }
"#,
    );
    let (ok, report) = fixture.audit();
    assert!(ok, "{report:#}");
    let audit = &report["audit"];
    assert!(audit["summary"]["foreign_boundaries"].as_u64().unwrap() >= 3);
    let boundaries = audit["foreign_boundaries"].as_array().unwrap();
    let vendor = boundaries
        .iter()
        .find(|entry| entry["function"].as_str().unwrap().ends_with("::vendor"))
        .unwrap();
    assert_eq!(vendor["direction"], "hue_to_native");
    assert_eq!(vendor["abi"]["data_model"], audit["target"]["abi"]);
    assert_eq!(vendor["callbacks"][0]["parameters"][0], "i32");
    assert_eq!(
        vendor["ownership"]["parameters"][1]["kind"],
        "opaque_handle"
    );
    assert_eq!(vendor["unwinding"]["no_unwind"], true);
    assert_eq!(vendor["trust"]["requires_review"], true);

    let exported = boundaries
        .iter()
        .find(|entry| entry["function"].as_str().unwrap().ends_with("::hue_entry"))
        .unwrap();
    assert_eq!(exported["direction"], "native_to_hue");
    assert_eq!(exported["symbol"], "hue_entry");
    assert_eq!(exported["conditional"], false);
    assert_eq!(exported["trust"]["status"], "verified");
}

#[test]
fn bare_foreign_declaration_remains_unproven_and_records_unknown_lifetime() {
    let fixture = Fixture::new(
        r#"
ffi fn external(handle: ^mut ()) -> i32;
fn main() -> i32 { 0 }
"#,
    );
    let (ok, report) = fixture.audit();
    assert!(ok, "{report:#}");
    let boundary = &report["audit"]["foreign_boundaries"][0];
    assert_eq!(boundary["trust"]["status"], "unproven");
    assert_eq!(
        boundary["lifetime"]["retention"],
        "unknown unless explicitly covered by a reviewed contract"
    );
    assert_eq!(boundary["unwinding"]["crosses_boundary"], false);
}

#[test]
fn exported_body_depending_on_native_code_stays_conditional() {
    let fixture = Fixture::new(
        "trusted ffi fn sdk() -> i32 effects: [];\nffi export fn game_main() -> i32 { sdk() }\nfn main() -> i32 { game_main() }",
    );
    let (ok, report) = fixture.audit();
    assert!(ok, "{report:#}");
    assert_eq!(report["assumes_foreign_contracts"], true);
    for entry in report["audit"]["foreign_boundaries"].as_array().unwrap() {
        assert_eq!(entry["trust"]["status"], "conditional");
        assert_eq!(entry["conditional"], true);
    }
    let denied = Command::new(env!("CARGO_BIN_EXE_hue"))
        .current_dir(&fixture.0)
        .args(["verify", "main.hue", "--deny-trust", "--json"])
        .output()
        .unwrap();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stdout).contains("--deny-trust"));
}
