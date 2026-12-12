use hue::{Check, Session, Settings, VerificationStatus};
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let index = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hue-serialize-fields-{}-{nonce}-{index}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        let fixture = Self(path);
        fixture.write(source);
        fixture
    }

    fn write(&self, source: &str) {
        fs::write(self.0.join("main.hue"), source).unwrap();
    }

    fn check(&self) -> Check {
        Session::one_shot().check(&self.0, Settings::default())
    }

    fn query(&self, name: &str) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .arg("query")
            .arg(&self.0)
            .arg(name)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn verified(check: &Check) {
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(
        check
            .summaries
            .iter()
            .zip(&check.project.functions)
            .filter(|(_, function)| !check.project.is_std_module(function.module))
            .all(|(summary, _)| {
                summary.status == VerificationStatus::Verified && !summary.assumes_foreign_contracts
            })
    );
}

fn expansions(check: &Check) -> Vec<&str> {
    check
        .project
        .expansions
        .iter()
        .map(|site| check.sources.files[site.generated_file].text.as_str())
        .collect()
}

const FIELDS: &str = r#"
    use std::serialize::Serialize as AsWords;
    use std::syntax::Serialize as NamedWriter;

    [#derive: { AsWords }]
    [#NamedWriter: { write_player }]
    struct Player {
        [#serialize: { skip }]
        health: bool,
        [#serialize: { rename("health") }]
        hp: i32,
        gold: i32,
    }
"#;

#[test]
fn derives_and_named_writers_skip_fields_at_compile_time() {
    let fixture = Fixture::new(&format!(
        r"
        {FIELDS}
        fn main() -> i32 {{
            let value = Player {{ health: true, hp: 80, gold: 7 }};
            let mut a = [0, 0];
            let mut b = [0, 0];
            let derived = value.serialize(&mut a);
            let named = write_player(value, &mut b);
            if a[0] == 80 && a[1] == 7 && b[0] == 80 && b[1] == 7 &&
                std::result::written_count(derived) != None &&
                std::result::written_count(named) != None {{
                0
            }} else {{ 1 }}
        }}
        "
    ));
    let check = fixture.check();
    verified(&check);
    let generated = expansions(&check);
    assert_eq!(generated.len(), 2);
    for output in generated {
        assert!(output.contains("out.len() < 2"), "{output}");
        assert!(
            output.contains("out[0]") && output.contains(".hp"),
            "{output}"
        );
        assert!(
            output.contains("out[1]") && output.contains(".gold"),
            "{output}"
        );
        assert!(output.contains("written(2)"), "{output}");
        assert!(
            !output.contains(".health") && !output.contains("out[2]"),
            "{output}"
        );
    }
    let main = check
        .functions
        .iter()
        .find(|function| function.signature.name == "main")
        .unwrap();
    assert!(main.callees.iter().any(|&id| {
        let callee = &check.functions[id];
        callee.trait_contract.is_some() && callee.signature.name.ends_with("::Player::serialize")
    }));
    assert!(hue::native::emit(&check).is_ok());
}

#[test]
fn query_keeps_source_names_and_reports_effective_wire_names() {
    let fixture = Fixture::new(FIELDS);
    let response = fixture.query("pkg::main::Player");
    let fields = response["item"]["fields"].as_array().unwrap();
    assert_eq!(fields.len(), 3);
    for (field, (source_name, wire_name, index)) in fields.iter().zip([
        ("health", None, None),
        ("hp", Some("health"), Some(0)),
        ("gold", Some("gold"), Some(1)),
    ]) {
        assert_eq!(field["name"], source_name);
        assert_eq!(
            field["serialization"],
            json!({
                "skipped": wire_name.is_none(),
                "wire_name": wire_name,
                "index": index,
            })
        );
    }
}

#[test]
fn procedural_macros_can_splice_wire_names_and_observe_skipped_fields() {
    let fixture = Fixture::new(
        r#"
        use std::syntax::*;

        macro fn Describe(item: StructSyntax, name: IdentSyntax) -> DeclSyntax {
            let wire = if item.field_is_serialized(0) {
                item.field_wire_name(0)
            } else {
                item.field_wire_name(1)
            };
            quote {
                fn $(name)() -> usize {
                    let text: &str = $(wire);
                    text.len()
                }
            }
        }

        [#Describe: { metadata }]
        struct Player {
            [#serialize: { skip }]
            transient: bool,
            [#serialize: { rename("h\"p") }]
            hp: i32,
        }
        "#,
    );
    let check = fixture.check();
    verified(&check);
    let generated = expansions(&check);
    assert_eq!(generated.len(), 1);
    assert!(generated[0].contains(r#""h\"p""#), "{}", generated[0]);

    let response = fixture.query("pkg::main::Player");
    assert_eq!(
        response["item"]["fields"][1]["serialization"]["wire_name"],
        "h\"p"
    );
}

#[test]
fn duplicate_effective_wire_names_report_both_fields() {
    let source = r#"
        struct Player {
            [#serialize: { rename("health") }]
            hp: i32,
            health: i32,
        }
    "#;
    let fixture = Fixture::new(source);
    let check = fixture.check();
    let diagnostic = check
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "HUE-X015")
        .unwrap_or_else(|| panic!("{:#?}", check.diagnostics));
    assert!(diagnostic.message.contains("health"), "{diagnostic:#?}");
    let primary = check.sources.location(diagnostic.span);
    assert!(primary["source_line"].as_str().unwrap().contains("health:"));
    assert!(
        diagnostic.related.iter().any(|related| {
            let location = check.sources.location(related.span);
            let line = location["source_line"].as_str().unwrap();
            line.contains("hp:") || line.contains("rename(\"health\")")
        }),
        "{diagnostic:#?}"
    );
}

#[test]
fn all_skipped_fields_need_no_capacity_check_or_write() {
    let fixture = Fixture::new(
        r"
        use std::serialize::Serialize;
        [#derive: { Serialize }]
        struct Scratch {
            [#serialize: { skip }]
            transient: bool,
        }
        fn main() -> i32 {
            let mut out = [42];
            let outcome = Scratch { transient: true }.serialize(&mut out);
            [#assert: { out[0] == 42 }]
            if std::result::written_count(outcome) != None { 0 } else { 1 }
        }
        ",
    );
    let check = fixture.check();
    verified(&check);
    let generated = expansions(&check);
    assert_eq!(generated.len(), 1);
    let output = generated[0];
    assert!(output.contains("written(0)"), "{output}");
    assert!(
        !output.contains("out[") && !output.contains("out.len()"),
        "{output}"
    );
}

#[test]
fn a_skip_edit_invalidates_the_generated_serializer_proof() {
    let source = r"
        use std::serialize::Serialize;
        [#derive: { Serialize }]
        struct Player {
            hp: i32,
            [#serialize: { skip }]
            gold: i32,
        }
    ";
    let attribute = "[#serialize: { skip }]";
    let fixture = Fixture::new(&source.replace(attribute, &" ".repeat(attribute.len())));
    let check_cached = || {
        let mut session = Session::one_shot();
        session.set_proof_cache_path(fixture.0.join("proofs.json"));
        session.explain_cache(true);
        session.check(&fixture.0, Settings::default())
    };
    fn serializer(check: &Check) -> usize {
        check
            .functions
            .iter()
            .find(|function| function.signature.name.ends_with("::Player::serialize"))
            .unwrap()
            .id
    }
    verified(&check_cached());
    let warm = check_cached();
    assert_eq!(warm.cache_decisions[serializer(&warm)], "persistent_hit");
    assert!(expansions(&warm)[0].contains("out[1]"));

    fixture.write(source);
    let revised = check_cached();
    let clean = fixture.check();
    verified(&revised);
    verified(&clean);
    assert_ne!(
        revised.cache_decisions[serializer(&revised)],
        "persistent_hit"
    );
    assert!(!expansions(&revised)[0].contains("out[1]"));
    assert_eq!(expansions(&revised), expansions(&clean));
    assert_eq!(
        revised.reports[serializer(&revised)].proven_sites,
        clean.reports[serializer(&clean)].proven_sites
    );
}
