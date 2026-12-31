use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        // A previous interrupted test process can leave its fixture behind.
        // Never reuse or delete it when the OS assigns the same PID again.
        let stamp = std::time::SystemTime::UNIX_EPOCH
            .elapsed().unwrap_or_default().as_nanos();
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "hue-persistent-{}-{stamp}-{id}", std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create persistent cache fixture: {error}"),
            }
        }
    }

    fn write(&self, name: &str, source: &str) {
        fs::write(self.0.join(name), source).unwrap();
    }

    fn verify(&self, flags: &[&str]) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .arg("verify")
            .arg(self.0.join("main.hue"))
            .args(["--json", "--timings", "--cache-explain", "--proof-cache"])
            .arg(self.0.join("proofs.json"))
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
        for name in ["main.hue", "helper.hue", "proofs.json"] {
            let _ = fs::remove_file(self.0.join(name));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

fn decision<'a>(result: &'a Value, name: &str) -> &'a Value {
    &result["verification_cache"]["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["function"] == name)
        .unwrap()["decision"]
}

fn verification<'a>(result: &'a Value, name: &str) -> &'a Value {
    result["verification"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["function"] == name)
        .unwrap_or_else(|| panic!("missing verification for {name}: {result:#}"))
}

fn equivalent(actual: &Value, clean: &Value) {
    assert_eq!(actual["ok"], clean["ok"]);
    assert_eq!(actual["status"], clean["status"]);
    assert_eq!(actual["diagnostics"], clean["diagnostics"]);
    assert_eq!(actual["verification"], clean["verification"]);
}

#[test]
fn unchecked_sites_never_enter_independent_proof_cache_or_grant_replay_facts() {
    let project = Fixture::new();
    let source = r#"fn read(i: usize) -> i32 {
        let a: [i32; 2] = [0,1];
        #[unchecked(bounds, reason = "probe")] let x = a[i];
        x
    }
    fn main() -> i32 { read(0) }
    fn unrelated() -> usize { 9 }"#;
    project.write("main.hue", source);
    let cold = project.verify(&["--audit"]);
    let warm = project.verify(&["--audit"]);
    assert_eq!(cold["status"], "UNVERIFIED", "{cold:#}");
    equivalent(&warm, &cold);
    assert_eq!(decision(&warm, "pkg::main::unrelated"), "persistent_hit");
    for name in ["pkg::main::read", "pkg::main::main"] {
        assert_ne!(decision(&warm, name), "persistent_hit");
    }
    project.write(
        "main.hue",
        &source.replace("let x = a[i];", "let x = a[i]; #[assert(i < 2)];"),
    );
    let bad = project.verify(&["--audit"]);
    assert_eq!(bad["ok"], false);
    equivalent(&bad, &project.verify(&["--clean"]));
}

#[test]
fn trusted_scalar_and_its_callers_do_not_round_trip_as_independent_proofs() {
    let project = Fixture::new();
    let source = r#"fn slot(i: usize) -> usize ens: [result < 4] {
        #[trust(i < 4, reason = "device field")];
        i
    }
    fn main() { let i = slot(2); #[assert(i < 4)]; }
    fn unrelated() -> usize { 9 }"#;
    project.write("main.hue", source);
    let cold = project.verify(&["--audit"]);
    assert_eq!(cold["status"], "CONDITIONAL", "{cold:#}");
    let warm = project.verify(&["--audit"]);
    equivalent(&warm, &cold);
    assert_eq!(decision(&warm, "pkg::main::unrelated"), "persistent_hit");
    for name in ["pkg::main::slot", "pkg::main::main"] {
        assert_ne!(decision(&warm, name), "persistent_hit");
    }
    project.write("main.hue", &source.replace("device field", "edited input"));
    let edited = project.verify(&["--audit"]);
    assert_eq!(edited["audit"]["sites"][0]["reason"], "edited input");
    assert_eq!(decision(&edited, "pkg::main::unrelated"), "persistent_hit");
    let weakened = source.replace("#[trust(i < 4", "#[trust(i < 5");
    assert_ne!(weakened, source, "fixture must mutate the actual trust directive");
    project.write("main.hue", &weakened);
    let bad = project.verify(&["--audit"]);
    assert_eq!(bad["ok"], false, "{bad:#}");
    equivalent(&bad, &project.verify(&["--clean"]));
}

#[test]
fn changing_only_the_predicate_body_invalidates_record_obligations() {
    let project = Fixture::new();
    project.write(
        "main.hue",
        "use helper::Meter;
        fn main() { let meter = Meter {used: 2, total: 2}; }
        fn unrelated() -> i32 { 9 }",
    );
    let model = "contract Fits(a: usize, b: usize) { a <= b }
        #[invariant(Fits(used, total))]
        pub struct Meter { pub used: usize, pub total: usize }";
    project.write("helper.hue", model);
    let cold = project.verify(&[]);
    assert_eq!(cold["ok"], true, "{cold:#}");
    let warm = project.verify(&[]);
    assert_eq!(decision(&warm, "pkg::main::main"), "persistent_hit");
    equivalent(&warm, &cold);
    project.write("helper.hue", &model.replace("a <= b", "a <  b"));
    let edited = project.verify(&[]);
    assert_eq!(edited["ok"], false);
    assert_eq!(edited["diagnostics"][0]["code"], "HUE-M024");
    assert_ne!(decision(&edited, "pkg::main::main"), "persistent_hit");
    assert_eq!(decision(&edited, "pkg::main::unrelated"), "persistent_hit");
    equivalent(&edited, &project.verify(&["--clean"]));
}

#[test]
fn data_stack_capacity_proofs_round_trip_and_invalidate_on_capacity_change() {
    let project = Fixture::new();
    let source = "fn main() { let mut a: [i32] = data_stack(2); a.push(1); a.push(2); #[assert(a.len() == a.capacity())]; }\n\
                  fn unrelated() -> i32 { 9 }";
    project.write("main.hue", source);
    let cold = project.verify(&[]);
    assert_eq!(cold["ok"], true, "{cold:#}");
    let warm = project.verify(&[]);
    assert_eq!(decision(&warm, "pkg::main::main"), "persistent_hit");
    assert_eq!(decision(&warm, "pkg::main::unrelated"), "persistent_hit");
    equivalent(&warm, &cold);
    equivalent(&warm, &project.verify(&["--clean"]));

    project.write(
        "main.hue",
        &source.replace("data_stack(2)", "data_stack(1)"),
    );
    let revised = project.verify(&[]);
    assert_eq!(revised["ok"], false);
    assert_ne!(decision(&revised, "pkg::main::main"), "persistent_hit");
    assert_eq!(decision(&revised, "pkg::main::unrelated"), "persistent_hit");
    assert_eq!(revised["diagnostics"][0]["code"], "HUE-M040");
    assert_eq!(revised["diagnostics"][0]["status"], "VIOLATION");
    equivalent(&revised, &project.verify(&["--clean"]));
}

#[test]
fn inferred_bounds_survive_restart_and_only_changed_interfaces_recheck_callers() {
    let project = Fixture::new();
    project.write(
        "main.hue",
        "use helper;\n\
         fn forward(items: &[i32], i: usize) -> i32 { helper::get(items, i) }\n\
         fn main() -> i32 { let items = [10, 20]; forward(&items, 1) }\n\
         fn unrelated() -> i32 { 9 }",
    );
    let original = "pub fn get(items: &[i32], i: usize) -> i32 { let spare = 0; items[i] }";
    project.write("helper.hue", original);

    let cold = project.verify(&[]);
    assert_eq!(cold["ok"], true, "{}", cold["diagnostics"]);
    for name in ["pkg::helper::get", "pkg::main::forward"] {
        let proof = verification(&cold, name);
        assert_eq!(proof["requires"], serde_json::json!([]));
        assert_eq!(
            proof["inferred_requires"],
            serde_json::json!(["i < items.len()"])
        );
    }
    let warm = project.verify(&[]);
    assert_eq!(warm["verification_cache"]["persistent"]["hits"], 4);
    equivalent(&warm, &cold);
    equivalent(&warm, &project.verify(&["--clean"]));

    let body_edit = original.replace("spare = 0", "spare = 1");
    project.write("helper.hue", &body_edit);
    let updated = project.verify(&[]);
    assert_eq!(
        decision(&updated, "pkg::helper::get"),
        "persistent_key_changed"
    );
    for name in [
        "pkg::main::forward",
        "pkg::main::main",
        "pkg::main::unrelated",
    ] {
        assert_eq!(decision(&updated, name), "persistent_hit");
    }
    equivalent(&updated, &project.verify(&["--clean"]));

    project.write("helper.hue", &body_edit.replace("items[i]", "items[2]"));
    let tightened = project.verify(&[]);
    assert_eq!(tightened["ok"], false);
    for name in ["pkg::helper::get", "pkg::main::forward", "pkg::main::main"] {
        assert_eq!(decision(&tightened, name), "persistent_key_changed");
    }
    assert_eq!(
        decision(&tightened, "pkg::main::unrelated"),
        "persistent_hit"
    );
    let error = &tightened["diagnostics"][0];
    assert_eq!(error["code"], "HUE-M009", "{tightened:#}");
    assert_eq!(error["status"], "VIOLATION");
    assert!(
        error["related"].as_array().unwrap().iter().any(|related| {
            related["location"]["source_line"]
                .as_str()
                .is_some_and(|line| line.contains("items[2]"))
        }),
        "{error:#}"
    );
    let clean = project.verify(&["--clean"]);
    equivalent(&tightened, &clean);
    let warm_failure = project.verify(&[]);
    assert_eq!(
        decision(&warm_failure, "pkg::helper::get"),
        "persistent_hit"
    );
    assert_eq!(
        decision(&warm_failure, "pkg::main::forward"),
        "persistent_hit"
    );
    assert_ne!(decision(&warm_failure, "pkg::main::main"), "persistent_hit");
    equivalent(&warm_failure, &clean);
}

#[test]
fn deleting_the_last_caller_does_not_keep_a_lifted_requirement() {
    let project = Fixture::new();
    let original = "fn get(items: &[i32], i: usize) -> i32 { items[i] }\n\
                    fn unrelated() -> i32 { 9 }\n\
                    fn main() -> i32 { let items = [10, 20]; get(&items, 1) }";
    project.write("main.hue", original);
    let cold = project.verify(&[]);
    assert_eq!(cold["ok"], true, "{}", cold["diagnostics"]);
    assert_eq!(
        decision(&project.verify(&[]), "pkg::main::get"),
        "persistent_hit"
    );

    project.write("main.hue", &original.replace("get(&items, 1)", "0"));
    let edited = project.verify(&[]);
    assert_eq!(edited["ok"], false);
    assert_eq!(
        decision(&edited, "pkg::main::get"),
        "persistent_key_changed"
    );
    assert_eq!(decision(&edited, "pkg::main::unrelated"), "persistent_hit");
    assert_eq!(
        verification(&edited, "pkg::main::get")["inferred_requires"],
        serde_json::json!([])
    );
    assert_eq!(edited["diagnostics"][0]["code"], "HUE-M001");
    assert_eq!(edited["diagnostics"][0]["status"], "UNPROVEN");
    equivalent(&edited, &project.verify(&["--clean"]));
}

#[test]
fn option_presence_and_checked_scalar_update_requirements_round_trip() {
    let project = Fixture::new();
    project.write(
        "main.hue",
        "fn extract(value: Option<i32>) -> i32 { value.inner() }\n\
         fn read_if_present(value: Option<i32>) -> i32 {\n\
             if value != None { return extract(value); }\n\
             0\n\
         }\n\
         fn translate(position: &mut i32, amount: i32) { *position += amount; }\n\
         fn main() {\n\
             let mut position = 10;\n\
             translate(&mut position, 5);\n\
             #[assert(position == 15)]\n\
         }",
    );
    let cold = project.verify(&[]);
    assert_eq!(cold["ok"], true, "{}", cold["diagnostics"]);
    assert_eq!(
        verification(&cold, "pkg::main::extract")["inferred_requires"],
        serde_json::json!(["value != None"])
    );
    assert_eq!(
        verification(&cold, "pkg::main::translate")["inferred_requires"],
        serde_json::json!(["*position + amount fits i32"])
    );
    let warm = project.verify(&[]);
    assert_eq!(warm["verification_cache"]["persistent"]["hits"], 4);
    equivalent(&warm, &cold);
    equivalent(&warm, &project.verify(&["--clean"]));
}

#[test]
fn proof_file_survives_processes_and_rechecks_only_affected_interfaces() {
    let project = Fixture::new();
    project.write(
        "main.hue",
        "use helper; fn call() -> i32 { helper::value() } fn unrelated() -> i32 { 9 }",
    );
    project.write(
        "helper.hue",
        "#[ensures(result >= 0)] pub fn value() -> i32 { 1 }",
    );

    let cold = project.verify(&[]);
    assert_eq!(cold["ok"], true);
    assert_eq!(cold["verification_cache"]["persistent"]["stored"], 3);
    let warm = project.verify(&[]);
    equivalent(&warm, &cold);
    assert_eq!(warm["verification_cache"]["persistent"]["hits"], 3);
    let file = fs::read(project.0.join("proofs.json")).unwrap();
    let clean = project.verify(&["--clean"]);
    equivalent(&warm, &clean);
    assert_eq!(clean["verification_cache"]["mode"], "clean");
    assert_eq!(clean["verification_cache"]["hits"], 0);
    assert_eq!(file, fs::read(project.0.join("proofs.json")).unwrap());

    project.write(
        "helper.hue",
        "#[ensures(result >= 0)] pub fn value() -> i32 { 12 }",
    );
    let edit = project.verify(&[]);
    assert_eq!(
        decision(&edit, "pkg::helper::value"),
        "persistent_key_changed"
    );
    assert_eq!(decision(&edit, "pkg::main::call"), "persistent_hit");
    assert_eq!(decision(&edit, "pkg::main::unrelated"), "persistent_hit");
    equivalent(&edit, &project.verify(&["--clean"]));

    project.write(
        "helper.hue",
        "#[ensures(result >= 2)] pub fn value() -> i32 { 12 }",
    );
    let edit = project.verify(&[]);
    assert_eq!(
        decision(&edit, "pkg::helper::value"),
        "persistent_key_changed"
    );
    assert_eq!(decision(&edit, "pkg::main::call"), "persistent_key_changed");
    assert_eq!(decision(&edit, "pkg::main::unrelated"), "persistent_hit");
    equivalent(&edit, &project.verify(&["--clean"]));

    project.write(
        "helper.hue",
        "#[ensures(result >= 2)] pub fn value() -> i32 { 0 }",
    );
    let broken = project.verify(&[]);
    assert_eq!(broken["ok"], false);
    assert_eq!(
        decision(&broken, "pkg::main::call"),
        "persistent_ineligible"
    );
    assert_eq!(decision(&broken, "pkg::main::unrelated"), "persistent_hit");
    equivalent(&broken, &project.verify(&["--clean"]));
}

#[test]
fn disk_proofs_match_configuration_and_reject_corrupt_data() {
    let project = Fixture::new();
    project.write("main.hue", "fn value() -> i32 { 9 }");
    project.verify(&[]);
    let changed = project.verify(&["--assume-allocation-success"]);
    assert_eq!(
        decision(&changed, "pkg::main::value"),
        "persistent_key_changed"
    );
    assert_eq!(changed["verification_cache"]["persistent"]["hits"], 0);
    equivalent(
        &changed,
        &project.verify(&["--clean", "--assume-allocation-success"]),
    );

    let path = project.0.join("proofs.json");
    let original = fs::read(&path).unwrap();
    let version: Value = serde_json::from_slice(&original).unwrap();
    let build=version["build"].as_str().unwrap();
    // Change only the header; v4 checks the integrity of the exact entries payload.
    let changed=String::from_utf8(original).unwrap().replacen(&format!("\"build\":\"{build}\""),"\"build\":\"old\"",1);
    fs::write(&path,changed).unwrap();
    let changed = project.verify(&[]);
    assert_eq!(
        changed["verification_cache"]["persistent"]["status"],
        "verifier_changed"
    );
    assert_eq!(changed["verification_cache"]["persistent"]["hits"], 0);

    let mut file: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    file["entries"]["0"]["proof"]["states"] = 0.into();
    let corrupted = serde_json::to_vec(&file).unwrap();
    fs::write(&path, &corrupted).unwrap();
    let checked = project.verify(&[]);
    assert_eq!(
        checked["verification_cache"]["persistent"]["status"],
        "invalid"
    );
    assert_eq!(checked["verification_cache"]["persistent"]["hits"], 0);
    assert_eq!(fs::read(&path).unwrap(), corrupted);
    equivalent(&checked, &project.verify(&["--clean"]));
}

#[test]
fn old_cache_schema_rechecks_then_replaces_the_cache() {
    let project = Fixture::new();
    project.write("main.hue", "fn value() -> i32 { 9 }");
    let cold = project.verify(&[]);
    assert_eq!(cold["ok"], true);
    let path = project.0.join("proofs.json");
    for schema in ["hue-proof-cache-v3", "hue-proof-cache-v2", "hue-proof-cache-v1"] {
        use sha2::{Digest, Sha256};
        #[derive(serde::Deserialize)]
        struct Snapshot<'a> {
            schema: String,
            build: String,
            #[serde(borrow)]
            entries: &'a serde_json::value::RawValue,
        }
        let bytes = fs::read(&path).unwrap();
        let old: Snapshot<'_> = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(old.schema, "hue-proof-cache-v4");
        let entries: Value = serde_json::from_str(old.entries.get()).unwrap();
        assert!(entries["0"]["proof"].get("requirements").is_none());
        // The canonical writer's payload is also the old normalized encoding
        // for this single-entry fixture. Construct an actual SHA-256 snapshot.
        let checksum = format!("{:x}", Sha256::digest(old.entries.get().as_bytes()));
        let header = serde_json::json!({"schema":schema,"build":old.build,"checksum":checksum});
        let header = serde_json::to_string(&header).unwrap();
        let historical = format!("{},\"entries\":{}}}", &header[..header.len()-1], old.entries.get());
        fs::write(&path, historical).unwrap();
        let rebuilt = project.verify(&[]);
        assert_eq!(rebuilt["verification_cache"]["persistent"]["status"],"verifier_changed");
        assert_eq!(rebuilt["verification_cache"]["persistent"]["hits"],0);
        let replacement: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(replacement["schema"],"hue-proof-cache-v4");
        let warm=project.verify(&[]);
        assert_eq!(decision(&warm,"pkg::main::value"),"persistent_hit");
        equivalent(&warm,&rebuilt);
        equivalent(&warm,&project.verify(&["--clean"]));
    }

}

#[test]
fn assumptions_and_conditional_proofs_are_never_persisted() {
    let project = Fixture::new();
    project.write(
        "main.hue",
        "@fn owning() -> @i32 { @7 } fn stable() -> i32 { 9 }",
    );
    let cold = project.verify(&["--assume-allocation-success"]);
    assert_eq!(cold["status"], "CONDITIONAL");
    assert_eq!(cold["verification_cache"]["persistent"]["stored"], 1);
    let warm = project.verify(&["--assume-allocation-success"]);
    equivalent(&warm, &cold);
    assert_eq!(
        decision(&warm, "pkg::main::owning"),
        "persistent_entry_missing"
    );
    assert_eq!(decision(&warm, "pkg::main::stable"), "persistent_hit");
}

#[test]
fn documented_proof_file_can_keep_std_dependencies() {
    let project = Fixture::new();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/valid/ffi.hue");
    project.write("main.hue", &fs::read_to_string(source).unwrap());
    let cold = project.verify(&[]);
    let warm = project.verify(&[]);
    assert_eq!(cold["ok"], true);
    assert!(
        warm["verification_cache"]["persistent"]["hits"]
            .as_u64()
            .unwrap()
            > 5
    );
    equivalent(&warm, &cold);
}

#[test]
fn imported_predicate_edits_invalidate_proofs_through_calls() {
    let project = Fixture::new();
    project.write("main.hue", "use helper; use helper::Small; fn target(n: usize) req: [Small(n)] {} fn call() { target(3); } fn unrelated() {}");
    project.write("helper.hue", "pub contract Small(n: usize) { n < 4 }");
    let cold = project.verify(&[]);
    assert_eq!(cold["ok"], true, "{}", cold["diagnostics"]);
    let warm = project.verify(&[]);
    assert_eq!(warm["verification_cache"]["persistent"]["hits"], 3);
    equivalent(&warm, &cold);

    project.write("helper.hue", "pub contract Small(n: usize) { n < 3 }");
    let broken = project.verify(&[]);
    assert_eq!(broken["ok"], false);
    assert_eq!(
        decision(&broken, "pkg::main::target"),
        "persistent_key_changed"
    );
    assert_eq!(
        decision(&broken, "pkg::main::call"),
        "persistent_key_changed"
    );
    assert_eq!(decision(&broken, "pkg::main::unrelated"), "persistent_hit");
    equivalent(&broken, &project.verify(&["--clean"]));
}

#[test]
fn persistent_named_proofs_depend_on_verified_interfaces_and_model_expressions() {
    let project = Fixture::new();
    project.write(
        "main.hue",
        r#"
use helper;
use helper::Bridge;
fn verify(a: i32, b: i32, c: i32, d: i32) req: [a <= b, b <= c, c <= d] {
    #[assert(Bridge(a, b, c))];
    #[assert(a <= d)];
}
fn unrelated() -> i32 { 7 }
"#,
    );
    let helper = r#"
spec fn Model(n: i32) -> i32 = n;
pub contract Bridge(a: i32, b: i32, c: i32)
    req: [a <= b, b <= c]
    ens: [Model(a) <= c]
{ #[assert(a <= c)]; }
"#;
    project.write("helper.hue", helper);
    let cold = project.verify(&[]);
    assert_eq!(cold["ok"], true, "{}", cold["diagnostics"]);
    let warm = project.verify(&[]);
    equivalent(&warm, &cold);
    assert_eq!(warm["verification_cache"]["persistent"]["hits"], 3);

    project.write(
        "helper.hue",
        &helper.replace("#[assert(a <= c)]", "#[assert(b <= c)]"),
    );
    let local = project.verify(&[]);
    equivalent(&local, &project.verify(&["--clean"]));
    assert_eq!(
        decision(&local, "pkg::helper::Bridge"),
        "persistent_key_changed"
    );
    assert_eq!(decision(&local, "pkg::main::verify"), "persistent_hit");

    project.write("helper.hue", &helper.replace("-> i32 = n;", "-> i32 = 99;"));
    let broken = project.verify(&[]);
    assert_eq!(broken["ok"], false);
    equivalent(&broken, &project.verify(&["--clean"]));
    assert_eq!(decision(&broken, "pkg::main::unrelated"), "persistent_hit");
}

#[test]
fn new_modules_and_layout_edits_keep_unrelated_proofs() {
    let project = Fixture::new();
    project.write("main.hue", "fn unrelated() -> i32 { 9 }");
    assert_eq!(project.verify(&[])["ok"], true);

    project.write(
        "main.hue",
        "fn unrelated() -> i32 { 9 } use helper; fn read(v: helper::Payload) -> i32 { v.value }",
    );
    project.write("helper.hue", "pub struct Payload { pub value: i32 }");
    let added = project.verify(&[]);
    assert_eq!(added["ok"], true, "{}", added["diagnostics"]);
    assert_eq!(decision(&added, "pkg::main::unrelated"), "persistent_hit");
    assert_eq!(
        decision(&added, "pkg::main::read"),
        "persistent_entry_missing"
    );
    equivalent(&added, &project.verify(&["--clean"]));

    project.write(
        "helper.hue",
        "pub struct Payload { pub value: i32, pub extra: i32 }",
    );
    let edited = project.verify(&[]);
    assert_eq!(edited["ok"], true);
    assert_eq!(decision(&edited, "pkg::main::unrelated"), "persistent_hit");
    assert_eq!(
        decision(&edited, "pkg::main::read"),
        "persistent_key_changed"
    );
    equivalent(&edited, &project.verify(&["--clean"]));
}

#[test]
fn v3_digest_checks_the_exact_encoded_entries_payload(){
    let project=Fixture::new();
    project.write("main.hue","fn value()->i32{9}");
    let checked=project.verify(&[]);
    assert_eq!(checked["ok"],true);
    let path=project.0.join("proofs.json");
    let original=fs::read_to_string(&path).unwrap();
    let changed=original.replacen("\"entries\":{","\"entries\":{ ",1);
    assert_ne!(changed,original);
    fs::write(&path,&changed).unwrap();
    let invalid=project.verify(&[]);
    assert_eq!(invalid["verification_cache"]["persistent"]["status"],"invalid");
    assert_eq!(invalid["verification_cache"]["persistent"]["hits"],0);
    assert_eq!(fs::read_to_string(&path).unwrap(),changed);
    equivalent(&invalid,&project.verify(&["--clean"]));
}

#[test]
fn snapshot_checksum_algorithm_and_exact_payload_are_schema_specific() {
    use sha2::{Digest, Sha256};
    #[derive(serde::Deserialize)]
    struct Snapshot<'a> {
        schema: String,
        build: String,
        checksum: String,
        #[serde(borrow)]
        entries: &'a serde_json::value::RawValue,
    }
    let project = Fixture::new();
    project.write("main.hue", "fn first()->i32 { 7 } fn second()->i32 { 9 }");
    assert_eq!(project.verify(&[])["ok"], true);
    let path = project.0.join("proofs.json");
    let bytes = fs::read(&path).unwrap();
    let snapshot: Snapshot<'_> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(snapshot.schema, "hue-proof-cache-v4");
    let payload = snapshot.entries.get();
    assert_eq!(snapshot.checksum, blake3::hash(payload.as_bytes()).to_hex().to_string());
    let sha = format!("{:x}", Sha256::digest(payload.as_bytes()));
    let envelope = |schema: &str, checksum: &str, payload: &str| {
        format!(
            "{{\"schema\":\"{schema}\",\"build\":\"{}\",\"checksum\":\"{checksum}\",\"entries\":{payload}}}",
            snapshot.build
        )
    };
    let audit = |schema, checksum, payload, status| {
        let candidate = envelope(schema, checksum, payload);
        fs::write(&path, &candidate).unwrap();
        let inventory = hue::inspect_proof_cache(&path).unwrap();
        assert_eq!(inventory.status, status);
        assert_eq!(fs::read(&path).unwrap(), candidate.as_bytes());
    };
    audit("hue-proof-cache-v4", &snapshot.checksum, payload, "loaded");
    audit("hue-proof-cache-v4", &sha, payload, "invalid");
    audit("hue-proof-cache-v3", &sha, payload, "verifier_changed");
    audit("hue-proof-cache-v3", &snapshot.checksum, payload, "invalid");
    // Whitespace inside the entries object preserves JSON meaning but not its
    // exact hashed bytes, and must be rejected under both raw-payload schemas.
    let shifted = payload.replacen('{', "{ ", 1);
    audit("hue-proof-cache-v4", &snapshot.checksum, &shifted, "invalid");
    audit("hue-proof-cache-v3", &sha, &shifted, "invalid");
    // Correctly recomputing the digest permits the exact alternate encoding.
    let shifted_digest = blake3::hash(shifted.as_bytes()).to_hex().to_string();
    audit("hue-proof-cache-v4", &shifted_digest, &shifted, "loaded");
}
