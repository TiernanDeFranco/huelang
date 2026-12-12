use hue::{Session, Settings};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const SAMPLE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/examples/reflected_writer/main.hue"
);
const BAD: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/examples/invalid/generated_write.hue"
);

fn query(path: impl AsRef<Path>, name: &str) -> (bool, Value) {
    let result = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("query")
        .arg(path.as_ref())
        .arg(name)
        .output()
        .unwrap();
    (
        result.status.success(),
        serde_json::from_slice(&result.stdout).unwrap(),
    )
}

#[test]
fn reflected_writer_links_to_proofs_effects_and_callers() {
    let (ok, value) = query(SAMPLE, "pkg::main::encode_command");
    assert!(ok, "{value}");
    let writer = &value["item"];
    assert_eq!(writer["allocation"], "free");
    assert_eq!(writer["summary"]["status"], "VERIFIED");
    assert_eq!(
        writer["write_footprint"]["writes"],
        serde_json::json!([
            {"parameter": 1, "projections": [0]},
            {"parameter": 1, "projections": [1]}
        ])
    );
    assert_eq!(writer["callers"], serde_json::json!(["pkg::main::main"]));
    assert!(
        writer["proven_sites"]
            .as_array()
            .unwrap()
            .iter()
            .any(|proof| proof["code"] == "HUE-M001")
    );

    let (ok, value) = query(SAMPLE, "pkg::main::Command");
    assert!(ok, "{value}");
    assert_eq!(value["item"]["fields"][1]["name"], "gold");
    assert_eq!(value["item"]["fields"][1]["type"], "i32");
}

#[test]
fn generated_invalid_write_reports_quote_and_input() {
    let (ok, value) = query(BAD, "broken");
    assert!(!ok);
    let diagnostic = &value["item"]["failed_proofs"][0];
    assert_eq!(diagnostic["code"], "HUE-M001");
    assert_eq!(diagnostic["status"], "VIOLATION");
    assert_eq!(diagnostic["expansion_trace"][0]["macro"], "Broken");
    assert!(
        diagnostic["expansion_trace"][0]["token_origin"]["source_line"]
            .as_str()
            .unwrap()
            .contains("out[")
    );
    assert!(
        diagnostic["expansion_trace"][0]["input"]["path"]
            .as_str()
            .unwrap()
            .ends_with("generated_write.hue")
    );
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let index = NEXT.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("hue-writer-{}-{nonce}-{index}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn write(&self, name: &str, contents: &str) {
        fs::write(self.0.join(name), contents).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn module_imports_find_generated_names_and_edits_recheck_reflection() {
    let fixture = Fixture::new();
    fixture.write(
        "main.hue",
        r#"
        use model::Packet;
        use model::encode;
        fn main() {
            let count = #std::syntax::field_count(Packet);
            [#assert: { count == 1 }]
            let packet = Packet { a: 10 };
            let mut words = [0];
            encode(packet, &mut words);
        }
    "#,
    );
    let model = "use std::syntax::Serialize; [#Serialize: { encode }] export struct Packet { export a: i32, }";
    fixture.write("model.hue", model);
    let mut session = Session::default();
    let path = fixture.0.join("main.hue");
    let settings = Settings::default();
    let checked = session.check(&path, settings);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let warm = session.check(&path, settings);
    assert_eq!(warm.cache.hits, checked.functions.len());
    fixture.write(
        "model.hue",
        &model.replace("export a: i32", "export a: bool"),
    );
    let edited = session.check(&path, settings);
    assert_eq!(
        edited.diagnostics,
        Session::one_shot().check(&path, settings).diagnostics
    );
    assert!(
        edited
            .diagnostics
            .iter()
            .any(|d| d.code == "HUE-X014" && d.message.contains("requires every field"))
    );
}

#[test]
fn record_reflection_hides_private_fields_outside_the_declaring_module() {
    let fixture = Fixture::new();
    fixture.write(
        "model.hue",
        "pkg struct Packet { hidden: bool, pkg shown: i32, }",
    );
    fixture.write(
        "main.hue",
        r#"
        fn main() {
            let count = #std::syntax::field_count(model::Packet);
            let signed_word = #std::syntax::field_is_i32(model::Packet, 0);
            [#assert: { count == 1 && signed_word }]
        }
    "#,
    );
    let result = Session::one_shot().check(&fixture.0, Settings::default());
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
}

#[test]
fn quoted_field_splices_keep_the_resolved_source_origin() {
    let fixture = Fixture::new();
    fixture.write(
        "main.hue",
        r#"
        use std::syntax::*;
        macro fn Getter(item: StructSyntax, name: IdentSyntax) -> DeclSyntax {
            let first = item.field_name(0);
            quote { fn $(name)(r: &self::Example) -> i32 { (*r).$(first) } }
        }
        [#Getter: { get }]
        struct Example { title: i32, }
        fn main() -> i32 {
            let example = Example { title: 42 };
            get(&example)
        }
    "#,
    );
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("expand")
        .arg(&fixture.0)
        .arg("--json")
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{value}");
    let expansion = &value["expansions"][0];
    assert!(expansion["text"].as_str().unwrap().contains("(*r).title"));
    assert!(
        expansion["origins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|origin| {
                origin["source"]["source_line"]
                    .as_str()
                    .is_some_and(|line| line.contains("struct Example"))
            })
    );
}

#[test]
fn persistent_proofs_do_not_survive_a_changed_generated_index() {
    let fixture = Fixture::new();
    let bad = fs::read_to_string(BAD).unwrap();
    fixture.write("main.hue", &bad.replace("    second: i32,", ""));
    let path = fixture.0.join("main.hue");
    let cache = fixture.0.join("proof.json");
    let settings = Settings::default();
    let cached = || {
        let mut session = Session::one_shot();
        session.set_proof_cache_path(cache.clone());
        session.check(&path, settings)
    };
    assert!(cached().diagnostics.is_empty());
    assert!(cached().persistent_cache.unwrap().hits > 0);

    fixture.write("main.hue", &bad);
    let changed = cached();
    let clean = Session::one_shot().check(&path, settings);
    assert_eq!(changed.diagnostics, clean.diagnostics);
    assert!(
        changed
            .diagnostics
            .iter()
            .any(|d| d.code == "HUE-M001" && d.contradiction)
    );
}
