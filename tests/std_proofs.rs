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
fn initialized_range_copies_require_valid_storage_and_separation() {
    let source = r"
#[target(freestanding)]
use std::clone::{copy_slice, copy_within};
fn run() {
    let mut data = [1, 2, 3, 4];
    copy_slice(data[0..2], data[2..4]);
    copy_within(&mut data, 2, 1, 2);
}
";
    let mut session = Session::default();
    let valid = check(&mut session, source);
    assert!(valid.diagnostics.is_empty(), "{:#?}", valid.diagnostics);
    assert!(valid.summaries.iter().all(|s| s.independently_verified()));
    let call = "copy_slice(data[0..2], data[2..4]);";
    for (substitute, expected) in [
        ("copy_slice(data[0..2], data[1..3]);", "HUE-M009"),
        ("copy_slice(data[0..2], data[2..3]);", "HUE-M009"),
        (
            "let mut fresh: [i32; 4]; copy_slice(&data, &mut fresh);",
            "HUE-M002",
        ),
        (
            "let mut fresh: [i32; 4]; copy_within(&mut fresh, 0, 1, 3);",
            "HUE-M002",
        ),
    ] {
        let invalid = source.replace(call, substitute);
        let checked = check(&mut session, &invalid);
        assert_eq!(
            checked.diagnostics,
            check(&mut Session::one_shot(), &invalid).diagnostics
        );
        assert!(
            checked.diagnostics.iter().any(|d| d.code == expected),
            "{:#?}",
            checked.diagnostics
        );
        assert!(native::emit(&checked).is_err());
    }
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
        .replace("    #[assert(ReadablePrefix(ready, used))];\n", "");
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
// User-written producers can import the same contracts std uses.
const CUSTOM: &str = r#"
use std::proof::FreshOutput;

fn copy_prefix<T: Copy>(src: &[T], dst: &mut [T]) -> usize
    req: [dst.len() <= src.len(), Disjoint(src, src.len(), dst, dst.len()), FreshOutput(dst)]
    ens: [result == dst.len(), ReadablePrefix(dst, result)]
{
    let mut i: usize = 0;
    while i < dst.len() inv: [i <= dst.len()] {
        dst[i] = src[i];
        i += 1;
    }
    i
}
"#;

#[test]
fn imported_output_contracts_match_their_expansion_but_do_not_grant_a_proof() {
    let mut session = Session::default();
    let named = SOURCE.replace("use std::memory::copy_prefix;", CUSTOM);
    let expanded = named
        .replace(
            "FreshOutput(dst)",
            "Writable(dst, dst.len()), Uninitialized(dst, dst.len())",
        )
        .replace(
            "ReadablePrefix(dst, result)",
            "Readable(dst, result), Initialized(dst, result)",
        );
    let good = check(&mut session, &named);
    let plain = check(&mut session, &expanded);
    assert!(good.diagnostics.is_empty(), "{:#?}", good.diagnostics);
    assert!(plain.diagnostics.is_empty(), "{:#?}", plain.diagnostics);
    assert_eq!(
        native::emit(&good).unwrap().units,
        native::emit(&plain).unwrap().units
    );
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    for release in [false, true] {
        let good = native::emit_cranelift(&good, release, true).unwrap();
        let plain = native::emit_cranelift(&plain, release, true).unwrap();
        assert_eq!(good.code.bytes, plain.code.bytes);
    }

    for (from, to) in [
        ("let mut i: usize = 0;", "let mut i: usize = 1;"),
        ("ReadablePrefix(dst, result)", "ReadablePrefix(dst, 0)"),
        ("ReadablePrefix(dst, result)", "ReadablePrefix(src, result)"),
        (
            "ReadablePrefix(dst, result)",
            "true || ReadablePrefix(dst, result)",
        ),
        ("ReadablePrefix(dst, result)", "Readable(dst, result)"),
        ("FreshOutput(dst)", "true || FreshOutput(dst)"),
    ] {
        assert!(named.contains(from));
        let bad_source = named.replace(from, to);
        let cold = check(&mut Session::one_shot(), &bad_source);
        let bad = check(&mut session, &bad_source);
        assert_eq!(cold.diagnostics, bad.diagnostics);
        assert!(!bad.diagnostics.is_empty(), "admitted {to}");
        assert!(native::emit(&bad).is_err(), "admitted {to}");
        #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
        assert!(
            native::emit_cranelift(&bad, false, false).is_err(),
            "admitted {to}"
        );
    }
    assert!(check(&mut session, &named).diagnostics.is_empty());
}

#[test]
fn generic_copy_rejects_unwritten_values_and_owning_elements() {
    let mut session = Session::default();
    rejects(&mut session, "ready[1]", "ready[2]", "HUE-M001", "ready[2]");

    let owned = SOURCE.replace(
        "fn main() -> i32 {",
        r#"
@fn copy_owners(src: &[@i32])
    req: [src.len() >= 1]
{
    let mut dst: [@i32; 1];
    let used = copy_prefix(src, dst[0..1]);
}

fn main() -> i32 {"#,
    );
    let bad = check(&mut session, &owned);
    assert!(
        bad.diagnostics
            .iter()
            .any(|d| d.code == "HUE-T015" && d.message.contains("matching Copy type")),
        "{:#?}",
        bad.diagnostics
    );
    assert!(native::emit(&bad).is_err());
}

#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[test]
fn native_move_only_replaces_the_stock_release_byte_body() {
    let mut session = Session::default();
    let source = include_str!("fixtures/std_stress_ranges.hue");
    let checked = check(&mut session, source);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let bodies = |check: &Check, release| {
        let ir = native::emit_cranelift(check, release, true)
            .unwrap()
            .code
            .ir
            .unwrap();
        ir.split("; copy_within (")
            .skip(1)
            .map(|rest| rest.split_once("\n}").unwrap().0.to_owned())
            .collect::<Vec<_>>()
    };
    let dev = bodies(&checked, false);
    let release = bodies(&checked, true);
    // Both the byte and padded record cases are reachable. The padded
    // record's typed copy must remain, even in release.
    assert_eq!((dev.len(), release.len()), (2, 2));
    assert!(!dev.iter().any(|body| body.contains("%Memmove")));
    assert_eq!(
        release
            .iter()
            .filter(|body| body.contains("%Memmove"))
            .count(),
        1
    );
    assert!(release.iter().all(|body| !body.contains("trap")));
    let user = source.replace(
        "use std::clone::{copy_slice, copy_within};",
        "use std::clone::copy_slice; fn copy_within<T: Copy>(items: &mut [T], from: usize, to: usize, count: usize) -> bool { count == 0 }",
    );
    let custom = check(&mut session, &user);
    assert!(custom.diagnostics.is_empty(), "{:#?}", custom.diagnostics);
    let emitted = bodies(&custom, true);
    assert!(!emitted.is_empty());
    assert!(!emitted.iter().any(|body| body.contains("%Memmove")));
}

#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[test]
fn copy_prefix_shares_plain_dev_instances_but_keeps_release_and_padding_specialized() {
    const EXAMPLE: &str = include_str!("../examples/shared_copy_prefix/main.hue");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/shared_copy_prefix/main.hue");
    let mut session = Session::default();
    let check = |session: &mut Session, source: &str| {
        session.check_edited_entry(
            &path,
            Settings::default(),
            &Default::default(),
            source.to_owned(),
        )
    };
    let checked = check(&mut session, EXAMPLE);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let dev = native::emit_cranelift(&checked, false, true)
        .unwrap()
        .code
        .ir
        .unwrap();
    let release = native::emit_cranelift(&checked, true, true)
        .unwrap()
        .code
        .ir
        .unwrap();
    assert_eq!(
        dev.matches("; hue_copy_prefix_shared\n").count(),
        1,
        "{dev}"
    );
    assert_eq!(dev.matches("; copy_prefix (").count(), 1, "{dev}");
    assert_eq!(release.matches("; hue_copy_prefix_shared\n").count(), 0);
    assert_eq!(release.matches("; copy_prefix (").count(), 5, "{release}");

    let custom = EXAMPLE.replace(
        "use std::memory::copy_prefix;",
        &format!("use std::proof::ReadablePrefix;\n{CUSTOM}"),
    );
    let checked = check(&mut session, &custom);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let custom_ir = native::emit_cranelift(&checked, false, true)
        .unwrap()
        .code
        .ir
        .unwrap();
    assert!(!custom_ir.contains("hue_copy_prefix_shared"));

    let invalid = EXAMPLE.replace(
        "let ready: &[T] = dest[0..n];",
        "let ready: &[T] = dest[0..4];",
    );
    let rejected = check(&mut session, &invalid);
    assert!(
        rejected
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "HUE-M001")
    );
    for release in [false, true] {
        assert!(native::emit_cranelift(&rejected, release, false).is_err());
    }
}
