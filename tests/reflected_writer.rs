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
            let count = #std::syntax::field_count[Packet];
            #[assert(count == 1)]
            let packet = Packet { a: 10 };
            let mut words = [0];
            encode(packet, &mut words);
        }
    "#,
    );
    let model =
        "use std::syntax::Serialize; #[Serialize(encode)] pub struct Packet { pub a: i32, }";
    fixture.write("model.hue", model);
    let mut session = Session::default();
    let path = fixture.0.join("main.hue");
    let settings = Settings::default();
    let checked = session.check(&path, settings);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let warm = session.check(&path, settings);
    assert_eq!(warm.cache.hits, checked.functions.len());
    fixture.write("model.hue", &model.replace("pub a: i32", "pub a: bool"));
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
            let count = #std::syntax::field_count[model::Packet];
            let signed_word = #std::syntax::field_is_i32[model::Packet, 0];
            #[assert(count == 1 && signed_word)]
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
        #[Getter(get)]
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

// Included example files may have CRLF on Windows even when their Git
// blobs and this Rust source use LF. A negative test must actually mutate
// its intended syntax, rather than silently rechecking the valid fixture.
fn replace_once(source:&str, needle:&str, replacement:&str)->String {
    let source=source.replace("\r\n","\n");
    let needle=needle.replace("\r\n","\n");
    let replacement=replacement.replace("\r\n","\n");
    assert_eq!(source.matches(needle.as_str()).count(),1,"fixture mutation must match exactly once: {needle}");
    let changed=source.replacen(needle.as_str(),replacement.as_str(),1);
    assert_ne!(changed,source,"fixture mutation must change its source");
    changed
}

const DECL_LIST: &str = include_str!("../examples/attribute_functions/main.hue");

#[test]
fn argumentless_record_attribute_generates_verified_function_list() {
    let fixture = Fixture::new();
    fixture.write("main.hue", DECL_LIST);
    let path = fixture.0.join("main.hue");
    let mut session = Session::default();
    let checked = session.check(&path, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let (ok, report) = query(&path, "script_step");
    assert!(ok, "{report}");
    assert_eq!(report["item"]["summary"]["status"], "VERIFIED");
    let (ok, report) = query(&path, "script_value");
    assert!(ok, "{report}");
    assert_eq!(report["item"]["summary"]["status"], "VERIFIED");
    // A layout/field-name edit must invalidate generated code coherently.
    fixture.write("main.hue", &DECL_LIST.replace("points", "total"));
    let changed = session.check(&path, Settings::default());
    assert!(changed.diagnostics.is_empty(), "{:#?}", changed.diagnostics);
    let cold = Session::one_shot().check(&path, Settings::default());
    assert_eq!(cold.diagnostics, changed.diagnostics);
}

#[test]
fn argumentless_record_attribute_rejects_bad_args_and_generated_invalid_code() {
    for (source, expected) in [
        (replace_once(DECL_LIST,"#[Bind]","#[Bind(unexpected)]"), "takes no arguments"),
        (replace_once(DECL_LIST,"state.$(first)","let values = [1]; values[2]"), "HUE-M001"),
        (replace_once(DECL_LIST,"pub fn script_value(state: $(state)) -> i32 {\n            state.$(first)\n        }","trusted ffi fn foreign() -> i32 effects: [];"), "expected declaration"),
    ] {
        let fixture = Fixture::new();
        fixture.write("main.hue", &source);
        let checked = Session::one_shot().check(&fixture.0.join("main.hue"), Settings::default());
        assert!(!checked.diagnostics.is_empty(), "{source}");
        assert!(checked.diagnostics.iter().any(|d| d.code == expected || d.message.contains(expected)), "{:#?}", checked.diagnostics);
    }
}

#[test]
#[ignore = "requires packaged candidate Hue or Unix host C toolchain"]
fn generated_function_list_executes_in_both_backends() {
    let fixture = Fixture::new();
    fixture.write("main.hue", DECL_LIST);
    let cli = std::env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let verified = Command::new(&cli).current_dir(&fixture.0)
        .args(["verify", "main.hue", "--deny-trust", "--deny-unchecked"])
        .output().unwrap();
    assert!(verified.status.success(), "{:?}", verified);
    for backend in ["c", "cranelift"] {
        for profile in [None, Some("--release")] {
            let mut cmd = Command::new(&cli);
            cmd.current_dir(&fixture.0)
                .args(["build", "main.hue", "--backend", backend, "--out", "app.exe", "--deny-trusted-c"]);
            if let Some(profile) = profile { cmd.arg(profile); }
            let output = cmd.output().unwrap();
            assert!(output.status.success(), "{:?}", output);
            assert!(Command::new(fixture.0.join("app.exe")).status().unwrap().success());
        }
    }
}

const MARKER_MODULE: &str = r#"
use std::syntax::*;
pub macro fn State(item: StructSyntax) -> DeclListSyntax { quote {} }
pub macro fn Lifecycle(item: FunctionSyntax) -> DeclListSyntax { quote {} }
pub macro fn Method(item: FunctionSyntax) -> DeclListSyntax { return quote {}; }
"#;

const MARKER_SCRIPT: &str = r#"
use api::lib::{State, Lifecycle, Method};
#[State]
struct Counter { points: i32, }
#[Lifecycle]
fn start(state: Counter) -> Counter { state }
#[Method]
fn score(state: Counter) -> i32 { state.points }
fn main() -> i32 { if score(start(Counter { points: 41 })) == 41 { 0 } else { 1 } }
"#;

#[test]
fn imported_typed_markers_are_visible_to_tools_without_runtime_glue() {
    let p = Fixture::new();
    // Separate package directory avoids identical source root collisions.
    fs::create_dir(p.0.join("bindings")).unwrap();
    fs::write(p.0.join("bindings/lib.hue"), MARKER_MODULE).unwrap();
    p.write("main.hue", MARKER_SCRIPT);
    let external = format!("api={}", p.0.join("bindings/lib.hue").display());
    let query = |name: &str| {
        let result = Command::new(env!("CARGO_BIN_EXE_hue"))
            .args(["query", "main.hue", &format!("pkg::main::{name}"), "--extern", &external])
            .current_dir(&p.0).output().unwrap();
        let json: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert!(result.status.success(), "{json}");
        json
    };
    for (name, marker) in [("Counter", "State"), ("start", "Lifecycle"), ("score", "Method")] {
        let json = query(name);
        let markers = json["item"]["markers"].as_array().unwrap();
        assert_eq!(markers.len(), 1, "{json}");
        assert_eq!(markers[0]["name"], format!("api::lib::{marker}"));
        assert!(markers[0]["definition"]["path"].as_str().unwrap().ends_with("lib.hue"), "{json}");
        assert!(markers[0]["location"]["path"].as_str().unwrap().ends_with("main.hue"), "{json}");
    }
    let json = query("main");
    assert_eq!(json["item"]["markers"], serde_json::json!([]));
    p.write("main.hue", &replace_once(MARKER_SCRIPT,"#[Method]",""));
    let json = query("score");
    assert_eq!(json["item"]["markers"], serde_json::json!([]));
    let remaining=query("start");
    assert_eq!(remaining["item"]["markers"].as_array().unwrap().len(),1);
    assert_eq!(remaining["item"]["markers"][0]["name"],"api::lib::Lifecycle");
}

#[test]
fn typed_markers_reject_wrong_target_arguments_duplicates_and_invalid_bodies() {
    let p = Fixture::new();
    fs::create_dir(p.0.join("bindings")).unwrap();
    let external = format!("api={}", p.0.join("bindings/lib.hue").display());
    for (script, api, code, expected) in [
        (replace_once(MARKER_SCRIPT,"#[State]","#[Lifecycle]"), MARKER_MODULE.to_owned(), "HUE-X014","wrong declaration kind"),
        (replace_once(MARKER_SCRIPT,"#[Lifecycle]","#[State]"), MARKER_MODULE.to_owned(), "HUE-X014","wrong declaration kind"),
        (replace_once(MARKER_SCRIPT,"#[State]","#[State(bad)]"), MARKER_MODULE.to_owned(), "HUE-X014","takes no arguments"),
        (replace_once(MARKER_SCRIPT,"#[Method]","#[Method]\n#[Method]"), MARKER_MODULE.to_owned(), "HUE-X014","duplicate declaration marker"),
        (MARKER_SCRIPT.to_owned(), replace_once(MARKER_MODULE,"return quote {};","return quote { fn bogus() -> i32 { 1 } };"), "HUE-X007","requires the staged syntax evaluator"),
    ] {
        fs::write(p.0.join("bindings/lib.hue"), api).unwrap();
        p.write("main.hue", &script);
        let result = Command::new(env!("CARGO_BIN_EXE_hue"))
            .args(["verify", "main.hue", "--json", "--extern", &external])
            .current_dir(&p.0).output().unwrap();
        assert!(!result.status.success(), "{}", String::from_utf8_lossy(&result.stdout));
        let json: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert!(json["diagnostics"].as_array().unwrap().iter().any(|d|
            d["code"].as_str()==Some(code)&&d["message"].as_str().is_some_and(|m|m.contains(expected))),"{json}");
    }

    // Old macro-like declaration marker spelling is intentionally rejected,
    // with the modern directive form in the diagnostic, not silently applied.
    fs::write(p.0.join("bindings/lib.hue"),MARKER_MODULE).unwrap();
    p.write("main.hue",&replace_once(MARKER_SCRIPT,"#[Lifecycle]","#Lifecycle[]"));
    let result=Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["verify","main.hue","--json","--extern",&external]).current_dir(&p.0).output().unwrap();
    assert!(!result.status.success());
    let json:Value=serde_json::from_slice(&result.stdout).unwrap();
    assert!(json["diagnostics"].as_array().unwrap().iter().any(|d|
        d["code"]=="HUE-P001"&&d["message"].as_str().is_some_and(|m|m.contains("not a macro invocation"))
        &&d["help"].as_array().is_some_and(|lines|lines.iter().any(|h|h.as_str().is_some_and(|s|s.contains("Write #[Lifecycle] instead"))))),"{json}");
}

#[test]
#[ignore = "requires packaged candidate Hue or Unix host C toolchain"]
fn external_declaration_markers_execute_without_generated_runtime_code() {
    let p = Fixture::new();
    fs::create_dir(p.0.join("bindings")).unwrap();
    fs::write(p.0.join("bindings/lib.hue"), MARKER_MODULE).unwrap();
    p.write("main.hue", &MARKER_SCRIPT.replace("use api::lib::{State, Lifecycle, Method};", "use api::*;"));
    let external = format!("api={}", p.0.join("bindings/lib.hue").display());
    let cli = std::env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let verified = Command::new(&cli).current_dir(&p.0)
        .args(["verify", "main.hue", "--extern", &external, "--deny-trust", "--deny-unchecked"])
        .output().unwrap();
    assert!(verified.status.success(), "{verified:?}");
    for backend in ["c", "cranelift"] {
        for profile in [None, Some("--release")] {
            let mut cmd = Command::new(&cli);
            cmd.current_dir(&p.0)
                .args(["build", "main.hue", "--extern", &external, "--backend", backend, "--out", "app.exe", "--deny-trusted-c"]);
            if let Some(profile) = profile { cmd.arg(profile); }
            let output = cmd.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(Command::new(p.0.join("app.exe")).status().unwrap().success());
        }
    }
}

#[test]
fn direct_package_entry_exports_support_short_paths_and_globs() {
    let p = Fixture::new();
    fs::create_dir(p.0.join("bindings")).unwrap();
    let api = format!("{MARKER_MODULE}\npub fn answer()->i32 {{ 42 }}\nfn hidden()->i32 {{ 7 }}");
    fs::write(p.0.join("bindings/lib.hue"), &api).unwrap();
    let external = format!("api={}", p.0.join("bindings/lib.hue").display());
    let check = |source: &str, success: bool| -> Value {
        p.write("main.hue", source);
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .args(["verify", "main.hue", "--json", "--extern", &external])
            .current_dir(&p.0).output().unwrap();
        let json: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.success(), success, "{json}");
        json
    };
    for prefix in ["use api::*;", "use dep::api::*;", "use api::{State, Lifecycle, Method};"] {
        let script = MARKER_SCRIPT.replace("use api::lib::{State, Lifecycle, Method};", prefix);
        check(&script, true);
    }
    check("use api::answer; fn main()->i32 { answer() }", true);
    check("fn main()->i32 { api::answer() }", true);
    check("use dep::api::answer; fn main()->i32 { answer() }", true);
    check("use api::*; fn main()->i32 { answer() }", true);
    check("use api::lib::answer; fn main()->i32 { answer() }", true);
    let denied = check("use api::*; fn main()->i32 { hidden() }", false);
    assert!(denied["diagnostics"].to_string().contains("hidden"), "{denied}");
    let denied = check("use api::hidden; fn main()->i32 { hidden() }", false);
    assert!(denied["diagnostics"].to_string().contains("hidden"), "{denied}");
    let duplicate = check("use api::*; fn answer()->i32 { 1 } fn main()->i32 { answer() }", false);
    assert!(duplicate["diagnostics"].to_string().contains("answer"), "{duplicate}");
    // Package root does not recursively pull unrelated modules/private names.
    fs::write(p.0.join("bindings/extra.hue"), "pub fn unrelated()->i32 { 9 }").unwrap();
    let denied = check("use api::*; fn main()->i32 { unrelated() }", false);
    assert!(denied["diagnostics"].to_string().contains("unrelated"), "{denied}");
}

const GENERATED_BEHAVIOR: &str = include_str!("../examples/generated_behavior/main.hue");

#[test]
fn declaration_list_macro_generates_type_trait_and_implementations() {
    let p = Fixture::new();
    p.write("main.hue", GENERATED_BEHAVIOR);
    let path = p.0.join("main.hue");
    let checked = Session::one_shot().check(&path, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let (ok, item) = query(&path, "ScriptObject");
    assert!(ok, "{item}");
    assert_eq!(item["item"]["kind"], "record");
}

#[test]
fn generated_behavior_cannot_bypass_coherence_or_verification() {
    for (source, expected) in [
        (GENERATED_BEHAVIOR.replace("start(ctx);", "let a = [0]; let b = a[1];"), "HUE-M001"),
        (GENERATED_BEHAVIOR.replace("fn main() -> i32 {", "impl ScriptLifecycle for ScriptObject { fn on_init(self, ctx: &mut CounterState) {} }\nfn main() -> i32 {"), "overlap"),
        (GENERATED_BEHAVIOR.replace("struct ScriptObject { unused: u8 }", "use std::syntax::*; struct ScriptObject { unused: u8 }"), "expected declaration"),
    ] {
        let p = Fixture::new();
        p.write("main.hue", &source);
        let checked = Session::one_shot().check(&p.0.join("main.hue"), Settings::default());
        assert!(!checked.diagnostics.is_empty(), "{source}");
        assert!(checked.diagnostics.iter().any(|d| d.code == expected || d.message.to_lowercase().contains(expected)), "{:#?}", checked.diagnostics);
    }
}

#[test]
#[ignore = "requires packaged candidate Hue or Unix host C toolchain"]
fn macro_generated_behavior_runs_on_both_native_backends() {
    let p = Fixture::new();
    p.write("main.hue", GENERATED_BEHAVIOR);
    let cli = std::env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let verified = Command::new(&cli).current_dir(&p.0)
        .args(["verify", "main.hue", "--deny-trust", "--deny-unchecked"])
        .output().unwrap();
    assert!(verified.status.success(), "{verified:?}");
    for backend in ["c", "cranelift"] {
        for profile in [None, Some("--release")] {
            let mut command = Command::new(&cli);
            command.current_dir(&p.0).args(["build", "main.hue", "--backend", backend, "--out", "app.exe", "--deny-trusted-c"]);
            if let Some(profile) = profile { command.arg(profile); }
            let output = command.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(Command::new(p.0.join("app.exe")).status().unwrap().success());
        }
    }
}

const FIELD_DEFAULTS: &str = include_str!("../examples/field_defaults/main.hue");

#[test]
fn typed_field_defaults_generate_verified_constructor_with_source_metadata() {
    let p = Fixture::new();
    p.write("main.hue", FIELD_DEFAULTS);
    let path = p.0.join("main.hue");
    let mut session = Session::default();
    let checked = session.check(&path, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let (ok, details) = query(&path, "Counter");
    assert!(ok, "{details}");
    assert_eq!(details["item"]["fields"][0]["default"], "5");
    assert_eq!(details["item"]["fields"][1]["default"], "2 + 7");
    assert_eq!(details["item"]["fields"][2]["default"], Value::Null);
    let (ok, details) = query(&path, "default_Counter");
    assert!(ok, "{details}");
    assert_eq!(details["item"]["summary"]["status"], "VERIFIED");
    p.write("main.hue", &FIELD_DEFAULTS.replace("#[default(5)]", "#[default(false)]"));
    let changed = session.check(&path, Settings::default());
    assert!(!changed.diagnostics.is_empty(), "bad default must reject even warm");
    assert_eq!(changed.diagnostics, Session::one_shot().check(&path, Settings::default()).diagnostics);
}

#[test]
fn invalid_or_unconsumed_defaults_cannot_be_silently_ignored() {
    for (source, code, expected) in [
        (replace_once(FIELD_DEFAULTS,"#[Defaults]",""),"HUE-X014","requires a verified default_constructor"),
        (replace_once(FIELD_DEFAULTS,"#[default(5)]","#[default(5)]\n#[default(6)]"),"HUE-P001","only one #[default(...)] setting"),
        (replace_once(FIELD_DEFAULTS,"#[default([1, 2])]",""),"HUE-X014","field needs an explicit #[default(...)] expression"),
        (replace_once(FIELD_DEFAULTS,"#[default(5)]","#[default(false)]"),"HUE-T004","expected i32, found bool"),
    ] {
        let p = Fixture::new();
        p.write("main.hue", &source);
        let checked = Session::one_shot().check(&p.0.join("main.hue"), Settings::default());
        assert!(!checked.diagnostics.is_empty(), "{source}");
        assert!(checked.diagnostics.iter().any(|d| d.code==code&&d.message.contains(expected)), "{:#?}", checked.diagnostics);
    }
}

#[test]
fn external_state_macro_generates_defaults_and_retains_marker_identity() {
    let p = Fixture::new();
    fs::create_dir(p.0.join("bindings")).unwrap();
    fs::write(p.0.join("bindings/lib.hue"), r#"
        use std::syntax::*;
        pub macro fn State(item: StructSyntax) -> DeclListSyntax {
            std::syntax::default_constructor(item)
        }
    "#).unwrap();
    p.write("main.hue", &FIELD_DEFAULTS.replace("use std::syntax::Defaults;", "use api::*;").replace("#[Defaults]", "#[State]"));
    let external = format!("api={}", p.0.join("bindings/lib.hue").display());
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["query", "main.hue", "Counter", "--extern", &external])
        .current_dir(&p.0).output().unwrap();
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{json}");
    assert_eq!(json["item"]["markers"][0]["name"], "api::lib::State");
    assert_eq!(json["item"]["fields"][0]["default"], "5");
}

#[test]
#[ignore = "requires packaged candidate Hue or Unix host C toolchain"]
fn field_default_constructor_runs_on_both_native_backends() {
    let p = Fixture::new();
    p.write("main.hue", FIELD_DEFAULTS);
    let cli = std::env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let verified = Command::new(&cli).current_dir(&p.0)
        .args(["verify", "main.hue", "--deny-trust", "--deny-unchecked"])
        .output().unwrap();
    assert!(verified.status.success(), "{verified:?}");
    for backend in ["c", "cranelift"] {
        for profile in [None, Some("--release")] {
            let mut command = Command::new(&cli);
            command.current_dir(&p.0).args(["build", "main.hue", "--backend", backend, "--out", "app.exe", "--deny-trusted-c"]);
            if let Some(profile) = profile { command.arg(profile); }
            let output = command.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(Command::new(p.0.join("app.exe")).status().unwrap().success());
        }
    }
}

const RECORD_CREPR: &str = include_str!("../examples/record_crepr/main.hue");

#[test]
fn generated_scalar_c_representation_uses_distinct_verified_mirror() {
    let p = Fixture::new();
    p.write("main.hue", RECORD_CREPR);
    let checked = Session::one_shot().check(&p.0.join("main.hue"), Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let (ok, state) = query(p.0.join("main.hue"), "Counter");
    assert!(ok, "{state}");
    assert_eq!(state["item"]["c_layout"], Value::Null);
    assert_eq!(state["item"]["fields"][2]["type"], "bool");
    let (ok, mirror) = query(p.0.join("main.hue"), "Native_Counter");
    assert!(ok, "{mirror}");
    assert!(!mirror["item"]["c_layout"].is_null(), "{mirror}");
    assert_eq!(mirror["item"]["fields"][2]["type"], "u8", "{mirror}");
}

#[test]
fn scalar_c_repr_generator_refuses_non_scalar_or_invariant_records() {
    for (source, expected) in [
        (replace_once(RECORD_CREPR,"#[default(7)]\n    points: i32","#[default([7])]\n    points: [i32; 1]"),"c_repr_record currently supports integer, float and bool fields only"),
        (replace_once(RECORD_CREPR,"#[NativeState]","#[NativeState]\n#[invariant(points >= 0)]"),"c_repr_record requires a record without invariants"),
    ] {
        let p = Fixture::new();
        p.write("main.hue", &source);
        let checked = Session::one_shot().check(&p.0.join("main.hue"), Settings::default());
        assert!(!checked.diagnostics.is_empty(), "{source}");
        assert!(checked.diagnostics.iter().any(|d|d.code=="HUE-X014"&&d.message.contains(expected)), "{:#?}", checked.diagnostics);
    }
}

#[test]
fn external_macro_can_compose_defaults_and_native_representation() {
    let p = Fixture::new();
    fs::create_dir(p.0.join("bindings")).unwrap();
    fs::write(p.0.join("bindings/lib.hue"), r#"
        use std::syntax::*;
        pub macro fn NativeState(item: StructSyntax) -> DeclListSyntax {
            std::syntax::concat_declarations(
              std::syntax::default_constructor(item), std::syntax::c_repr_record(item))
        }
    "#).unwrap();
    let source = replace_once(RECORD_CREPR,r#"use std::syntax::*;
use std::ffi::CRepr;

macro fn NativeState(item: StructSyntax) -> DeclListSyntax {
    std::syntax::concat_declarations(
        std::syntax::default_constructor(item),
        std::syntax::c_repr_record(item)
    )
}"#, "use api::NativeState; use std::ffi::CRepr;");
    p.write("main.hue", &source);
    let external = format!("api={}", p.0.join("bindings/lib.hue").display());
    let result = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["query", "main.hue", "Counter", "--extern", &external])
        .current_dir(&p.0).output().unwrap();
    let json: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(result.status.success(), "{json}");
    let markers=json["item"]["markers"].as_array().unwrap();
    assert_eq!(markers.len(),1);
    assert_eq!(markers[0]["name"], "api::lib::NativeState");
    assert!(markers[0]["definition"]["path"].as_str().is_some_and(|path|std::path::Path::new(path).ends_with("bindings/lib.hue")));
    assert!(markers[0]["location"]["path"].as_str().is_some_and(|path|std::path::Path::new(path).ends_with("main.hue")));
    assert_eq!(json["item"]["c_layout"], Value::Null);
    let mirror=Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["query","main.hue","Native_Counter","--extern",&external])
        .current_dir(&p.0).output().unwrap();
    assert!(mirror.status.success(),"{}",String::from_utf8_lossy(&mirror.stderr));
    let mirror:Value=serde_json::from_slice(&mirror.stdout).unwrap();
    assert_eq!(mirror["item"]["c_layout"],serde_json::json!({"size":24,"align":8,"offsets":[0,8,16,20]}));
}

#[test]
#[ignore = "requires packaged candidate Hue and a host C toolchain"]
fn generated_c_repr_native_and_external_c_oracle() {
    let p = Fixture::new();
    p.write("main.hue", RECORD_CREPR);
    let cli = std::env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let verified = Command::new(&cli).current_dir(&p.0)
        .args(["verify", "main.hue", "--deny-trust", "--deny-unchecked"])
        .output().unwrap();
    assert!(verified.status.success(), "{verified:?}");
    for backend in ["c", "cranelift"] {
        for profile in [None, Some("--release")] {
            let mut command = Command::new(&cli);
            command.current_dir(&p.0).args(["build", "main.hue", "--backend", backend, "--out", "app.exe", "--deny-trusted-c"]);
            if let Some(profile) = profile { command.arg(profile); }
            let output = command.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(Command::new(p.0.join("app.exe")).status().unwrap().success());
        }
    }
    let library = RECORD_CREPR.split_once("fn main() -> i32").unwrap().0;
    p.write("library.hue", library);
    let archive = if cfg!(windows) { "state.lib" } else { "state.a" };
    let built = Command::new(&cli).current_dir(&p.0)
        .args(["lib", "build", "library.hue", "--kind", "static", "--out", archive])
        .output().unwrap();
    assert!(built.status.success(), "{built:?}");
    p.write("oracle.c", include_str!("../examples/record_crepr/oracle.c"));
    let mut compiler = if cfg!(windows) {
        let mut command = Command::new(cli.parent().unwrap().join("libexec/llvm-mingw/bin/clang.exe"));
        command.arg("--target=x86_64-w64-windows-gnu");
        command
    } else { Command::new("cc") };
    let output = compiler.current_dir(&p.0).args(["-std=c11", "oracle.c", archive, "-o", "oracle.exe"]).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(Command::new(p.0.join("oracle.exe")).status().unwrap().success());
}

const DECLARATION_BLOCK: &str = r#"
use std::syntax::*;
macro fn Generate(body: DeclListSyntax) -> DeclListSyntax {
    quote { $(body) fn extra() -> i32 { 2 } }
}
#Generate[{
    struct Counter { points: i32 }
    fn base() -> i32 { 40 }
}]
fn main() -> i32 { if base() + extra() == 42 { 0 } else { 1 } }
"#;

#[test]
fn standalone_declaration_macro_expands_and_checks() {
    let p = Fixture::new();
    p.write("main.hue", DECLARATION_BLOCK);
    let checked = Session::one_shot().check(&p.0.join("main.hue"), Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let (ok, value) = query(p.0.join("main.hue"), "extra");
    assert!(ok, "{value}");
}

const BLOCK_API: &str = r#"
use std::syntax::*;
pub macro fn StateRecord(item: StructSyntax) -> DeclListSyntax {
    std::syntax::concat_declarations(std::syntax::default_constructor(item), std::syntax::c_repr_record(item))
}
pub macro fn State(block: DeclListSyntax) -> DeclListSyntax {
    std::syntax::annotate_record(block.single_struct(), pkg::lib::StateRecord)
}
"#;

const BLOCK_APP: &str = r#"
use api::*;
#State[{
    pub struct Counter {
        #[default(5)]
        points: i32,
    }
}]
fn main() -> i32 {
    let c = default_Counter();
    if c.points == 5 { 0 } else { 1 }
}
"#;

#[test]
fn external_declaration_block_composes_state_generators() {
    let p = Fixture::new();
    fs::create_dir(p.0.join("bindings")).unwrap();
    p.write("bindings/lib.hue", BLOCK_API);
    p.write("main.hue", BLOCK_APP);
    let external = format!("api={}", p.0.join("bindings/lib.hue").display());
    for name in ["Counter", "Native_Counter", "default_Counter"] {
        let result = Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&p.0)
            .args(["query", "main.hue", name, "--extern", &external]).output().unwrap();
        let json: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert!(result.status.success(), "{json}");
        if name == "Counter" {
            assert_eq!(json["item"]["markers"][0]["name"], "api::lib::StateRecord");
            assert_eq!(json["item"]["c_layout"], Value::Null);
        }
    }
}

#[test]
fn declaration_blocks_reject_invalid_input_and_signature() {
    for source in [
        DECLARATION_BLOCK.replace("struct Counter { points: i32 }", "use std::ffi::*;"),
        DECLARATION_BLOCK.replace("struct Counter { points: i32 }", "let x = 41;"),
        DECLARATION_BLOCK.replace("body: DeclListSyntax", "body: StructSyntax"),
        DECLARATION_BLOCK.replace("quote { $(body) fn extra() -> i32 { 2 } }", "quote { $(body) use std::ffi::*; }"),
    ] {
        let p = Fixture::new();
        p.write("main.hue", &source);
        let checked = Session::one_shot().check(&p.0.join("main.hue"), Settings::default());
        assert!(!checked.diagnostics.is_empty(), "{source}");
    }
}

const METHOD_BLOCK_API: &str = r#"
use std::syntax::*;
pub struct Context { pub value: i32 }
pub trait LifecycleTrait {
    pub fn on_init(self, ctx: &mut Context);
}
pub macro fn Lifecycle(block: DeclListSyntax) -> DeclListSyntax {
    std::syntax::trait_methods(block, pkg::lib::LifecycleTrait, "ScriptObject")
}
pub macro fn Methods(block: DeclListSyntax) -> DeclListSyntax {
    std::syntax::inherent_methods(block, "ScriptObject")
}
"#;
const METHOD_BLOCK_APP: &str = r#"
use api::*;
struct ScriptObject { unused: u8 }
#Lifecycle[{
    fn on_init(ctx: &mut Context) {
        self.refresh(ctx);
    }
}]
#Methods[{
    fn refresh(ctx: &mut Context) { (*ctx).value = 42; }
    pub fn score(ctx: &Context) -> i32 { (*ctx).value }
}]
fn main() -> i32 {
    let script = ScriptObject { unused: 0 };
    let mut context = Context { value: 0 };
    script.on_init(&mut context);
    if script.score(&context) == 42 { 0 } else { 1 }
}
"#;

#[test]
fn method_blocks_generate_real_inherent_and_trait_implementations() {
    let p = Fixture::new();
    fs::create_dir(p.0.join("bindings")).unwrap();
    p.write("bindings/lib.hue", METHOD_BLOCK_API);
    p.write("main.hue", METHOD_BLOCK_APP);
    let external = format!("api={}", p.0.join("bindings/lib.hue").display());
    let result = Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&p.0)
        .args(["verify", "main.hue", "--json", "--extern", &external, "--deny-trust", "--deny-unchecked"]).output().unwrap();
    let json: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(result.status.success(), "{json}");
}

#[test]
fn method_blocks_reject_wrong_declarations_and_unproved_accesses() {
    let p = Fixture::new();
    fs::create_dir(p.0.join("bindings")).unwrap();
    p.write("bindings/lib.hue", METHOD_BLOCK_API);
    let external = format!("api={}", p.0.join("bindings/lib.hue").display());
    for source in [
        METHOD_BLOCK_APP.replace("fn refresh(ctx: &mut Context) { (*ctx).value = 42; }", "struct NotMethod { value: i32 }"),
        METHOD_BLOCK_APP.replace("(*ctx).value = 42;", "let data = [0]; (*ctx).value = data[1];"),
        METHOD_BLOCK_APP.replace("fn on_init(ctx: &mut Context)", "fn missing(ctx: &mut Context)"),
    ] {
        p.write("main.hue", &source);
        let result = Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&p.0)
            .args(["verify", "main.hue", "--json", "--extern", &external]).output().unwrap();
        assert!(!result.status.success(), "{source}");
    }
}

const STATIC_API: &str = r#"
use std::syntax::*;
pub trait Runtime {
    pub fn read(&self) -> i32;
}
pub struct EngineAPI { pub value: i32 }
pub struct MockAPI { pub value: i32 }
impl Runtime for EngineAPI { fn read(&self) -> i32 { (*self).value } }
impl Runtime for MockAPI { fn read(&self) -> i32 { 7 } }
pub fn runtime_read<API: Runtime>(api: &API) -> i32 { api.read() }
pub struct Context<API> { pub run: API, pub id: i32 }
pub type ScriptContext = Context<EngineAPI>;
pub trait LifecycleTrait<API> {
    pub fn on_init(self, ctx: &mut Context<API>);
}
pub macro fn Lifecycle(block: DeclListSyntax) -> DeclListSyntax {
    std::syntax::trait_methods(block, pkg::lib::LifecycleTrait, "ScriptObject", pkg::lib::EngineAPI)
}
pub macro visit {
    ($value: expr, $callback: expr) => { ($callback)($value) }
}
"#;
const STATIC_APP: &str = r#"
use api::*;
struct ScriptObject { unused: u8 }
#Lifecycle[{
    fn on_init(ctx: &mut ScriptContext) {
        let value = runtime_read(&(*ctx).run);
        #visit[ctx, (c) => { (*c).id = value; }];
    }
}]
fn main() -> i32 {
    let mock = MockAPI { value: 0 };
    let m = runtime_read(&mock);
    let script = ScriptObject { unused: 0 };
    let mut context: ScriptContext = Context { run: EngineAPI { value: 42 }, id: 0 };
    script.on_init(&mut context);
    if context.id == 42 && m == 7 { 0 } else { 1 }
}
"#;

#[test]
fn generic_trait_block_specializes_runtime_and_external_arrow_callback() {
    let p = Fixture::new();
    fs::create_dir(p.0.join("bindings")).unwrap();
    p.write("bindings/lib.hue", STATIC_API);
    p.write("main.hue", STATIC_APP);
    let external = format!("api={}", p.0.join("bindings/lib.hue").display());
    let result = Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&p.0)
        .args(["verify", "main.hue", "--json", "--extern", &external, "--deny-trust", "--deny-unchecked"]).output().unwrap();
    let json: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(result.status.success(), "{json}");
    let text = json["verification"].to_string();
    assert!(text.contains("EngineAPI") && text.contains("MockAPI"), "{text}");
}

#[test]
fn trait_builder_rejects_wrong_missing_or_private_type_argument() {
    let p = Fixture::new();
    fs::create_dir(p.0.join("bindings")).unwrap();
    p.write("main.hue", STATIC_APP);
    let external = format!("api={}", p.0.join("bindings/lib.hue").display());
    for source in [
        STATIC_API.replace(", pkg::lib::EngineAPI)", ")"),
        STATIC_API.replace("pkg::lib::EngineAPI)", "pkg::lib::MockAPI)"),
        STATIC_API.replace("pkg::lib::EngineAPI)", "pkg::lib::runtime_read)"),
        STATIC_API.replace("pub struct EngineAPI", "struct EngineAPI"),
    ] {
        p.write("bindings/lib.hue", &source);
        let result = Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&p.0)
            .args(["verify", "main.hue", "--json", "--extern", &external]).output().unwrap();
        assert!(!result.status.success(), "{source}");
    }
}

const DIRECT_STATE_API: &str = r#"
use std::syntax::*;
macro fn DefaultsOnly(item: StructSyntax) -> DeclListSyntax { std::syntax::default_constructor(item) }
macro fn State(block: DeclListSyntax) -> DeclListSyntax {
    std::syntax::annotate_record(std::syntax::c_layout_record(block.single_struct()), pkg::counter_gen::DefaultsOnly)
}
macro read_value { ($v: expr) => { current($v) } }
fn current(value: i32) -> i32 { value }
#[include_source("../res/counter.hue")]
fn main() -> i32 {
    let s=default_Counter();
    if #read_value[s.hidden] == 42 { 0 } else { 1 }
}
"#;
const SOURCE_FRAGMENT: &str = r#"
#State[{
    struct Counter {
        #[default(42)]
        hidden: i32,
    }
}]
"#;
#[test]
fn generated_source_fragment_keeps_private_state_and_actual_c_layout() {
    let p = Fixture::new();
    fs::create_dir_all(p.0.join("generated")).unwrap();
    fs::create_dir_all(p.0.join("res")).unwrap();
    p.write("generated/counter.gen.hue", DIRECT_STATE_API);
    p.write("res/counter.hue", SOURCE_FRAGMENT);
    let path = p.0.join("generated/counter.gen.hue");
    let (ok, result) = query(&path, "Counter");
    assert!(ok, "{result}");
    assert!(!result["item"]["c_layout"].is_null(), "{result}");
    assert_eq!(result["item"]["markers"][0]["name"], "pkg::counter_gen::DefaultsOnly");
    let (ok, result) = query(&path, "current");
    assert!(ok, "{result}");
}
#[test]
fn source_fragments_recheck_edits_and_report_original_file() {
    let p = Fixture::new();
    fs::create_dir_all(p.0.join("generated")).unwrap();
    fs::create_dir_all(p.0.join("res")).unwrap();
    p.write("generated/counter.gen.hue", DIRECT_STATE_API);
    p.write("res/counter.hue", SOURCE_FRAGMENT);
    let path = p.0.join("generated/counter.gen.hue");
    let mut session = Session::default();
    let ok = session.check(&path, Settings::default());
    assert!(ok.diagnostics.is_empty(), "{:#?}", ok.diagnostics);
    p.write("res/counter.hue", &SOURCE_FRAGMENT.replace("#[default(42)]", "#[default(true)]"));
    let bad = session.check(&path, Settings::default());
    let clean = Session::one_shot().check(&path, Settings::default());
    assert!(!bad.diagnostics.is_empty(), "included edit was not checked");
    assert_eq!(bad.diagnostics.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>(),
               clean.diagnostics.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>());
    let output = Command::new(env!("CARGO_BIN_EXE_hue")).args(["verify", "--json"]).arg(&path).output().unwrap();
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!output.status.success() && json.to_string().contains("counter.hue"), "{json}");
}
#[test]
fn source_fragment_cycle_missing_native_import_and_name_collision_reject() {
    let p=Fixture::new();
    fs::create_dir_all(p.0.join("generated")).unwrap();
    fs::create_dir_all(p.0.join("res")).unwrap();
    p.write("generated/counter.gen.hue", DIRECT_STATE_API);
    let path=p.0.join("generated/counter.gen.hue");
    for source in [
        "#[include_source(\"../generated/counter.gen.hue\")]",
        "#[include_source(\"missing.hue\")]",
        "use C \"unwanted.c\";",
        "#[target(freestanding)]",
    ] {
        p.write("res/counter.hue", source);
        let check=Session::one_shot().check(&path, Settings::default());
        assert!(!check.diagnostics.is_empty(), "{source}");
    }
    p.write("res/counter.hue", SOURCE_FRAGMENT);
    p.write("generated/counter_gen.hue", "fn unrelated()->i32{0}");
    let check=Session::one_shot().check(&path, Settings::default());
    assert!(!check.diagnostics.is_empty(), "ambiguous generated module accepted");
}

#[test]
fn generated_members_preserve_declared_visibility_and_origin_without_widening_access() {
    let p=Fixture::new();
    fs::create_dir(p.0.join("bindings")).unwrap();
    p.write("bindings/lib.hue", METHOD_BLOCK_API);
    p.write("main.hue", METHOD_BLOCK_APP);
    let external=format!("api={}", p.0.join("bindings/lib.hue").display());
    let output=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&p.0)
        .args(["symbols", "main.hue", "--json", "--extern", &external]).output().unwrap();
    let json: Value=serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{json}");
    let symbols=json["symbols"].as_array().unwrap();
    let find=|name:&str| symbols.iter().find(|entry| entry["name"].as_str().is_some_and(|full| full.ends_with(name))).unwrap();
    let score=find("::score");
    let helper=find("::refresh");
    assert_eq!(score["visibility"], "private");
    assert_eq!(score["declared_method_visibility"], "export");
    assert_eq!(helper["declared_method_visibility"], "private");
    assert_eq!(score["generated_by"]["name"], "api::lib::Methods");
    assert_eq!(helper["generated_by"]["name"], "api::lib::Methods");
}

#[test]
fn generated_state_alias_preserves_authored_record_identity_and_constructor() {
    let p=Fixture::new();
    let source=include_str!("../examples/generated_state_alias/main.hue");
    p.write("main.hue",source);
    let path=p.0.join("main.hue");
    let (ok, value)=query(&path,"BumperState");
    assert!(ok,"{value}");
    assert_ne!(value["item"]["c_layout"],Value::Null);
    assert_eq!(value["item"]["markers"][0]["name"], "pkg::main::StateDefaults");
    let (ok, value)=query(&path,"default_ScriptState");
    assert!(ok,"{value}");
    let mut session=Session::default();
    assert!(session.check(&path,Settings::default()).diagnostics.is_empty());
    // A script is free to keep the canonical name as well. Nothing duplicates it.
    p.write("main.hue",&source.replace("BumperState", "ScriptState"));
    let same=session.check(&path,Settings::default());
    assert!(same.diagnostics.is_empty(),"{:#?}",same.diagnostics);
    // A rename edits the actual record plus all generated references atomically.
    p.write("main.hue",&source.replace("BumperState", "PlayerState"));
    let renamed=session.check(&path,Settings::default());
    assert!(renamed.diagnostics.is_empty(),"{:#?}",renamed.diagnostics);
    let (ok, _)=query(&path,"PlayerState"); assert!(ok);
    let (ok, _)=query(&path,"BumperState"); assert!(!ok);
    for invalid in [
        source.replace("struct BumperState", "struct BumperState<T>"),
        source.replace("struct BumperState", "struct BumperState") + "\nstruct ScriptState { value:i32 }",
        source.replace("\"ScriptState\"", "\"ScriptState; fn bad() {}\""),
        source.replace("std::syntax::record_default_alias(record, \"ScriptState\")", "std::syntax::record_default_alias(record, \"Other\")"),
    ] {
        p.write("main.hue",&invalid);
        assert!(!check_fixture_source(&path).diagnostics.is_empty(),"Invalid accepted: {invalid}");
    }
}

fn check_fixture_source(path: &Path) -> hue::Check { Session::one_shot().check(path, Settings::default()) }

#[test]
fn record_alias_builders_work_in_external_declaration_macros() {
    let p=Fixture::new();
    fs::create_dir(p.0.join("bindings")).unwrap();
    let api=r#"
use std::syntax::*;
pub macro fn AliasStateDefaults(item: StructSyntax) -> DeclListSyntax { std::syntax::default_constructor(item) }
pub macro fn State(block: DeclListSyntax) -> DeclListSyntax {
    let record=block.single_struct();
    let typed=std::syntax::annotate_record(std::syntax::c_layout_record(record),pkg::lib::AliasStateDefaults);
    let alias=std::syntax::record_alias(record,"ScriptState");
    let ctor=std::syntax::record_default_alias(record,"ScriptState");
    std::syntax::concat_declarations(typed,std::syntax::concat_declarations(alias,ctor))
}
"#;
    let app=r#"
use api::*;
#State[{ struct PlayerState { #[default(37)] points:i32 } }]
fn read(s:&ScriptState)->i32 { (*s).points }
ffi export fn make_state()->ScriptState { default_ScriptState() }
fn main()->i32 { let s=default_ScriptState(); if read(&s)==37 {0} else {1} }
"#;
    p.write("bindings/lib.hue",api);
    p.write("main.hue",app);
    let external=format!("api={}",p.0.join("bindings/lib.hue").display());
    let result=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&p.0)
        .args(["verify","main.hue","--json","--extern",&external,"--deny-trust","--deny-unchecked"]).output().unwrap();
    assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stdout));
    let result=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&p.0)
        .args(["symbols","main.hue","--json","--extern",&external]).output().unwrap();
    let json:Value=serde_json::from_slice(&result.stdout).unwrap();
    assert!(result.status.success(),"{json}");
    let serialized=json.to_string(); assert!(serialized.contains("PlayerState") && serialized.contains("api::lib::AliasStateDefaults"),"{json}");
}

#[test]
fn same_name_procedural_roles_dispatch_by_invocation_in_either_order() {
    let p=Fixture::new();
    let source=include_str!("../examples/procedural_macro_roles/main.hue");
    p.write("main.hue",source);
    let path=p.0.join("main.hue");
    let (ok,value)=query(&path,"ModernState");
    assert!(ok,"{value}");
    assert_ne!(value["item"]["c_layout"],Value::Null);
    let (ok,value)=query(&path,"LegacyState");
    assert!(ok,"{value}");
    assert_eq!(value["item"]["c_layout"],Value::Null);
    let s=source.replace("\r\n","\n");
    let start=s.find("macro fn State(item:").unwrap();
    let middle=s.find("macro fn State(block:").unwrap();
    let end=s.find("#[State]").unwrap();
    let reversed=format!("{}{}{}{}",&s[..start],&s[middle..end],&s[start..middle],&s[end..]);
    p.write("main.hue",&reversed);
    assert!(check_fixture_source(&path).diagnostics.is_empty());
    let mut session=Session::default();
    assert!(session.check(&path,Settings::default()).diagnostics.is_empty());
    p.write("main.hue",&reversed.replace("block: DeclListSyntax","block: StructSyntax"));
    let warm=session.check(&path,Settings::default());
    let cold=check_fixture_source(&path);
    assert!(warm.diagnostics.iter().any(|d|d.code=="HUE-X017"),"{:#?}",warm.diagnostics);
    assert_eq!(warm.diagnostics,cold.diagnostics);
}

#[test]
fn procedural_overload_pairs_reject_ambiguous_or_fake_roles_even_if_unused() {
    let p=Fixture::new();
    let path=p.0.join("main.hue");
    for source in [
        "use std::syntax::*; macro fn State(a: StructSyntax)->DeclListSyntax { quote {} } macro fn State(b: StructSyntax)->DeclListSyntax {quote {}} fn main(){}",
        "use std::syntax::*; pub macro fn State(a: StructSyntax)->DeclListSyntax {quote {}} macro fn State(b: DeclListSyntax)->DeclListSyntax {b} fn main(){}",
        "use std::syntax::*; macro fn State(a: StructSyntax)->DeclListSyntax {quote {}} macro fn State(b: DeclListSyntax)->DeclListSyntax {b} macro fn State(c: DeclListSyntax)->DeclListSyntax {c} fn main(){}",
        "use std::syntax::DeclListSyntax; struct StructSyntax {} macro fn State(a: StructSyntax)->DeclListSyntax {quote {}} macro fn State(b: DeclListSyntax)->DeclListSyntax {b} fn main(){}",
        "use std::syntax::*; macro State { ($v:expr)=>{$v} } macro fn State(b: DeclListSyntax)->DeclListSyntax {b} fn main(){}",
        "use std::syntax::*; macro fn State(a: StructSyntax)->DeclListSyntax {quote {}} macro fn State(b: DeclListSyntax)->DeclListSyntax {b} #[State] fn broken(){} fn main(){}",
    ] {
        p.write("main.hue",source);
        let result=check_fixture_source(&path);
        assert!(!result.diagnostics.is_empty(),"Invalid pair accepted: {source}");
    }
}

#[test]
fn external_procedural_macro_roles_share_one_public_import() {
    let p=Fixture::new();
    fs::create_dir(p.0.join("bindings")).unwrap();
    let api=r#"
use std::syntax::StructSyntax as RecordSyntax;
use std::syntax::DeclListSyntax as BlockSyntax;
pub macro fn State(item: RecordSyntax)->BlockSyntax {std::syntax::default_constructor(item)}
pub macro fn State(block: BlockSyntax)->BlockSyntax {std::syntax::annotate_record(std::syntax::c_layout_record(block.single_struct()),pkg::lib::State)}
"#;
    let app=r#"
use api::State;
#[State] struct Old {#[default(40)] score:i32}
#State[{struct New {#[default(2)] bonus:i32}}]
fn main()->i32 {let a=default_Old(); let b=default_New(); if a.score==40 && b.bonus==2 {0}else{1}}
"#;
    p.write("bindings/lib.hue",api);
    p.write("main.hue",app);
    let external=format!("api={}",p.0.join("bindings/lib.hue").display());
    let result=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&p.0)
        .args(["verify","main.hue","--json","--extern",&external,"--deny-trust","--deny-unchecked"]).output().unwrap();
    assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stdout));
    p.write("bindings/hue.toml", "name=\"api\"\nentry=\"lib.hue\"\n");
    p.write("hue.toml", "name=\"app\"\nentry=\"main.hue\"\n[dependencies]\napi=\"bindings\"\n");
    let manifest=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&p.0)
        .args(["verify","--json","--deny-trust","--deny-unchecked"]).output().unwrap();
    assert!(manifest.status.success(),"{}",String::from_utf8_lossy(&manifest.stdout));
}

#[test]
fn generated_mutable_receiver_and_reviewed_native_roundtrip_preserve_effects() {
    let p=Fixture::new();
    let source=include_str!("../examples/direct_state_receiver/main.hue").replace("use C \"peer.c\";", "");
    p.write("main.hue",&source);
    let path=p.0.join("main.hue");
    let result=check_fixture_source(&path);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    let (ok,value)=query(&path,"tick"); assert!(ok,"{value}");
    assert_eq!(value["item"]["declared_method_visibility"],"export");
    for bad in [
        source.replace("\"mut\"", "\"shared\""),
        source.replace("\"mut\"", "\"not_a_mode\""),
        source.replace("let after = self.hits;", "#[assert(self.hits == 1)]; let after = self.hits;"),
        source.replace("req:[Writable(state,1),Initialized(state,1)]", ""),
        source.replace("let after = self.hits;", "#[trust(self.hits == 7,reason=\"not independent\")]; let after = self.hits;"),
    ] {
        assert_ne!(bad,source);
        p.write("main.hue",&bad);
        let invalid=check_fixture_source(&path);
        assert!(!invalid.diagnostics.is_empty(),"Invalid state boundary accepted: {bad}");
    }
}

#[test]
fn generated_trait_receiver_modes_inject_correct_reference_forms() {
    let p=Fixture::new();
    let path=p.0.join("main.hue");
    let source=r#"
use std::syntax::*;
struct State { hits:i32 }
struct EngineAPI { value:i32 }
pub trait Lifecycle<API> { pub fn init(&mut self,ctx:API); }
pub trait Inspect { pub fn get(&self)->i32; }
macro fn LifecycleBlock(block: DeclListSyntax)->DeclListSyntax {
    std::syntax::trait_methods(block,pkg::main::Lifecycle,"State","mut",pkg::main::EngineAPI)
}
macro fn InspectBlock(block: DeclListSyntax)->DeclListSyntax {
    std::syntax::trait_methods(block,pkg::main::Inspect,"State","shared")
}
#LifecycleBlock[{fn init(ctx:EngineAPI) {self.hits=ctx.value;}}]
#InspectBlock[{fn get()->i32 {self.hits}}]
fn main()->i32 {
    let mut s=State{hits:0};
    (&mut s).init(EngineAPI{value:42});
    if (&s).get()==42 {0}else{1}
}
"#;
    p.write("main.hue",source);
    let result=check_fixture_source(&path);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    p.write("main.hue",&source.replace("\"mut\"", "\"value\""));
    assert!(!check_fixture_source(&path).diagnostics.is_empty());
}
#[test]
fn record_body_macro_accepts_fields_and_named_records() {
    let p=Fixture::new();
    fs::create_dir(p.0.join("bindings")).unwrap();
    p.write("bindings/lib.hue",r#"
use std::syntax::*;
pub macro fn StateDefaults(item: StructSyntax) -> DeclListSyntax { std::syntax::default_constructor(item) }
pub macro fn State(block: RecordBodySyntax) -> DeclListSyntax {
    let record=std::syntax::record_from_body(block,"ScriptState");
    let typed=std::syntax::annotate_record(record,pkg::lib::StateDefaults);
    let alias=std::syntax::record_alias(record,"ScriptState");
    let ctor=std::syntax::record_default_alias(record,"ScriptState");
    std::syntax::concat_declarations(typed,std::syntax::concat_declarations(alias,ctor))
}
"#);
    let app=r#"
use api::*;
struct Nested { value:i32 }
#State[{ #[default(37)] pub points:i32, #[default(Nested { value:5 })] nested:Nested }]
fn main()->i32 { let s=default_ScriptState(); if s.points==37 && s.nested.value==5 {0} else {1} }
"#;
    let external=format!("api={}",p.0.join("bindings/lib.hue").display());
    for source in [app.to_string(),app.replace("#State[{ ","#State[{ struct PlayerState { ").replace("nested:Nested }]","nested:Nested } }]")] {
        p.write("main.hue",&source);
        let result=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&p.0)
            .args(["verify","main.hue","--json","--extern",&external,"--deny-trust","--deny-unchecked"]).output().unwrap();
        assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stdout));
    }
    for source in [app.replace("pub points:i32","fn injection() {}"), app.replace("nested:Nested","points:Nested"), app.replace("nested:Nested","nested:MissingType")] {
        p.write("main.hue",&source);
        let result=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&p.0)
            .args(["check","main.hue","--json","--extern",&external]).output().unwrap();
        assert!(!result.status.success(),"Accepted invalid record body: {source}");
    }
}

#[test]
fn function_attribute_and_declaration_block_roles_share_one_name() {
    let p=Fixture::new();
    let path=p.0.join("main.hue");
    let prefix="use std::syntax::{FunctionSyntax, DeclListSyntax};\n";
    let attr="pub macro fn Hook(item: FunctionSyntax)->DeclListSyntax { quote {} }\n";
    let block="pub macro fn Hook(block: DeclListSyntax)->DeclListSyntax { std::syntax::inherent_methods(block,\"ScriptObject\") }\n";
    let body=r#"
struct ScriptObject { unused:u8 }
#[Hook]
fn legacy()->i32 { 7 }
#Hook[{ fn value()->i32 { 9 } }]
fn main()->i32 { let o=ScriptObject{unused:0}; if legacy()+o.value()==16 {0}else{1} }
"#;
    for declarations in [format!("{attr}{block}"), format!("{block}{attr}")] {
        p.write("main.hue",&format!("{prefix}{declarations}{body}"));
        let report=check_fixture_source(&path);
        assert!(report.diagnostics.is_empty(),"{:#?}",report.diagnostics);
    }
    p.write("main.hue",&format!("{prefix}{attr}{attr}{body}"));
    assert!(check_fixture_source(&path).diagnostics.iter().any(|d|d.code=="HUE-X017"));
}
#[test]
fn symbols_prefix_limits_metadata_not_verification() {
    let p=Fixture::new();
    p.write("main.hue",r#"fn main()->i32 { 0 }"#);
    let run=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&p.0)
        .args(["symbols","main.hue","--json","--symbols-prefix","pkg::"]).output().unwrap();
    assert!(run.status.success(),"{}",String::from_utf8_lossy(&run.stdout));
    let json:Value=serde_json::from_slice(&run.stdout).unwrap();
    let symbols=json["symbols"].as_array().unwrap();
    assert!(!symbols.is_empty());
    assert!(symbols.iter().all(|s|s["name"].as_str().unwrap().starts_with("pkg::")));
    assert!(json["verification"].as_array().unwrap().iter().all(|v|v["function"].as_str().unwrap().starts_with("pkg::")));
    p.write("main.hue","fn main()->i32 { missing_symbol }");
    let bad=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&p.0)
        .args(["symbols","main.hue","--json","--symbols-prefix","no_match::"]).output().unwrap();
    assert!(!bad.status.success());
    let json:Value=serde_json::from_slice(&bad.stdout).unwrap();
    assert!(!json["diagnostics"].as_array().unwrap().is_empty());
}
#[test]
fn contextual_declaration_macro_uses_copy_of_first_parameter_not_shadowed_name() {
    let fixture=Fixture::new();
    let app=r#"
use std::syntax::DeclListSyntax;
struct Context { value:i32 }
struct ScriptObject { unused:u8 }
macro cadence { ($ctx:expr,$interval:expr,$body:expr) => {{
    let c=$ctx; if (*c).value==$interval {$body;} else {};
}} }
macro fn Lifecycle(block:DeclListSyntax)->DeclListSyntax {
    std::syntax::inherent_methods(std::syntax::contextual_first_argument(block,2,cadence),"ScriptObject")
}
#Lifecycle[{
    fn update(actual:&mut Context)->i32 {
        let mut result=0;
        {let actual=Context{value:2};#cadence[3,{result=42;}];};
        #cadence[actual,2,{result=9;}];
        result
    }
}]
fn main()->i32 {
    let obj=ScriptObject{unused:0};let mut actual=Context{value:3};
    if obj.update(&mut actual)==42 {0}else{1}
}
"#;
    fixture.write("main.hue",app);
    let path=fixture.0.join("main.hue");
    let result=check_fixture_source(&path);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    fixture.write("main.hue",&app.replace("fn update(actual:&mut Context)","fn update(actual:Context)"));
    let result=check_fixture_source(&path);
    assert!(!result.diagnostics.is_empty());
    fixture.write("main.hue",&app.replace("#cadence[actual,2,{result=9;}];",""));
    let result=check_fixture_source(&path);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
}

#[test]
fn contextual_typed_argument_selects_alias_and_injects_absent_parameter() {
    let fixture=Fixture::new();
    let app=r#"
use std::syntax::DeclListSyntax;
struct Runtime { value:i32 }
struct Context<T> { run:T }
type ScriptContext=Context<Runtime>;
type Alias=ScriptContext;
type Ref=&mut Alias;
struct Impostor { value:i32 }
struct ScriptObject { unused:u8 }
macro cadence { ($ctx:expr,$interval:expr,$body:expr) => {{
    let c=$ctx; if (*c).run.value==$interval {$body;} else {};
}} }
macro fn Lifecycle(block:DeclListSyntax)->DeclListSyntax {
    std::syntax::inherent_methods(std::syntax::contextual_typed_argument(block,2,ScriptContext,cadence),"ScriptObject")
}
#Lifecycle[{
    fn selected(other:Impostor, runtime:Ref)->i32 {
        let mut result=other.value;
        #cadence[3,{result=42;}];
        result
    }
    fn absent(other:i32)->i32 {
        let mut result=other;
        #cadence[3,{result=42;}];
        result
    }
    fn no_macro()->i32 {17}
}]
fn main()->i32 {
    let o=ScriptObject{unused:0};
    let mut context=Context{run:Runtime{value:3}};
    let other=Impostor{value:2};
    if o.selected(other,&mut context)==42 && o.absent(&mut context,0)==42 && o.no_macro(&mut context)==17 {0}else{1}
}
"#;
    fixture.write("main.hue",app);
    let path=fixture.0.join("main.hue");
    let result=check_fixture_source(&path);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    fixture.write("main.hue",&app.replace("other:Impostor, runtime:Ref","other:&ScriptContext, runtime:Ref"));
    let result=check_fixture_source(&path);
    assert!(result.diagnostics.iter().any(|d|d.message.contains("ambiguous contextual reference")),"{:#?}",result.diagnostics);
    fixture.write("main.hue",&app.replace("runtime:Ref","runtime:&mut Context<Runtime>"));
    let result=check_fixture_source(&path);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
}
