use hue::{Session, Settings};
use std::path::Path;

#[test]
fn native_range_cursor_and_adapters_verify() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let checked = Session::default().check(
        &root.join("examples/iterators/main.hue"),
        Settings::default(),
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn stale_iterator_storage_and_arithmetic_proofs_are_rejected() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (fixture, code, status) in [
        (
            "iterator_stale_subtraction_bound.hue",
            "HUE-M007",
            "UNPROVEN",
        ),
        ("iterator_stale_element.hue", "HUE-M003", "VIOLATION"),
    ] {
        let checked =
            Session::default().check(&root.join("tests/fail").join(fixture), Settings::default());
        assert_eq!(checked.diagnostics.len(), 1, "{:#?}", checked.diagnostics);
        assert_eq!(checked.diagnostics[0].code, code);
        assert_eq!(checked.diagnostics[0].status.as_deref(), Some(status));
    }
}
