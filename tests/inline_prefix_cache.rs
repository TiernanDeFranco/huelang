use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "hue-inline-prefix-cache-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn write(&self, name: &str, source: &str) {
        fs::write(self.root.join(name), source).unwrap();
    }

    fn verify(&self, flags: &[&str]) -> Value {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_hue"))
            .args(["verify", "--json", "--cache-explain"])
            .arg(self.root.join("main.hue"))
            .args(["--proof-cache"])
            .arg(self.root.join("proofs.json"))
            .args(flags)
            .output()
            .unwrap();
        assert!(
            matches!(output.status.code(), Some(0 | 1)),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stdout)))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for name in ["main.hue", "model.hue", "proofs.json"] {
            let _ = fs::remove_file(self.root.join(name));
        }
        let _ = fs::remove_dir(&self.root);
    }
}

const MODEL: &str = r#"#invariant[Initialized(data, len)]
#invariant[len <= 4]
pub struct Buffer {
    data: [i32; 4],
    pub len: usize,
    pub frontier: usize,
}

pub fn run() -> i32 {
    let mut b: Buffer;
    b.len = 0;
    b.frontier = 0;
    b.data[b.len] = 7;
    b.len += 1;
    b.data[0]
}
"#;

const STD_BUFFER: &str = include_str!("../std/src/collections/buffer.hue");

const STD_SWAP_REMOVE_CALLER: &str = r#"fn main() -> i32 {
    let mut rows = [7, 12, 25, 0];
    let mut used: usize = 3;
    let removed = model::swap_remove(rows[0..used], 1);
    #assert[removed == 12];
    #assert[rows[1] == 25];
    #assert[rows[2] == 25];
    used -= 1;
    #assert[used == 2];
    removed
}
"#;

fn cache_decision<'a>(result: &'a Value, function: &str) -> &'a str {
    result["verification_cache"]["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["function"] == function)
        .unwrap_or_else(|| panic!("missing cache decision for {function}: {result:#}"))["decision"]
        .as_str()
        .unwrap()
}

fn verification_status<'a>(result: &'a Value, function: &str) -> &'a str {
    result["verification"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["function"] == function)
        .unwrap_or_else(|| panic!("missing verification for {function}: {result:#}"))["summary"]
        ["status"]
        .as_str()
        .unwrap()
}

fn equivalent(actual: &Value, clean: &Value) {
    for field in ["ok", "status", "diagnostics", "verification"] {
        assert_eq!(actual[field], clean[field], "mismatched {field}");
    }
}

#[test]
fn initialized_prefix_field_change_invalidates_external_and_caller_proofs() {
    let fixture = Fixture::new();
    fixture.write("model.hue", MODEL);
    fixture.write("main.hue", "fn main() -> i32 { model::run() }\n");

    let cold = fixture.verify(&[]);
    assert_eq!(cold["status"], "VERIFIED", "{cold:#}");
    let warm = fixture.verify(&[]);
    assert_eq!(warm["status"], "VERIFIED", "{warm:#}");
    assert_eq!(cache_decision(&warm, "pkg::main::main"), "persistent_hit");
    equivalent(&warm, &cold);

    // The record layout is unchanged. Only the initialized-prefix frontier
    // changes, so a cache keyed by ordinary source text must still discard the
    // old dependency summary and every caller depending on it.
    fixture.write(
        "model.hue",
        &MODEL.replace("Initialized(data, len)", "Initialized(data, frontier)"),
    );
    let changed = fixture.verify(&[]);
    assert_eq!(changed["status"], "REJECTED", "{changed:#}");
    assert!(
        changed["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-M002"),
        "{changed:#}"
    );
    assert_ne!(
        cache_decision(&changed, "pkg::main::main"),
        "persistent_hit",
        "changed frontier replayed the old caller proof: {changed:#}"
    );
    equivalent(&changed, &fixture.verify(&["--clean"]));
}

#[test]
fn imported_inline_prefix_cannot_be_constructed_through_private_storage() {
    let fixture = Fixture::new();
    fixture.write("model.hue", MODEL);
    fixture.write(
        "main.hue",
        "fn main() -> i32 {\n\
            let mut b: model::Buffer;\n\
            b.len = 0;\n\
            b.frontier = 0;\n\
            0\n\
        }\n",
    );
    let rejected = fixture.verify(&["--clean"]);
    assert_eq!(rejected["status"], "REJECTED", "{rejected:#}");
    assert!(
        rejected["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-T016"),
        "private inline-prefix fields became externally constructible: {rejected:#}"
    );
}

#[test]
fn std_swap_remove_contract_edits_invalidate_callers_and_restore_cleanly() {
    let fixture = Fixture::new();
    fixture.write("model.hue", STD_BUFFER);
    fixture.write("main.hue", STD_SWAP_REMOVE_CALLER);

    let cold = fixture.verify(&[]);
    assert_eq!(cold["status"], "VERIFIED", "{cold:#}");
    let warm = fixture.verify(&[]);
    assert_eq!(warm["status"], "VERIFIED", "{warm:#}");
    assert_eq!(cache_decision(&warm, "pkg::main::main"), "persistent_hit");
    assert_eq!(verification_status(&warm, "pkg::main::main"), "VERIFIED");
    equivalent(&warm, &cold);

    // Remove only the replacement guarantee. The implementation stays byte
    // for byte identical, so the caller's #assert[rows[1] == 25] must be
    // rechecked and rejected instead of replaying the old caller proof.
    let replacement_clause = "          CopiedFrom(live[index], old(live[live.len() - 1])),";
    assert_eq!(STD_BUFFER.matches(replacement_clause).count(), 1);
    let without_replacement = STD_BUFFER.replace(replacement_clause, "");
    assert!(without_replacement.contains("live[index] = live[live.len() - 1];"));
    assert!(
        without_replacement.contains("CopiedFrom(live[live.len() - 1], old(live[live.len() - 1]))")
    );
    fixture.write("model.hue", &without_replacement);
    let changed = fixture.verify(&[]);
    assert_eq!(changed["status"], "REJECTED", "{changed:#}");
    assert!(
        changed["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-M009"),
        "{changed:#}"
    );
    assert_ne!(
        cache_decision(&changed, "pkg::main::main"),
        "persistent_hit",
        "caller replayed a stale replacement proof: {changed:#}"
    );
    let changed_clean = fixture.verify(&["--clean"]);
    assert_eq!(changed_clean["status"], "REJECTED", "{changed_clean:#}");
    equivalent(&changed, &changed_clean);
    let changed_warm = fixture.verify(&[]);
    assert_eq!(changed_warm["status"], "REJECTED", "{changed_warm:#}");
    assert_ne!(
        cache_decision(&changed_warm, "pkg::main::main"),
        "persistent_hit",
        "warm rejection replayed a stale caller proof: {changed_warm:#}"
    );
    equivalent(&changed_warm, &changed_clean);

    fixture.write("model.hue", STD_BUFFER);
    let restored = fixture.verify(&[]);
    assert_eq!(restored["status"], "VERIFIED", "{restored:#}");
    let restored_warm = fixture.verify(&[]);
    assert_eq!(restored_warm["status"], "VERIFIED", "{restored_warm:#}");
    assert_eq!(
        cache_decision(&restored_warm, "pkg::main::main"),
        "persistent_hit",
        "restored caller proof did not persist: {restored_warm:#}"
    );

    // Writing the removed element back in place of the last row must reject
    // the callee and discard all dependent facts.
    let wrong_body = STD_BUFFER.replace(
        "    live[index] = live[live.len() - 1];",
        "    live[index] = removed;",
    );
    fixture.write("model.hue", &wrong_body);
    let wrong = fixture.verify(&[]);
    assert_eq!(wrong["status"], "REJECTED", "{wrong:#}");
    assert_eq!(
        verification_status(&wrong, "pkg::model::swap_remove"),
        "REJECTED",
        "changed callee was accepted: {wrong:#}"
    );
    assert_ne!(
        cache_decision(&wrong, "pkg::model::swap_remove"),
        "persistent_hit",
        "changed callee replayed its old proof: {wrong:#}"
    );
    assert_ne!(
        cache_decision(&wrong, "pkg::main::main"),
        "persistent_hit",
        "caller replayed a proof from the rejected callee: {wrong:#}"
    );
    equivalent(&wrong, &fixture.verify(&["--clean"]));
}
