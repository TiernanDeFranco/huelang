use hue::{Check, Session, Settings, native};
use std::path::Path;

const EXAMPLE: &str = include_str!("pass/remaining_length.hue");

fn check(session: &mut Session, source: &str) -> Check {
    session.check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pass/remaining_length.hue"),
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

fn verify(session: &mut Session, source: &str) {
    let checked = check(session, source);
    assert!(
        checked.diagnostics.is_empty(),
        "{source}\n{:#?}",
        checked.diagnostics
    );
}

fn reject(session: &mut Session, source: &str, code: &str, site: &str) -> Check {
    let cold = check(&mut Session::one_shot(), source);
    assert!(
        cold.diagnostics
            .iter()
            .any(|d| { d.code == code && &source[d.span.start..d.span.end] == site }),
        "{code} at {site}\n{source}\n{:#?}",
        cold.diagnostics
    );
    assert_eq!(check(session, source).diagnostics, cold.diagnostics);
    assert!(native::emit(&cold).is_err());
    cold
}

#[test]
fn remaining_space_bounds_reads_and_half_open_windows() {
    let mut session = Session::default();
    verify(&mut session, EXAMPLE);
    let warm = check(&mut session, EXAMPLE);
    assert_eq!(warm.cache.misses, 0);
    assert!(warm.inferred_requirements.iter().flatten().next().is_none());
    assert!(warm.cache.hits > 0);
    assert!(native::emit(&warm).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&warm, false, false).is_ok());

    for (original, edit, code, site) in [
        (
            "b < data.len() - a",
            "b <= data.len() - a",
            "HUE-M001",
            "data[a + b]",
        ),
        (
            "a <= data.len() && b < data.len() - a",
            "b < data.len() - a && a <= data.len()",
            "HUE-M007",
            "data.len() - a",
        ),
        (
            "a <= data.len() && b < data.len() - a",
            "a <= data.len() || b < data.len() - a",
            "HUE-M007",
            "data.len() - a",
        ),
        ("b >= room", "b > room", "HUE-M001", "data[i]"),
        ("b + a", "b + b", "HUE-M007", "b + b"),
        ("data[a..a + b]", "data[a..a + a]", "HUE-M007", "a + a"),
    ] {
        let invalid = EXAMPLE.replacen(original, edit, 1);
        assert_ne!(invalid, EXAMPLE);
        let checked = reject(&mut session, &invalid, code, site);
        let error = checked.diagnostics.iter().find(|d| d.code == code).unwrap();
        match site {
            "data.len() - a" => assert_eq!(error.required, ["a <= data.len()"]),
            "data[a + b]" => {
                assert!(error.required[0].contains("(a + b) < data.len()"));
                assert!(error.help[0].contains("permits equality"));
            }
            "b + b" => assert_eq!(error.required, ["b <= 18446744073709551615 - b"]),
            _ => {}
        }
        verify(&mut session, EXAMPLE);
    }
}

#[test]
fn only_the_checked_values_and_backing_match() {
    let mut session = Session::default();
    let original = r#"
fn read(mut data: &[u8], other: &[u8], mut a: usize, mut b: usize, next: usize) -> u8 {
    if a <= data.len() && b < data.len() - a {
        let pos = a + b;
        return data[pos];
    }
    0
}"#;
    verify(&mut session, original);
    for change in [
        "a = next;",
        "b = next;",
        "let alias = &mut b; *alias = next;",
    ] {
        let changed = original.replace("let pos", &format!("{change} let pos"));
        reject(&mut session, &changed, "HUE-M007", "a + b");
        let saved = original.replace("return data", &format!("{change} return data"));
        verify(&mut session, &saved);
    }
    for change in ["data = other;", "let alias = &mut data; *alias = other;"] {
        let changed = original.replace("return data", &format!("{change} return data"));
        reject(&mut session, &changed, "HUE-M001", "data[pos]");
    }
}

#[test]
fn arithmetic_is_typed_and_checked_at_each_step() {
    let mut session = Session::default();
    let guarded = "fn sum(n: u8, a: u8, b: u8) -> u8 {
        if a <= n && n - a >= b { return b + a; } 0
    }";
    verify(&mut session, guarded);
    reject(
        &mut session,
        &guarded.replace("n - a >= b", "n >= b"),
        "HUE-M007",
        "b + a",
    );
    reject(
        &mut session,
        &guarded.replace("u8", "i8"),
        "HUE-M007",
        "n - a",
    );
    reject(
        &mut session,
        &guarded.replace("b + a", "(b + 1) + a"),
        "HUE-M007",
        "(b + 1)",
    );

    let fixed = "fn part(a: usize, b: usize) -> usize {
        let data: [usize; 4] = [1, 2, 3, 4];
        if a <= data.len() && b <= data.len() - a { return data[a..a+b].len(); }
        0
    }";
    verify(&mut session, fixed);
    reject(
        &mut session,
        &fixed.replace("data[a..a+b].len()", "data[a+b]"),
        "HUE-M001",
        "data[a+b]",
    );
}

#[test]
fn bounds_grant_neither_initialization_nor_liveness() {
    let mut session = Session::default();
    let partial = format!(
        "{}\n{}",
        include_str!("../examples/initialized_prefix/sequence/lib.hue"),
        r#"
fn partial(a: usize, b: usize) -> usize {
    let mut data: [usize; 4];
    let n = indices(data[0..2]);
    if a <= data.len() && b < data.len() - a { return data[a+b]; }
    0
}"#
    );
    verify(&mut session, &partial.replace("data.len()", "n"));
    reject(&mut session, &partial, "HUE-M002", "data[a+b]");
    let expired = r#"
fn expired(data: &[u8], a: usize, b: usize, flag: bool) -> u8 {
    let mut p = data;
    if a <= p.len() && b < p.len() - a {
        let i = a + b;
        if flag {
            let inner: [u8; 1] = [1];
            p = inner[0..1];
        }
        return p[i];
    }
    0
}"#;
    verify(
        &mut session,
        &expired.replace("p = inner[0..1];", "p = data;"),
    );
    reject(&mut session, expired, "HUE-M003", "p");
}

#[test]
fn checked_helper_results_preserve_only_their_verified_relation() {
    let mut session = Session::default();
    verify(&mut session, EXAMPLE);
    for (from, to, code, site) in [
        (
            "b >= room(data, a)",
            "b > room(data, a)",
            "HUE-M001",
            "data[b + a]",
        ),
        ("b < available", "b <= available", "HUE-M001", "data[a + b]"),
        (
            "result == data.len() - start",
            "result >= data.len() - start",
            "HUE-M007",
            "a + b",
        ),
        (
            "result == a + b",
            "result >= a + b",
            "HUE-M001",
            "data[end(data, a, b)]",
        ),
        (
            "end(data, a, b)",
            "end(data, a, a)",
            "HUE-M009",
            "end(data, a, a)",
        ),
        (
            "start <= data.len()",
            "start < data.len()",
            "HUE-M009",
            "by_slice(&data, 4, 0)",
        ),
        (
            "{ data.len() - start }",
            "{ data.len() }",
            "HUE-M009",
            "result == data.len() - start",
        ),
    ] {
        let bad = EXAMPLE.replacen(from, to, 1);
        assert_ne!(bad, EXAMPLE);
        reject(&mut session, &bad, code, site);
        verify(&mut session, EXAMPLE);
    }
    let scalar = r#"
fn rest(n: usize, a: usize) -> usize req: [a <= n] ens: [n - a == result] { n - a }
fn advance(n: usize, a: usize, b: usize) -> usize
    req: [a <= n, b <= n - a] ens: [result == b + a] { b + a }
fn relay(n: usize, a: usize, b: usize) -> usize
    req: [a <= n, b <= n - a] ens: [result == a + b] { advance(n, a, b) }
fn read(data: &[u8], a: usize, b: usize) -> u8 {
    if a > data.len() { return 0; }
    let remaining = rest(data.len(), a);
    if b >= remaining { return 0; }
    let next = relay(data.len(), a, b);
    data[next]
}"#;
    verify(&mut session, scalar);
    reject(
        &mut session,
        &scalar.replace("b >= remaining", "b > remaining"),
        "HUE-M001",
        "data[next]",
    );
    reject(
        &mut session,
        &scalar.replace("ens: [result == a + b]", ""),
        "HUE-M001",
        "data[next]",
    );
    let other = scalar
        .replace("fn read(data:", "fn read(other: &[u8], data:")
        .replace("data[next]", "other[next]");
    reject(&mut session, &other, "HUE-M001", "other[next]");
}
