use hue::{Session, Settings, resolve::DependencyKind};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const PROTOCOL: (&str, &str) = ("protocol", "protocol/lib.hue");
const MODEL: (&str, &str) = ("model", "model/lib.hue");
const ADAPTER_A: (&str, &str) = ("adapter_a", "adapter_a/lib.hue");
const ADAPTER_B: (&str, &str) = ("adapter_b", "adapter_b/lib.hue");
const APP: &str = "app/main.hue";
const INTEGER_METHOD: &str = "protocol::lib::ReadAs::<i32>::model::lib::Record::read";
const BOOLEAN_METHOD: &str = "protocol::lib::ReadAs::<bool>::model::lib::Record::read";

#[test]
fn foreign_trait_and_type_can_be_implemented_by_either_adapter_alone() {
    let root = fixture_root();
    for (_, entry) in [ADAPTER_A, ADAPTER_B] {
        let result = verify(&root, entry, &[PROTOCOL, MODEL], &["--clean"]);
        assert_eq!(result["status"], "VERIFIED", "{result:#}");
        assert_eq!(result["diagnostics"], json!([]));
        assert_eq!(verification_rows(&result, INTEGER_METHOD).count(), 1);
    }
}

#[test]
fn aliases_and_reexports_preserve_the_conflict_and_its_origins() {
    let root = fixture_root();
    let packages = [PROTOCOL, MODEL, ADAPTER_A, ADAPTER_B];
    let result = verify(&root, APP, &packages, &["--clean"]);
    assert_eq!(result["status"], "REJECTED", "{result:#}");
    let error = conflict(&result);
    assert!(error["message"].as_str().unwrap().contains("adapter_b"));
    assert!(
        error["related"][0]["message"]
            .as_str()
            .unwrap()
            .contains("adapter_a")
    );
    assert_eq!(error["coherence"]["trait_path"], "protocol::lib::ReadAs");
    assert_eq!(error["coherence"]["trait_arguments"], json!(["i32"]));
    assert_eq!(error["coherence"]["receiver"], "model::lib::Record");
    let origins = error["coherence"]["implementations"].as_array().unwrap();
    assert_eq!(origins.len(), 2, "{error:#}");
    for (origin, (package, file, line)) in origins
        .iter()
        .zip([("adapter_a", ADAPTER_A.1, 6), ("adapter_b", ADAPTER_B.1, 4)])
    {
        assert_eq!(origin["package"], package);
        assert_eq!(origin["module"], format!("{package}::lib"));
        assert!(location_ends_with(&origin["location"], file), "{origin:#}");
        assert_eq!(origin["location"]["line"], line);
        assert_eq!(origin["location"]["column"], 1);
    }
    assert!(location_ends_with(&error["location"], ADAPTER_B.1));
    assert!(location_ends_with(
        &error["related"][0]["location"],
        ADAPTER_A.1
    ));

    let reverse = [ADAPTER_B, ADAPTER_A, MODEL, PROTOCOL];
    let reordered = verify(&root, APP, &reverse, &["--clean"]);
    equivalent(&result, &reordered);
}

#[test]
fn distinct_arguments_resolve_through_diamond_and_transitive_imports() {
    let fixture = TemporaryFixture::new();
    let root = fixture.0.clone();
    fixture.write(
        ADAPTER_B.1,
        include_str!("fixtures/coherence/adapter_b/lib_bool.hue"),
    );
    let packages = [PROTOCOL, MODEL, ADAPTER_A, ADAPTER_B];
    let result = verify(&root, APP, &packages, &["--clean"]);
    assert_eq!(result["status"], "VERIFIED", "{result:#}");
    assert_eq!(verification_rows(&result, INTEGER_METHOD).count(), 1);
    assert_eq!(verification_rows(&result, BOOLEAN_METHOD).count(), 1);
    let main = verification_rows(&result, "pkg::main::main")
        .next()
        .unwrap();
    assert!(
        main["callees"]
            .as_array()
            .unwrap()
            .contains(&json!(INTEGER_METHOD))
    );
    assert!(
        main["callees"]
            .as_array()
            .unwrap()
            .contains(&json!(BOOLEAN_METHOD))
    );
    assert!(
        main["callees"]
            .as_array()
            .unwrap()
            .contains(&json!("adapter_a::lib::read_record"))
    );

    let externs = packages
        .into_iter()
        .map(|(name, entry)| (name.into(), root.join(entry)))
        .collect::<BTreeMap<_, _>>();
    let checked =
        Session::default().check_with_externs(&root.join(APP), Settings::default(), &externs);
    assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
    let import_edge = |from: &str, to: &str| {
        checked.project.dependencies.iter().any(|edge| {
            edge.kind == DependencyKind::Import
                && checked.project.qualified_module(edge.from) == from
                && checked.project.qualified_module(edge.to) == to
        })
    };
    for (from, to) in [
        ("pkg::main", "adapter_a::lib"),
        ("pkg::main", "adapter_b::lib"),
        ("adapter_a::lib", "protocol::lib"),
        ("adapter_b::lib", "protocol::lib"),
        ("adapter_a::lib", "model::lib"),
        ("adapter_b::lib", "model::lib"),
        ("adapter_b::lib", "adapter_a::lib"),
    ] {
        assert!(import_edge(from, to), "missing import edge {from} -> {to}");
    }

    let reordered = verify(
        &root,
        APP,
        &[ADAPTER_B, ADAPTER_A, MODEL, PROTOCOL],
        &["--clean"],
    );
    equivalent(&result, &reordered);
}

#[test]
fn structurally_equal_specializations_overlap_after_type_resolution() {
    let fixture = TemporaryFixture::new();
    fixture.write(
        ADAPTER_A.1,
        r#"
        use protocol::lib::ReadAs as Read;
        use model::lib::Record as Data;
        impl Read<[Option<usize>; 2]> for Data {
            fn read(&self, channel: usize) -> [Option<usize>; 2] { [None, None] }
        }
    "#,
    );
    fixture.write(
        ADAPTER_B.1,
        r#"
        use protocol::lib::ReadAs as Read;
        use model::lib as Data;
        impl Read<[Option<u64>; 2]> for Data::Record {
            fn read(&self, channel: usize) -> [Option<u64>; 2] { [None, None] }
        }
    "#,
    );
    fixture.write(APP, "fn main() {}");
    let result = verify(
        &fixture.0,
        APP,
        &[PROTOCOL, MODEL, ADAPTER_A, ADAPTER_B],
        &["--clean"],
    );
    let error = conflict(&result);
    assert_eq!(
        error["coherence"]["trait_arguments"],
        json!(["[Option<u64>; 2]"])
    );
    assert_eq!(error["coherence"]["receiver"], "model::lib::Record");
    assert_eq!(
        error["coherence"]["implementations"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn primitive_spelling_wins_over_a_conflicting_record_alias() {
    let fixture = TemporaryFixture::new();
    fixture.write(
        ADAPTER_B.1,
        r#"
        use model::lib::Record as Data;
        use model::lib::Record as i032;
        impl protocol::lib::ReadAs<i032> for Data {
            fn read(&self, channel: usize) -> i032 { 1 }
        }
    "#,
    );
    fixture.write(APP, "fn main() {}");
    let result = verify(
        &fixture.0,
        APP,
        &[PROTOCOL, MODEL, ADAPTER_A, ADAPTER_B],
        &["--clean"],
    );
    assert_eq!(
        conflict(&result)["coherence"]["trait_arguments"],
        json!(["i32"])
    );

    fixture.write(
        APP,
        r#"
        use model::lib::Record as u64;
        impl protocol::lib::ReadAs<i32> for u64 {
            fn read(&self, channel: usize) -> i32 { 1 }
        }
        fn main() {
            let value: u64 = 7;
            let reading = protocol::lib::ReadAs::<i32>::u64::read(&value, 0);
            #[assert(reading == 1)]
        }
    "#,
    );
    let selected = verify(&fixture.0, APP, &[PROTOCOL, MODEL, ADAPTER_A], &["--clean"]);
    assert_eq!(selected["status"], "VERIFIED", "{selected:#}");
    let main = verification_rows(&selected, "pkg::main::main")
        .next()
        .unwrap();
    assert_eq!(
        main["callees"],
        json!(["protocol::lib::ReadAs::<i32>::u64::read"])
    );
}

#[test]
fn overlap_origins_follow_canonical_order_across_module_traversals() {
    let fixture = TemporaryFixture::new();
    let packages = [PROTOCOL, MODEL, ADAPTER_A, ADAPTER_B];
    let implementation = r#"
        use protocol::lib::ReadAs as Read;
        use model::lib::Record as Data;
        impl Read<i32> for Data {
            fn read(&self, channel: usize) -> i32 { 1 }
        }
    "#;
    fixture.write("adapter_a/alpha.hue", implementation);
    fixture.write("adapter_a/zeta.hue", implementation);
    fixture.write(APP, "fn main() {}");
    fixture.write(ADAPTER_A.1, "use zeta;\nuse alpha;");
    let first = verify(&fixture.0, APP, &packages, &["--clean"]);
    fixture.write(ADAPTER_A.1, "use alpha;\nuse zeta;");
    let second = verify(&fixture.0, APP, &packages, &["--clean"]);

    let error = conflict(&first);
    let modules: Vec<_> = error["coherence"]["implementations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|origin| origin["module"].as_str().unwrap())
        .collect();
    assert_eq!(
        modules,
        ["adapter_a::alpha", "adapter_a::zeta", "adapter_b::lib"]
    );
    // File indices are local to a compiler run. The canonical source locations,
    // related-note order, and visible diagnostic must agree after reloading.
    let presentation = |diagnostic: &Value| {
        let mut result = diagnostic.clone();
        result.as_object_mut().unwrap().remove("span");
        for note in result["related"].as_array_mut().unwrap() {
            note.as_object_mut().unwrap().remove("span");
        }
        for origin in result["coherence"]["implementations"]
            .as_array_mut()
            .unwrap()
        {
            origin.as_object_mut().unwrap().remove("span");
        }
        result
    };
    assert_eq!(presentation(error), presentation(conflict(&second)));
}

#[test]
fn open_explicit_trait_argument_implementation_headers_report_the_supported_boundary() {
    let fixture = TemporaryFixture::new();
    fixture.write(
        ADAPTER_A.1,
        "impl<T> protocol::lib::ReadAs<T> for model::lib::Record {}",
    );
    let result = verify(&fixture.0, ADAPTER_A.1, &[PROTOCOL, MODEL], &["--clean"]);
    assert_eq!(result["status"], "REJECTED", "{result:#}");
    assert!(
        result["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|error| {
                error["message"].as_str().is_some_and(|message| {
                    message.contains("open impl needs a supported named trait without explicit type arguments")
                })
            }),
        "{result:#}"
    );
}

#[test]
fn adding_removing_and_editing_implementations_rechecks_before_using_proofs() {
    let fixture = TemporaryFixture::new();
    let app = include_str!("fixtures/coherence/app/main.hue").replace(
        "FlagRead::<bool>::SameData::read(&record, 1);",
        "let active = FlagRead::<bool>::SameData::read(&record, 1);\n    #[assert(active)]",
    );
    fixture.write(APP, &app);
    let boolean = include_str!("fixtures/coherence/adapter_b/lib_bool.hue")
        .replace("(*self).values[channel] > 0", "true");
    fixture.write(ADAPTER_B.1, &boolean);

    let cache_path = fixture.0.join("proofs.json");
    let cache = ["--proof-cache", cache_path.to_str().unwrap()];
    let packages = [PROTOCOL, MODEL, ADAPTER_A, ADAPTER_B];
    let externs = packages
        .into_iter()
        .map(|(name, entry)| (name.into(), fixture.0.join(entry)))
        .collect::<BTreeMap<_, _>>();
    let mut session = Session::default();
    let check_memory = |session: &mut Session| {
        let path = fixture.0.join(APP);
        let settings = Settings::default();
        let cached = session.check_with_externs(&path, settings, &externs);
        let clean = Session::default().check_with_externs(&path, settings, &externs);
        assert_eq!(cached.diagnostics, clean.diagnostics);
        assert_eq!(cached.functions, clean.functions);
        assert_eq!(cached.summaries, clean.summaries);
        cached
    };
    let cold = verify(&fixture.0, APP, &packages, &cache);
    assert_eq!(cold["status"], "VERIFIED", "{cold:#}");
    assert!(check_memory(&mut session).diagnostics.is_empty());
    assert_eq!(check_memory(&mut session).cache.hits, 6);
    let warm = verify(&fixture.0, APP, &packages, &cache);
    equivalent(&cold, &warm);
    assert_eq!(
        warm["verification_cache"]["persistent"]["hits"], 6,
        "{warm:#}"
    );

    fixture.write(
        ADAPTER_B.1,
        &boolean.replace("        true", "        false"),
    );
    let changed = verify(&fixture.0, APP, &packages, &cache);
    assert_eq!(changed["status"], "REJECTED", "{changed:#}");
    assert!(
        changed["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                diagnostic["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("assertion"))
            }),
        "{changed:#}"
    );
    assert_eq!(
        cache_decision(&changed, "pkg::main::unrelated"),
        "persistent_hit"
    );
    assert_ne!(
        cache_decision(&changed, "pkg::main::main"),
        "persistent_hit"
    );
    assert_ne!(cache_decision(&changed, BOOLEAN_METHOD), "persistent_hit");
    assert!(!check_memory(&mut session).diagnostics.is_empty());
    equivalent(&changed, &verify(&fixture.0, APP, &packages, &["--clean"]));

    let without_impl = boolean.split_once("impl ").unwrap().0;
    fixture.write(ADAPTER_B.1, without_impl);
    let removed = verify(&fixture.0, APP, &packages, &cache);
    assert_eq!(removed["status"], "REJECTED", "{removed:#}");
    assert!(
        removed["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                diagnostic["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("no supported concrete implementation"))
            }),
        "{removed:#}"
    );
    assert_eq!(removed["verification"], json!([]));
    assert!(check_memory(&mut session).reports.is_empty());
    equivalent(&removed, &verify(&fixture.0, APP, &packages, &["--clean"]));

    fixture.write(
        ADAPTER_B.1,
        include_str!("fixtures/coherence/adapter_b/lib.hue"),
    );
    let added_conflict = verify(&fixture.0, APP, &packages, &cache);
    assert_eq!(added_conflict["status"], "REJECTED", "{added_conflict:#}");
    assert_eq!(
        conflict(&added_conflict)["coherence"]["implementations"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(added_conflict["verification"], json!([]));
    assert!(check_memory(&mut session).reports.is_empty());
    equivalent(
        &added_conflict,
        &verify(&fixture.0, APP, &packages, &["--clean"]),
    );

    fixture.write(ADAPTER_B.1, &boolean);
    let restored = verify(&fixture.0, APP, &packages, &cache);
    assert_eq!(restored["status"], "VERIFIED", "{restored:#}");
    assert!(check_memory(&mut session).diagnostics.is_empty());
    equivalent(&restored, &verify(&fixture.0, APP, &packages, &["--clean"]));
}

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/coherence")
}

fn verify(root: &Path, entry: &str, packages: &[(&str, &str)], flags: &[&str]) -> Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hue"));
    command
        .args(["verify", "--json", "--cache-explain"])
        .arg(root.join(entry));
    for (name, package) in packages {
        command
            .arg("--extern")
            .arg(format!("{name}={}", root.join(package).display()));
    }
    let output = command.args(flags).output().unwrap();
    assert!(
        matches!(output.status.code(), Some(0 | 1)),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stdout)))
}

fn conflict(result: &Value) -> &Value {
    let errors = result["diagnostics"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "{result:#}");
    assert_eq!(errors[0]["code"], "HUE-R009", "{result:#}");
    assert!(
        errors[0]["message"]
            .as_str()
            .unwrap()
            .contains("overlapping implementation")
    );
    &errors[0]
}

fn equivalent(left: &Value, right: &Value) {
    for field in [
        "status",
        "diagnostics",
        "verification",
        "verification_layers",
    ] {
        assert_eq!(left[field], right[field], "mismatched {field}");
    }
}

fn verification_rows<'a>(result: &'a Value, name: &'a str) -> impl Iterator<Item = &'a Value> {
    result["verification"]
        .as_array()
        .unwrap()
        .iter()
        .filter(move |row| row["function"] == name)
}

fn cache_decision<'a>(result: &'a Value, name: &str) -> &'a Value {
    let row = result["verification_cache"]["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["function"] == name)
        .unwrap_or_else(|| panic!("missing cache decision for {name}: {result:#}"));
    &row["decision"]
}

fn location_ends_with(location: &Value, path: &str) -> bool {
    location["path"]
        .as_str()
        .is_some_and(|actual| Path::new(actual).ends_with(path))
}

struct TemporaryFixture(PathBuf);

impl TemporaryFixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("hue-coherence-{}-{id}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let existing = fixture_root();
        for path in [APP, PROTOCOL.1, MODEL.1, ADAPTER_A.1, ADAPTER_B.1] {
            let target = root.join(path);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::copy(existing.join(path), target).unwrap();
        }
        Self(root)
    }

    fn write(&self, path: &str, source: &str) {
        fs::write(self.0.join(path), source).unwrap();
    }
}

impl Drop for TemporaryFixture {
    fn drop(&mut self) {
        for path in [
            APP,
            PROTOCOL.1,
            MODEL.1,
            ADAPTER_A.1,
            ADAPTER_B.1,
            "adapter_a/alpha.hue",
            "adapter_a/zeta.hue",
            "proofs.json",
        ] {
            let _ = fs::remove_file(self.0.join(path));
        }
        for directory in ["app", "protocol", "model", "adapter_a", "adapter_b"] {
            let _ = fs::remove_dir(self.0.join(directory));
        }
        let _ = fs::remove_dir(&self.0);
    }
}
