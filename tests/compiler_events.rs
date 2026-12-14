use hue::{Session, Settings, compiler_events::CompilerEvent};
use serde_json::Value;
use std::{
    path::Path,
    process::Command,
    sync::{Arc, Mutex},
};

fn entry() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/typed_staging/main.hue")
}

#[test]
fn typed_event_precedes_a_failing_memory_proof_and_tracks_specializations() {
    let mut session = Session::default();
    let output = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = output.clone();
    session.set_compiler_events(move |event| {
        if let CompilerEvent::Typed {
            functions,
            deferred_templates,
            ..
        } = &event
        {
            assert!(
                functions
                    .iter()
                    .any(|f| f.signature.name == "choose::<i32, bool>")
            );
            assert!(!deferred_templates.is_empty());
        }
        sink.lock().unwrap().push(event.to_json());
    });

    let source =
        include_str!("../examples/typed_staging/main.hue").replace("slot += 1;", "slot += 2;");
    let result =
        session.check_edited_entry(&entry(), Settings::default(), &Default::default(), source);
    assert!(result.diagnostics.iter().any(|d| d.code == "HUE-M001"));
    let events = output.lock().unwrap();
    let steps: Vec<_> = events
        .iter()
        .map(|event| event["event"].as_str().unwrap())
        .collect();
    assert_eq!(steps, ["started", "resolved", "typed", "finished"]);
    assert!(events.iter().all(|event| event["schema"] == 1));
    assert!(
        events[2]["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["name"] == "Point" && r["fields"][1]["name"] == "y")
    );
    assert_eq!(events[3]["ok"], false);
    assert!(
        events[3]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["diagnostic"]["code"] == "HUE-M001")
    );
}

#[test]
fn a_host_can_read_typed_declarations_and_run_a_new_check_on_generated_source() {
    let mut session = Session::default();
    let generated = Arc::new(Mutex::new(None));
    let sink = generated.clone();
    session.set_compiler_events(move |event| {
        if let CompilerEvent::Typed { functions, .. } = event {
            let mut candidates = functions.iter().filter(|f| {
                f.signature.name.starts_with("command_")
                    && f.signature.params.is_empty()
                    && f.signature.ret == hue::ir::Type::I32
            });
            if let Some(f) = candidates.next() {
                let name = &f.signature.name;
                *sink.lock().unwrap() = Some(format!("fn main() -> i32 {{ {name}() }}"));
            }
        }
    });

    let initial = "fn command_status() -> i32 { 0 }\nfn main() -> i32 { 0 }\n";
    let checked = session.check_edited_entry(
        &entry(),
        Settings::default(),
        &Default::default(),
        initial.into(),
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    session.clear_compiler_events();
    let generated = generated.lock().unwrap().take().unwrap();
    let checked = session.check_edited_entry(
        &entry(),
        Settings::default(),
        &Default::default(),
        format!("fn command_status() -> i32 {{ 0 }}\n{generated}\n"),
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(hue::native::emit(&checked).is_ok());
}

#[test]
fn cli_stream_contains_only_json_lines_and_keeps_the_verdict() {
    let out = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["verify", "--events", "--clean"])
        .arg(entry())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    let events: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.len(), 4);
    assert_eq!(events[2]["event"], "typed");
    assert_eq!(events[3]["event"], "finished");
    assert_eq!(events[3]["ok"], true);
}
