use hue::{Session, Settings};
use std::path::Path;

#[test]
fn pooled_batches_require_disjoint_storage_and_a_live_handle() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut session = Session::default();
    let example = root.join("examples/parallel_pool/main.hue");
    let valid = session.check(&example, Settings::default());
    assert!(valid.diagnostics.is_empty(), "{:#?}", valid.diagnostics);

    for (file, code) in [
        ("parallel_pool_overlapping_map.hue", "HUE-M009"),
        ("parallel_pool_released_handle.hue", "HUE-F014"),
    ] {
        let entry = root.join("examples/invalid").join(file);
        let invalid = session.check(&entry, Settings::default());
        assert_eq!(invalid.diagnostics.len(), 1, "{:#?}", invalid.diagnostics);
        assert_eq!(invalid.diagnostics[0].code, code);
    }
}
