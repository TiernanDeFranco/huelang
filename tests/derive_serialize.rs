use hue::{Check, Session, Settings, VerificationStatus};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

const DERIVED: &str = r"
    use std::serialize::Serialize;
    #[derive(Serialize)]
    struct Player { hp: i32, gold: i32, }
";

const MANUAL: &str = r"
    struct Score { hp: i32, gold: i32, }
    impl Serialize for Score {
        fn serialize(self, out: &mut [i32]) -> std::result::WriteResult {
            if out.len() < 2 {
                return std::result::buffer_too_small(2, out.len());
            }
            out[0] = self.gold;
            out[1] = self.hp;
            std::result::written(2)
        }
    }
";

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let index = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "hue-derive-serialize-{}-{nonce}-{index}",
            std::process::id(),
        ));
        fs::create_dir(&dir).unwrap();
        let fixture = Self(dir);
        fixture.write(source);
        fixture
    }

    fn write(&self, source: &str) {
        fs::write(self.0.join("main.hue"), source).unwrap();
    }

    fn check(&self, session: &mut Session) -> Check {
        session.check(&self.0, Settings::default())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn assert_verified(check: &Check) {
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

#[test]
fn derived_and_handwritten_methods_use_the_same_call_syntax() {
    let fixture = Fixture::new(&format!(
        r"
        {DERIVED}
        {MANUAL}
        fn encode<T: Serialize>(value: T, out: &mut [i32]) -> std::result::WriteResult {{
            value.serialize(out)
        }}
        fn main() -> i32 {{
            let player = Player {{ hp: 80, gold: 7 }};
            let score = Score {{ hp: 80, gold: 7 }};
            let mut a = [0, 0];
            let mut b = [0, 0];
            let mut c = [0, 0];
            let derived = player.serialize(&mut a);
            let manual = score.serialize(&mut b);
            let generic = encode(player, &mut c);
            if std::result::written_count(derived) != None &&
               std::result::written_count(manual) != None &&
               std::result::written_count(generic) != None &&
               a[0] == 80 && a[1] == 7 && b[0] == 7 && b[1] == 80 &&
               c[0] == 80 && c[1] == 7 {{ 0 }} else {{ 1 }}
        }}
    "
    ));
    let check = fixture.check(&mut Session::one_shot());
    assert_verified(&check);
    let entry = check
        .functions
        .iter()
        .find(|function| function.signature.name == "main")
        .unwrap();
    for receiver in ["Player", "Score"] {
        let method = entry
            .callees
            .iter()
            .map(|&id| &check.functions[id])
            .find(|function| {
                function.signature.name.contains("Serialize")
                    && function.signature.name.ends_with("::serialize")
                    && function.signature.params.first().is_some_and(|parameter| {
                        parameter.ty.to_string().ends_with(&format!("::{receiver}"))
                    })
            })
            .unwrap_or_else(|| panic!("no Serialize dispatch for {receiver}"));
        assert!(method.trait_contract.is_some());
        assert!(!check.summaries[method.id].effects.may_allocate);
    }
    let generic = entry
        .callees
        .iter()
        .map(|&id| &check.functions[id])
        .find(|function| function.signature.name.starts_with("encode::<"))
        .unwrap();
    assert_eq!(generic.callees.len(), 1);
    assert!(
        check.functions[generic.callees[0]]
            .signature
            .name
            .ends_with("::Player::serialize")
    );
    assert!(hue::native::emit(&check).is_ok());

    let source = fs::read_to_string(fixture.0.join("main.hue")).unwrap();
    fixture.write(&source.replace("out[1] = self.hp;", "out[2] = self.hp;"));
    assert!(
        fixture
            .check(&mut Session::one_shot())
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "HUE-M001"),
        "the handwritten implementation must prove its stores too"
    );
}

#[test]
fn derive_resolves_the_trait_identity_through_an_import_alias() {
    let fixture = Fixture::new(
        &DERIVED
            .replace("Serialize;", "Serialize as AsWords;")
            .replace("#derive: { Serialize }", "#derive: { AsWords }"),
    );
    let resolved = fixture.check(&mut Session::one_shot());
    assert_verified(&resolved);
    assert!(
        resolved.functions.iter().any(|function| {
            let name = &function.signature.name;
            name.contains("std::serialize::Serialize")
                && name.ends_with("::serialize")
                && function.signature.params[0]
                    .ty
                    .to_string()
                    .ends_with("::Player")
        }),
        "{:#?}",
        resolved
            .functions
            .iter()
            .map(|f| &f.signature.name)
            .collect::<Vec<_>>()
    );

    fixture.write(
        r"
        trait Serialize { fn serialize(self) -> i32; }
        #[derive(Serialize)]
        struct Player { hp: i32, gold: i32, }
        ",
    );
    let rejected = fixture.check(&mut Session::one_shot());
    assert!(
        rejected
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("generator")),
        "{:#?}",
        rejected.diagnostics
    );
}

#[test]
fn public_record_keeps_its_derived_method_across_packages() {
    let fixture = Fixture::new(
        r"
        use model::records::PublicPlayer;
        fn main() -> i32 {
            let player = PublicPlayer { hp: 80, gold: 7 };
            let mut words = [0, 0];
            player.serialize(&mut words);
            if words[0] == 80 && words[1] == 7 {
                0
            } else {
                1
            }
        }
        ",
    );
    let model = fixture.0.join("dependencies/records.hue");
    fs::create_dir(model.parent().unwrap()).unwrap();
    fs::write(
        &model,
        r"
        #[derive(std::serialize::Serialize)]
        pub struct PublicPlayer { pub hp: i32, pub gold: i32, }
        ",
    )
    .unwrap();
    let packages = BTreeMap::from([("model".into(), model)]);
    let check = Session::one_shot().check_with_externs(&fixture.0, Settings::default(), &packages);
    assert_verified(&check);
    assert!(hue::native::emit(&check).is_ok());
}

#[test]
fn unsupported_field_reports_its_source() {
    let source = DERIVED.replace("gold: i32", "gold: bool");
    let fixture = Fixture::new(&source);
    let check = fixture.check(&mut Session::one_shot());
    let diagnostic = check
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.message.contains("i32"))
        .unwrap_or_else(|| panic!("{:#?}", check.diagnostics));
    let field = source.find("gold: bool").unwrap();
    assert!(
        (field..field + "gold: bool".len()).contains(&diagnostic.span.start),
        "{diagnostic:#?}"
    );
}

#[test]
fn derived_and_manual_implementations_obey_coherence() {
    let fixture = Fixture::new(&format!(
        "{DERIVED}\n{}",
        MANUAL
            .replace("struct Score { hp: i32, gold: i32, }", "")
            .replace("Score", "Player")
    ));
    let check = fixture.check(&mut Session::one_shot());
    let overlap = check
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.message.contains("overlapping implementation"))
        .unwrap_or_else(|| panic!("{:#?}", check.diagnostics));
    assert!(overlap.message.contains("Serialize"));
    assert!(overlap.message.contains("Player"));
    assert!(overlap.coherence.is_some());
}

#[test]
fn changing_a_derived_shape_changes_the_verified_expansion() {
    let fixture = Fixture::new(DERIVED);
    let cache = fixture.0.join("proofs.json");
    let check_cached = || {
        let mut session = Session::one_shot();
        session.set_proof_cache_path(cache.clone());
        fixture.check(&mut session)
    };
    assert_verified(&check_cached());
    let warm = check_cached();
    assert_verified(&warm);
    assert!(warm.persistent_cache.unwrap().hits > 0);

    fixture.write(&DERIVED.replace("gold: i32,", "gold: i32, xp: i32,"));
    let revised = check_cached();
    let clean = fixture.check(&mut Session::one_shot());
    assert_verified(&revised);
    assert_eq!(revised.diagnostics, clean.diagnostics);
    let generated = |check: &Check| {
        check.project.expansions.iter().any(|expansion| {
            check.sources.files[expansion.generated_file]
                .text
                .contains("out[2]")
        })
    };
    assert!(!generated(&warm));
    assert!(generated(&revised));
    assert!(revised.persistent_cache.unwrap().misses > 0);
}

#[test]
fn exported_custom_derive_anchors_helpers_to_definition_module() {
    let fixture=Fixture::new(r#"
use pkg::provider::Describe;
#[derive(pkg::provider::Describe)]
struct Pair{a:i32,b:bool}
fn base()->usize{99}
fn describe<T:Describe>(v:T)->usize{v.count()}
fn main()->i32{if describe(Pair{a:8,b:true})==12{0}else{1}}
"#);
    let provider=r#"
use std::syntax::{StructSyntax,DeclListSyntax};
pub trait Describe{pub fn count(self)->usize;}
pub fn base()->usize{10}
pub macro fn derive_Describe(item:StructSyntax)->DeclListSyntax {
    let record=item.name();
    let api=std::syntax::definition_module();
    std::syntax::quote_in_target(quote {impl $(api)::Describe for $(record) {
        fn count(self)->usize { let n=field_count::<$(record)>(); if n==2 {$(api)::base()+2} else {0} }
    }})
}
"#;
    fs::write(fixture.0.join("provider.hue"),provider).unwrap();
    let mut session=Session::default();
    let result=fixture.check(&mut session);
    assert_verified(&result);
    assert!(hue::native::emit(&result).is_ok());
    let source=fs::read_to_string(fixture.0.join("main.hue")).unwrap();
    let renamed=source.replace("use pkg::provider::Describe;","use pkg::provider::Describe as Renamed;")
        .replace("#[derive(pkg::provider::Describe)]","#[derive(Renamed)]").replace("T:Describe","T:Renamed");
    fixture.write(&renamed);
    assert_verified(&fixture.check(&mut session));
    // Ordinary cross-module quote remains rejected rather than implicitly
    // resolving potentially captured globals in the target module.
    let invalid=provider.replace("std::syntax::quote_in_target(quote {","quote {").replace("    }})","    }}");
    fs::write(fixture.0.join("provider.hue"),invalid).unwrap();
    let result=fixture.check(&mut session);
    assert!(result.diagnostics.iter().any(|d|d.message.contains("record's module")),"{:#?}",result.diagnostics);
}
