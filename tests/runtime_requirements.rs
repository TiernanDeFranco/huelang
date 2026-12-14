use hue::{Check, Session, Settings, native};
use std::path::Path;

const SOURCE: &str = include_str!("../examples/runtime_requirements/main.hue");

fn check(source: &str) -> Check {
    Session::one_shot().check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/runtime_requirements/main.hue"),
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

fn definition(c: &str, id: usize) -> &str {
    let marker = format!(" hue_f{id}(");
    let rest = c
        .match_indices(&marker)
        .find_map(|(start, marker)| {
            let rest = &c[start + marker.len()..];
            let (signature, _) = rest.split_once('\n')?;
            signature.ends_with(" {").then_some(rest)
        })
        .unwrap();
    rest.split_once("\n}\n}\n").unwrap().0
}

#[test]
fn runtime_guard_keeps_fallback_and_specializes_proven_callers() {
    let checked = check(SOURCE);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let source = native::emit_with_limit(&checked, 1).unwrap();
    let c = source.units.join("\n");
    let id = |name: &str| {
        checked
            .functions
            .iter()
            .position(|f| f.signature.name == name)
            .unwrap()
    };
    let guarded = id("get");
    let caller = id("from_input");
    let main = id("main");
    assert!(definition(&c, guarded).contains(".len"));
    assert!(definition(&c, caller).contains(&format!("hue_f{guarded}(")));
    assert!(!definition(&c, main).contains(&format!("hue_f{guarded}(")));
    let first_specialization = checked.functions.len();
    let specialized = definition(&c, first_specialization);
    assert!(specialized.contains(".data["));
    assert!(!specialized.contains(".len"));
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&checked, false, false).is_ok());
}

#[test]
fn a_checked_requirement_does_not_waive_independent_memory_obligations() {
    let bad = check(&SOURCE.replace("i < xs.len()", "i <= xs.len()"));
    assert!(
        bad.diagnostics
            .iter()
            .any(|d| matches!(d.code.as_str(), "HUE-M001" | "HUE-M009")),
        "{:#?}",
        bad.diagnostics
    );
    assert!(native::emit(&bad).is_err());
}

#[test]
fn a_checked_requirement_cannot_hide_a_false_postcondition_on_failure() {
    let bad = check(&SOURCE.replace(
        "else { return false; }",
        "else { return false; } ens: [result]",
    ));
    assert!(!bad.diagnostics.is_empty());
    assert!(native::emit(&bad).is_err());
}

#[test]
fn panic_is_an_exit_not_a_proof_waiver() {
    let guarded = SOURCE.replace("else { return false; }", "else panic");
    let checked = check(&guarded);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let c = native::emit_with_limit(&checked, 1)
        .unwrap()
        .units
        .join("\n");
    let id = checked
        .functions
        .iter()
        .position(|f| f.signature.name == "write_first_half")
        .unwrap();
    assert!(definition(&c, id).contains("abort()"));
    let bad = check(&guarded.replace("i < 2", "i <= 4"));
    assert!(!bad.diagnostics.is_empty());
}
