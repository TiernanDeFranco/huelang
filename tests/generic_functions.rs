use hue::{Session, Settings};
use std::{fs, path::Path};

#[test]
fn generic_calls_check_types_contracts_and_effects() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut session = Session::default();
    let settings = Settings::default();
    let valid = session.check(&root.join("pass/generic_functions.hue"), settings);
    assert!(valid.diagnostics.is_empty(), "{:#?}", valid.diagnostics);
    for (path, code, status) in [
        (
            "generic_missing_requirement.hue",
            "HUE-M009",
            Some("VIOLATION"),
        ),
        ("generic_pointer_payload.hue", "HUE-T015", None),
        ("generic_call_allocation_marker.hue", "HUE-T018", None),
    ] {
        let rejected = session.check(&root.join("fail").join(path), settings);
        assert_eq!(rejected.diagnostics.len(), 1, "{:#?}", rejected.diagnostics);
        assert_eq!(rejected.diagnostics[0].code, code);
        assert_eq!(rejected.diagnostics[0].status.as_deref(), status);
    }
}

#[test]
fn generic_writable_effect_edit_invalidates_concrete_caller_facts() {
    let path = std::env::temp_dir().join(format!("hue-generic-effect-{}.hue", std::process::id()));
    let mut session = Session::default();
    let settings = Settings::default();
    let source = r"
        fn change<T: Copy>(items: &mut [Option<T>]) {
            if items.len() > 0 { items[0] != None; }
        }
        fn caller() -> bool {
            let mut items: [Option<bool>; 1] = [true];
            change(&mut items);
            items[0].inner()
        }
    ";
    fs::write(&path, source).unwrap();
    let first = session.check(&path, settings);
    let warm = session.check(&path, settings);
    fs::write(&path, source.replace("items[0] != None", "items[0] = None")).unwrap();
    let edited = session.check(&path, settings);
    let clean = Session::default().check(&path, settings);
    fs::remove_file(&path).unwrap();

    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    assert_eq!(warm.cache.misses, 0);
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert_eq!(edited.summaries, clean.summaries);
    assert_eq!(edited.diagnostics.len(), 1, "{:#?}", edited.diagnostics);
    assert_eq!(edited.diagnostics[0].code, "HUE-M006");
    assert_eq!(edited.diagnostics[0].status.as_deref(), Some("UNPROVEN"));
}
