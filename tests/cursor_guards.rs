use hue::{Check, Session, Settings, native};
use std::path::Path;

const CURSORS: &str = include_str!("pass/cursor_guard_pairs.hue");

fn check(session: &mut Session, source: &str) -> Check {
    session.check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pass/cursor_guard_pairs.hue"),
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

fn verify(session: &mut Session, source: &str) {
    let result = check(session, source);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
}

fn reject(session: &mut Session, source: &str, code: &str) {
    let fresh = check(&mut Session::one_shot(), source);
    assert!(
        fresh.diagnostics.iter().any(|d| d.code == code),
        "{source}\n{:#?}",
        fresh.diagnostics
    );
    assert_eq!(check(session, source).diagnostics, fresh.diagnostics);
    assert!(native::emit(&fresh).is_err());
}

#[test]
fn guarded_cursors_reuse_only_the_checked_values() {
    let mut session = Session::default();
    verify(&mut session, CURSORS);
    let warm = check(&mut session, CURSORS);
    assert!(warm.diagnostics.is_empty());
    assert_eq!(warm.cache.misses, 0);
    assert!(warm.cache.hits > 0);
    assert!(native::emit(&warm).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&warm, false, false).is_ok());

    for (valid, invalid) in [
        ("data[add(a, b)]", "data[add(a, 4096)]"),
        ("a + b < data.len() &&", "a + b <= data.len() &&"),
        ("b > 0 && a + b <", "b > 0 && a + b <="),
        ("a + b < data.len() &&", "a + b < data.len() ||"),
        ("b > 0 && a + b", "b > 0 || a + b"),
        (
            "if b > 0 && a + b < data.len() { return data[add(a, b)]; }",
            "if b > 0 && a + b < data.len() { return 0; } else { return data[add(a, b)]; }",
        ),
        (
            "if b > 0 && a + b < data.len() { return data[add(a, b)]; }",
            "let mut x = b; if x > 0 && a + x < data.len() { let p = &mut x; *p = 4096; return data[add(a, x)]; }",
        ),
        (
            "if b > 0 && a + b < data.len()",
            "if b > 0 && (b == 1 || a + b < data.len())",
        ),
        ("checked + 1 <", "checked + 1 <="),
        ("data[next + 1]", "data[next + 2]"),
        ("let next = relay(a, b)", "let next = relay(a, 4096)"),
        (
            "let next = relay(a, b);",
            "let mut next = relay(a, b); let p = &mut next; *p = 4096;",
        ),
    ] {
        let source = CURSORS.replacen(valid, invalid, 1);
        assert_ne!(source, CURSORS);
        reject(&mut session, &source, "HUE-M001");
        verify(&mut session, CURSORS);
    }
    let (add, relay) = CURSORS.split_once("fn relay").unwrap();
    let weaker = add.to_owned() + "fn relay" + &relay.replacen("ens: [result == a + b]", "", 1);
    reject(&mut session, &weaker, "HUE-M001");
    verify(&mut session, CURSORS);
}

#[test]
fn swapped_addition_does_not_permute_subtraction_or_regroup_overflow() {
    let mut session = Session::default();
    let source = r#"
fn sum(a: i8, b: i8) -> i8 req: [a >= -60, a <= 60, b >= -60, b <= 60]
    ens: [result == a + b] { a + b }
fn check(a: i8, b: i8) req: [a >= -60, a <= 60, b >= -60, b <= 60] {
    let x = sum(a, b);
    #[assert(x == b + a)];
    let y = sum(b, a);
    #[assert(x == y)];
}
"#;
    verify(&mut session, source);
    reject(&mut session, &source.replace(" + ", " - "), "HUE-M009");
    let grouped =
        "fn f(a: i8, b: i8, c: i8) -> i8 req: [a == 127, b == 1, c == -1] { a + (b + c) }";
    verify(&mut session, grouped);
    reject(
        &mut session,
        &grouped.replace("a + (b + c)", "(a + b) + c"),
        "HUE-M007",
    );
}

#[test]
fn an_offset_needs_equal_bases_and_a_representable_result() {
    let mut session = Session::default();
    let source = r#"
fn f(data: &[u8], a: usize, b: usize) -> u8 req: [a <= 4096, b <= 4096] {
    if a == b {
        if a + 1 < data.len() { return data[b + 1]; }
    }
    0
}
"#;
    verify(&mut session, source);
    reject(
        &mut session,
        &source.replace("a == b", "a <= b"),
        "HUE-M001",
    );
    let offset = "fn f(a: u8, b: u8) -> u8 req: [a <= 254, b <= 254] {
        if a == b { if a + 1 > 0 { return b + 1; } } 0
    }";
    verify(&mut session, offset);
    reject(&mut session, &offset.replace("b + 1", "b + 2"), "HUE-M007");
}

#[test]
fn exhausted_conjunction_term_budget_fails_closed() {
    let chain = |n: usize| {
        let guards = (1..=n)
            .map(|i| format!("a + {i} < data.len()"))
            .collect::<Vec<_>>()
            .join(" && ");
        format!(
            "fn f(data: &[u8], a: usize) -> u8 req: [a <= 4096] {{
                if {guards} {{ return data[a + {n}]; }} 0
            }}"
        )
    };
    let mut session = Session::default();
    verify(&mut session, &chain(16));
    // This access is valid but the guard exceeds MAX_ARITHMETIC_TERMS.
    reject(&mut session, &chain(17), "HUE-M001");
    verify(&mut session, &chain(16));
}
