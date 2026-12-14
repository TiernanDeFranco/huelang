use hue::{Check, Session, Settings, VerificationStatus, native};
use std::path::Path;

const SOURCE: &str = include_str!("../examples/std_proofs/main.hue");

fn check(session: &mut Session, source: &str) -> Check {
    session.check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/std_proofs/main.hue"),
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

fn rejects(session: &mut Session, from: &str, to: &str, code: &str, fragment: &str) {
    assert!(SOURCE.contains(from));
    let source = SOURCE.replace(from, to);
    let fresh = check(&mut Session::one_shot(), &source);
    let warm = check(session, &source);
    assert_eq!(fresh.diagnostics, warm.diagnostics);
    assert!(
        warm.diagnostics
            .iter()
            .any(|d| d.code == code && source[d.span.start..d.span.end].contains(fragment)),
        "{:#?}",
        warm.diagnostics
    );
    assert!(native::emit(&warm).is_err());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&warm, false, false).is_err());
    assert!(check(session, SOURCE).diagnostics.is_empty());
}

#[test]
fn ordinary_code_can_import_and_use_std_proofs() {
    let checked = check(&mut Session::one_shot(), SOURCE);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(
        checked
            .summaries
            .iter()
            .all(|s| s.status == VerificationStatus::Verified)
    );
    assert!(native::emit(&checked).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&checked, false, false).is_ok());
}

#[test]
fn rejects_bad_inputs_and_proves_only_the_initialized_prefix() {
    let mut session = Session::default();
    assert!(check(&mut session, SOURCE).diagnostics.is_empty());
    for (from, to, code, fragment) in [
        (
            "if index < values.len()",
            "if index <= values.len()",
            "HUE-M009",
            "read_or_zero",
        ),
        (
            "let mut value: i32;",
            "let mut value: i32 = 8;",
            "HUE-M009",
            "init_slot",
        ),
        (
            "swap_at(&mut data, 0, 3);",
            "swap_at(&mut data, 0, 4);",
            "HUE-M009",
            "swap_at",
        ),
        (
            "let ready: &[i32] = dst[0..used];",
            "let ready: &[i32] = dst[0..4];",
            "HUE-M001",
            "dst[0..4]",
        ),
        (
            "ReadablePrefix(ready, used)",
            "ReadablePrefix(ready, used + 1)",
            "HUE-M009",
            "ReadablePrefix",
        ),
        (
            "use std::memory::CanInitialize;",
            "",
            "HUE-T012",
            "CanInitialize",
        ),
    ] {
        rejects(&mut session, from, to, code, fragment);
    }
}

#[test]
fn spelling_out_the_imported_contract_does_not_change_generated_code() {
    let mut session = Session::default();
    let with = check(&mut session, SOURCE);
    let inline = SOURCE
        .replace(
            "req: [CanInitialize(slot)]",
            "req: [Writable(slot, 1), Uninitialized(slot, 1)]",
        )
        .replace("    #assert[ReadablePrefix(ready, used)];\n", "");
    assert_ne!(SOURCE, inline);
    let without = check(&mut session, &inline);
    assert!(
        with.diagnostics.is_empty() && without.diagnostics.is_empty(),
        "{:#?} {:#?}",
        with.diagnostics,
        without.diagnostics
    );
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
