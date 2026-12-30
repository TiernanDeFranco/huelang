use hue::{Check, Session, Settings, VerificationStatus, native};
use std::path::Path;

const SOURCE: &str = include_str!("../examples/linked_list/main.hue");

fn check(session: &mut Session, source: &str) -> Check {
    session.check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/linked_list/main.hue"),
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

fn rejected(session: &mut Session, source: &str, code: &str, fragment: &str) {
    assert_ne!(source, SOURCE);
    let cold = check(&mut Session::one_shot(), source);
    let edited = check(session, source);
    assert_eq!(edited.diagnostics, cold.diagnostics);
    assert!(
        edited
            .diagnostics
            .iter()
            .any(|d| { d.code == code && source[d.span.start..d.span.end].contains(fragment) }),
        "{:#?}",
        edited.diagnostics
    );
    assert!(native::emit(&edited).is_err());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&edited, false, false).is_err());
}

#[test]
fn relink_and_retirement_verify_without_unsafe_or_foreign_assumptions() {
    let mut session = Session::default();
    let result = check(&mut session, SOURCE);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert!(
        result
            .summaries
            .iter()
            .all(|s| s.status == VerificationStatus::Verified)
    );
    assert!(native::emit(&result).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&result, false, false).is_ok());
    assert_eq!(
        check(&mut session, SOURCE).cache.hits,
        result.summaries.len()
    );
}

#[test]
fn splice_must_preserve_both_parts_of_the_successor() {
    let mut session = Session::default();
    assert!(check(&mut session, SOURCE).diagnostics.is_empty());
    for (from, to) in [
        ("rewire.next = victim.next;", "rewire.next = previous.next;"),
        (
            "rewire.next_generation = victim.next_generation;",
            "rewire.next_generation = previous.next_generation;",
        ),
    ] {
        rejected(
            &mut session,
            &SOURCE.replace(from, to),
            "HUE-M009",
            "SameSuccessor(result, victim)",
        );
    }
    rejected(
        &mut session,
        &SOURCE.replace("SameSuccessor(result, victim), ", ""),
        "HUE-M009",
        "SameSuccessor(relinked, victim)",
    );
    assert!(check(&mut session, SOURCE).diagnostics.is_empty());
}

#[test]
fn retirement_cannot_keep_the_old_generation_or_skip_presence_checking() {
    let mut session = Session::default();
    assert!(check(&mut session, SOURCE).diagnostics.is_empty());
    rejected(
        &mut session,
        &SOURCE.replace(
            "retired.generation += 1;",
            "retired.generation = victim.generation;",
        ),
        "HUE-M009",
        "result.generation > victim.generation",
    );
    rejected(
        &mut session,
        &SOURCE.replace(
            "    if lookup(&nodes, b) != None { return 5; }",
            "    let stale_payload = lookup(&nodes, b).inner();",
        ),
        "HUE-M006",
        "lookup(&nodes, b).inner()",
    );
}

#[test]
fn asserting_the_transferred_relationship_adds_no_runtime_code() {
    let mut session = Session::default();
    let with = check(&mut session, SOURCE);
    let without = check(
        &mut session,
        &SOURCE.replace("    #[assert(SameSuccessor(relinked, victim))];\n", ""),
    );
    assert!(with.diagnostics.is_empty() && without.diagnostics.is_empty());
    assert_eq!(
        native::emit(&with).unwrap().units,
        native::emit(&without).unwrap().units
    );
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    for release in [false, true] {
        let with = native::emit_cranelift(&with, release, true).unwrap();
        let without = native::emit_cranelift(&without, release, true).unwrap();
        assert_eq!(with.code.ir, without.code.ir);
        assert_eq!(with.code.bytes, without.code.bytes);
    }
}
