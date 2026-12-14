use hue::{Check, Session, Settings, VerificationStatus, native};
use std::path::Path;

const SOURCE: &str = include_str!("../examples/typed_staging/main.hue");

fn check(session: &mut Session, source: &str) -> Check {
    session.check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/typed_staging/main.hue"),
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

#[test]
fn only_concrete_staged_bodies_are_verified_and_runtime_branches_stay_runtime() {
    let result = check(&mut Session::one_shot(), SOURCE);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    for template in ["choose", "type_code", "fields_equal", "write_pair"] {
        let f = result
            .functions
            .iter()
            .find(|f| f.signature.name == template)
            .unwrap();
        assert_eq!(result.summaries[f.id].status, VerificationStatus::Declared);
    }
    let mut choose = result
        .functions
        .iter()
        .filter(|f| f.signature.name.starts_with("choose::<"));
    assert_eq!(choose.clone().count(), 3);
    assert!(choose.all(|f| {
        let branches = f
            .blocks
            .iter()
            .filter(|block| matches!(block.end, hue::ir::Terminator::Branch { .. }))
            .count();
        result.summaries[f.id].status == VerificationStatus::Verified
            && branches == usize::from(f.signature.name == "choose::<i32, bool>")
    }));
    let codes: Vec<_> = result
        .functions
        .iter()
        .filter(|f| f.signature.name.starts_with("type_code::<"))
        .collect();
    assert_eq!(codes.len(), 3);
    assert!(codes.iter().all(|f| {
        f.blocks
            .iter()
            .all(|block| !matches!(block.end, hue::ir::Terminator::Branch { .. }))
    }));
    assert!(native::emit(&result).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&result, false, false).is_ok());
}

#[test]
fn errors_follow_the_selected_types_and_generated_writes_under_live_edits() {
    let source = SOURCE.replace("\r\n", "\n");
    let mut session = Session::default();
    assert!(check(&mut session, &source).diagnostics.is_empty());
    for (from, to, code) in [
        ("T == i32 && B == bool", "T == i32 && B == i32", "HUE-T004"),
        ("#match T", "#match value", "HUE-C002"),
        (
            "field_count::<T>() == 2",
            "field_count::<T>() == 3",
            "HUE-M009",
        ),
        ("slot += 1;", "slot += 2;", "HUE-M001"),
        ("fields_of[T]", "fields_of[i32]", "HUE-C002"),
        (
            "dst[slot] = field.get(value);",
            "dst[slot] = field;",
            "HUE-C002",
        ),
    ] {
        assert!(source.contains(from));
        let edited = source.replace(from, to);
        let cold = check(&mut Session::one_shot(), &edited);
        let warm = check(&mut session, &edited);
        assert_eq!(cold.diagnostics, warm.diagnostics);
        assert!(
            warm.diagnostics.iter().any(|d| d.code == code),
            "{to}: {:#?}",
            warm.diagnostics
        );
        assert!(native::emit(&warm).is_err());
        #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
        assert!(native::emit_cranelift(&warm, false, false).is_err());
    }
    let reordered = source
        .replace("    if choose(other, true) != 17 { return 3; }\n", "")
        .replace(
            "    if choose(number, true)",
            "    if choose(other, true) != 17 { return 3; }\n    if choose(number, true)",
        );
    assert_ne!(source, reordered);
    let warm = check(&mut session, &reordered);
    let cold = check(&mut Session::one_shot(), &reordered);
    assert!(warm.diagnostics.is_empty(), "{:#?}", warm.diagnostics);
    assert_eq!(
        native::emit(&warm).unwrap().units,
        native::emit(&cold).unwrap().units
    );
    assert!(check(&mut session, &source).diagnostics.is_empty());
}

#[test]
fn staged_typed_match_preserves_older_compile_time_value_patterns() {
    let source = r#"
        fn flag() -> bool { true }
        fn legacy_bool() -> i32 { #match true { true => 4, false => 9 } }
        fn legacy_call() -> i32 { #match flag() { true => 4, _ => 9 } }
        fn legacy_option() -> i32 { #match Option::Some(4) { Some(n) => n, None => 9 } }
        fn main() -> i32 { legacy_bool() + legacy_call() + legacy_option() }
    "#;
    let result = check(&mut Session::one_shot(), source);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert!(native::emit(&result).is_ok());
    // The old constant evaluator did not support user-defined enum values.
    // Preserve its evaluator diagnostic rather than rejecting the syntax.
    let unsupported = r#"
        enum State { Ready, Waiting }
        fn main() -> i32 { #match State::Ready { State::Ready => 4, _ => 9 } }
    "#;
    let result = check(&mut Session::one_shot(), unsupported);
    assert_eq!(result.diagnostics.len(), 1, "{:#?}", result.diagnostics);
    assert_eq!(result.diagnostics[0].code, "HUE-C001");
}
