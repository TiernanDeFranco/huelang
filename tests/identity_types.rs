use hue::{Session, Settings};
use std::path::Path;

fn check(source: &str) -> hue::Check {
    Session::one_shot().check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples/memory_relationships/script_state.hue"),
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

#[test]
fn same_place_accepts_matching_safe_sized_references() {
    let checked = check(
        r#"
struct State { ticks: i32 }
fn read(a: &State, b: &State) -> i32 req: [SamePlace(a, b)] { (*b).ticks }
fn main() -> i32 {
    let state = State { ticks: 7 };
    read(&state, &state)
}
"#,
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn same_place_rejects_non_reference_raw_or_unsized_arguments() {
    for (source, expected) in [
        (
            "fn bad(a: i32, b: i32) req: [SamePlace(a, b)] {}",
            "HUE-T004",
        ),
        (
            "fn bad(a: ^i32, b: ^i32) req: [SamePlace(a, b)] {}",
            "HUE-T004",
        ),
        (
            "fn bad(a: &[i32], b: &[i32]) req: [SamePlace(a, b)] {}",
            "HUE-T004",
        ),
        (
            "struct A { x: i32 } struct B { x: i32 } fn bad(a: &A, b: &B) req: [SamePlace(a, b)] {}",
            "HUE-T004",
        ),
    ] {
        let checked = check(source);
        assert!(
            checked
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == expected),
            "{source}\n{:#?}",
            checked.diagnostics
        );
    }
}

#[test]
fn same_instance_is_reserved_and_has_the_same_safe_reference_shape() {
    let checked = check(
        r#"
struct State { ticks: i32 }
fn read(a: &State, b: &State) -> i32 req: [SameInstance(a, b)] { (*b).ticks }
fn main() -> i32 {
    let state = State { ticks: 7 };
    read(&state, &state)
}
"#,
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);

    for name in ["SamePlace", "SameInstance"] {
        let checked = check(&format!(
            "contract {name}(x: bool) {{ x }} fn main() -> i32 {{ 0 }}"
        ));
        assert!(
            checked.diagnostics.iter().any(|d| d.code == "HUE-R009"),
            "{:#?}",
            checked.diagnostics
        );
    }
}
