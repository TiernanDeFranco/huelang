use hue::{Check, Session, Settings};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const PROTOCOL: &str = "export trait Shape { export fn score(&self) -> i32 ens: [result >= 0]; }";
const MODEL: &str = "export struct Tile { export value: i32 }";
const ADAPTER_A: &str = r"
    export use protocol::lib::Shape as ExportedShape;
    use model::lib::Tile as Receiver;
    export impl ExportedShape for Receiver { fn score(&self) -> i32 ens: [result == 7] { 7 } }
    export fn default_score(value: &Receiver) -> i32 ens: [result == 7] { value.score() }
";
const ADAPTER_B: &str = r"
    export use protocol::lib::Shape as ExportedShape;
    use model::lib::Tile as Receiver;
    export impl ExportedShape for Receiver { fn score(&self) -> i32 { 0 } }
";
const APP: &str = r"
    use adapter_a::lib as A;
    use adapter_b::lib as B;
    use model::lib::Tile as Record;
    use protocol::lib::Shape as Erased;
    use impl A::ExportedShape for Record;

    fn read(value: &Erased) -> i32 { value.score() }

    @fn main() -> i32 {
        let pending = try_alloc@(Record { value: 42 });
        if pending == None { return 10; }
        let owner: @Erased = pending.inner();
        let result = read(&*owner);
        #assert result >= 0;
        ~owner;
        result
    }
";

#[test]
fn changing_an_owned_witness_switches_the_exact_target_across_cache_modes() {
    let fixture = Fixture::new();
    let mut seed = fixture.cached();
    let cold = fixture.check(&mut seed);
    assert!(cold.diagnostics.is_empty(), "{:#?}", cold.diagnostics);
    assert_target(&cold, "main", "adapter_a::lib::impl");
    assert_target(&cold, "default_score", "adapter_a::lib::impl");

    let mut disk_session = fixture.cached();
    let disk = fixture.check(&mut disk_session);
    assert_equivalent(&disk, &cold);
    assert_eq!(decision(&disk, "main"), "persistent_hit");

    let mut memory = Session::default();
    memory.explain_cache(true);
    assert_equivalent(&fixture.check(&mut memory), &cold);
    fixture.write("app", &APP.replace("use impl A::", "use impl B::"));
    let updated = fixture.check(&mut memory);
    let reopened = fixture.check(&mut fixture.cached());
    let clean = fixture.check(&mut Session::default());
    assert!(clean.diagnostics.is_empty(), "{:#?}", clean.diagnostics);
    for result in [&updated, &reopened] {
        assert_equivalent(result, &clean);
        assert_target(result, "main", "adapter_b::lib::impl");
        assert_target(result, "default_score", "adapter_a::lib::impl");
    }
    assert_ne!(decision(&updated, "main"), "memory_hit");
    assert_eq!(decision(&updated, "default_score"), "memory_hit");
    assert_eq!(decision(&reopened, "main"), "persistent_key_changed");
    assert_eq!(decision(&reopened, "default_score"), "persistent_hit");
}

#[test]
fn an_unselected_owned_witness_is_ambiguous_even_with_a_warm_proof() {
    let fixture = Fixture::new();
    let mut session = fixture.cached();
    let initial = fixture.check(&mut session);
    assert!(initial.diagnostics.is_empty(), "{:#?}", initial.diagnostics);

    fixture.write(
        "app",
        &APP.replace("use impl A::ExportedShape for Record;", ""),
    );
    let local = fixture.check(&mut session);
    let disk = fixture.check(&mut fixture.cached());
    let clean = fixture.check(&mut Session::default());
    assert_eq!(local.diagnostics, clean.diagnostics);
    assert_eq!(disk.diagnostics, clean.diagnostics);
    let [error] = clean.diagnostics.as_slice() else {
        panic!("{:#?}", clean.diagnostics);
    };
    assert_eq!(error.code, "HUE-T002");
    assert!(
        error
            .message
            .contains("matches more than one implementation"),
        "{error:#?}"
    );
    assert_eq!(error.related.len(), 2, "{error:#?}");
    for provider in ["adapter_a", "adapter_b"] {
        assert!(
            error
                .related
                .iter()
                .any(|location| location.message.starts_with(provider)),
            "{error:#?}"
        );
        assert!(
            error.help.iter().any(|help| help.contains(provider)),
            "{error:#?}"
        );
    }
}

#[test]
fn source_docs_verify_the_ownership_example_and_its_failed_variant() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/trait_value_docs");
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("doc")
        .arg(docs)
        .args(["--test", "--json"])
        .output()
        .unwrap();
    let result: serde_json::Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)));
    assert!(output.status.success(), "{result:#}");
    let examples = result["example_checks"].as_array().unwrap();
    assert_eq!(examples.len(), 2, "{examples:#?}");
    assert_eq!(examples[0]["status"], "VERIFIED");
    assert_eq!(examples[1]["status"], "EXPECTED_FAILURE");
    assert_eq!(examples[1]["diagnostics"][0]["code"], "HUE-M003");
    let rejected = &examples[1]["diagnostics"][0];
    assert_eq!(rejected["status"], "UNPROVEN");
    assert_eq!(rejected["contradiction"], true);
    assert_eq!(rejected["related"][0]["location"]["line"], 6);
    assert_eq!(rejected["related"][1]["location"]["line"], 9);
    assert_eq!(rejected["related"][2]["location"]["line"], 10);
}

fn function_id(result: &Check, name: &str) -> usize {
    result
        .functions
        .iter()
        .find(|f| f.signature.name == name)
        .unwrap_or_else(|| {
            let names: Vec<_> = result
                .functions
                .iter()
                .map(|f| f.signature.name.as_str())
                .collect();
            panic!("missing {name} among {names:?}")
        })
        .id
}

fn decision<'a>(result: &'a Check, name: &str) -> &'a str {
    result.cache_decisions[function_id(result, name)]
}

fn assert_target(result: &Check, caller: &str, expected: &str) {
    let reached: Vec<_> = result.reports[function_id(result, caller)]
        .reached_calls
        .iter()
        .map(|call| result.functions[call.callee].signature.name.as_str())
        .filter(|name| name.contains("::impl"))
        .collect();
    assert_eq!(reached.len(), 1, "{caller}: {reached:#?}");
    assert!(reached[0].starts_with(expected), "{caller}: {reached:#?}");
}

fn assert_equivalent(result: &Check, clean: &Check) {
    assert_eq!(result.diagnostics, clean.diagnostics);
    assert_eq!(result.functions, clean.functions);
    assert_eq!(result.summaries, clean.summaries);
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "hue-owned-witness-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        for (name, source) in [
            ("protocol", PROTOCOL),
            ("model", MODEL),
            ("adapter_a", ADAPTER_A),
            ("adapter_b", ADAPTER_B),
            ("app", APP),
        ] {
            fixture.write(name, source);
        }
        fixture
    }

    fn file(&self, name: &str) -> PathBuf {
        match name {
            "app" => self.0.join("app/main.hue"),
            _ => self.0.join("externs").join(name).join("lib.hue"),
        }
    }

    fn write(&self, name: &str, source: &str) {
        let file = self.file(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, source).unwrap();
    }

    fn cached(&self) -> Session {
        let mut session = Session::default();
        session.set_proof_cache_path(self.0.join("proofs.json"));
        session.explain_cache(true);
        session
    }

    fn check(&self, session: &mut Session) -> Check {
        let externs = ["adapter_a", "adapter_b", "model", "protocol"]
            .into_iter()
            .map(|name| (name.to_owned(), self.file(name)))
            .collect::<BTreeMap<_, _>>();
        session.check_with_externs(&self.file("app"), Settings::default(), &externs)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
