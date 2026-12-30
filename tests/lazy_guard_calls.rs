use hue::{Check, Session, Settings, native};
use std::path::Path;

const EXAMPLE: &str = include_str!("pass/lazy_guard_calls.hue");

fn check(session: &mut Session, source: &str) -> Check {
    session.check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pass/lazy_guard_calls.hue"),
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

fn reject(session: &mut Session, source: &str, code: &str, site: &str) {
    let cold = check(&mut Session::one_shot(), source);
    assert!(
        cold.diagnostics
            .iter()
            .any(|d| d.code == code && &source[d.span.start..d.span.end] == site),
        "{code} at {site}\n{source}\n{:#?}",
        cold.diagnostics
    );
    assert_eq!(check(session, source).diagnostics, cold.diagnostics);
    assert!(native::emit(&cold).is_err());
}

#[test]
fn lazy_helper_results_prove_the_true_edge_once() {
    let mut session = Session::default();
    verify(&mut session, EXAMPLE);
    let warm = check(&mut session, EXAMPLE);
    assert_eq!(warm.cache.misses, 0);
    assert!(warm.cache.hits > 0);
    assert!(native::emit(&warm).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&warm, false, false).is_ok());

    let bad = EXAMPLE.replace("b < room(data, a)", "b <= room(data, a)");
    reject(&mut session, &bad, "HUE-M001", "data[a + b]");
    verify(&mut session, EXAMPLE);

    let bad = EXAMPLE.replace(
        "a <= data.len() && b < room(data, a)",
        "b < room(data, a) && a <= data.len()",
    );
    reject(&mut session, &bad, "HUE-M009", "room(data, a)");
    verify(&mut session, EXAMPLE);

    let bad = EXAMPLE.replace("b < room(data, a)", "b < room(data, b)");
    reject(&mut session, &bad, "HUE-M009", "room(data, b)");
    verify(&mut session, EXAMPLE);
}

#[test]
fn lazy_helper_result_does_not_survive_operand_replacement() {
    let mut session = Session::default();
    let bad = EXAMPLE.replace(
        "if a <= data.len() && b < room(data, a) { return data[a + b]; }",
        "if a <= data.len() && b < room(data, a) { let mut x = b; x = data.len(); return data[a + x]; }",
    );
    reject(&mut session, &bad, "HUE-M007", "a + x");
    verify(&mut session, EXAMPLE);
}

#[test]
fn lazy_known_rhs_keeps_the_unknown_lhs_false_edge() {
    let mut session = Session::default();
    let bad = EXAMPLE.replace(
        "fn main()",
        "fn always_true() -> bool { true }\n\nfn false_edge(data: &[u8], a: usize) -> u8 {\n    if a < data.len() && always_true() { return 0; }\n    data[a]\n}\n\nfn main()",
    );
    reject(&mut session, &bad, "HUE-M001", "data[a]");
    verify(&mut session, EXAMPLE);
}

#[test]
fn lazy_false_edge_keeps_the_rhs_comparison() {
    let mut session = Session::default();
    let source = EXAMPLE.replace(
        "fn main()",
        "fn subtract_after_false(data: &[u8], b: usize) -> usize {\n    if true && b < room(data, 0) { return 0; }\n    b - room(data, 0)\n}\n\nfn main()",
    );
    verify(&mut session, &source);
}

#[test]
fn false_edge_keeps_effects_only_when_the_call_ran() {
    let source = r#"
static mut count: usize = 0;
fn bump() -> bool ens: [count == 1, result == false] { count = 1; false }
fn test(flag: bool) {
    count = 0;
    if flag && bump() { return; }
    if flag { #[assert(count == 1)]; } else { #[assert(count == 0)]; }
}
fn main() -> i32 { test(false); test(true); 0 }
"#;
    let mut session = Session::default();
    verify(&mut session, source);
    let bad = source.replace("count == 1];", "count == 0];");
    reject(&mut session, &bad, "HUE-M009", "count == 0");
}

#[test]
fn value_producing_lazy_call_preserves_effects_and_result() {
    let source = r#"
fn clear(value: &mut usize) -> bool ens: [*value == 0, result == true] { *value = 0; true }
fn verify(flag: bool) {
    let mut index: usize = 3;
    let did_clear = flag && clear(&mut index);
    if did_clear { #[assert(index == 0)]; } else { #[assert(index == 3)]; }
    let did_skip = flag || clear(&mut index);
    if !flag { #[assert(index == 0)]; }
    #[assert(did_skip)];
}
fn main() -> i32 { verify(false); verify(true); 0 }
"#;
    let mut session = Session::default();
    verify(&mut session, source);
    let warm = check(&mut session, source);
    assert!(native::emit(&warm).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&warm, false, false).is_ok());
    let bad = source.replace("#[assert(index == 3)]", "#[assert(index == 0)]");
    reject(&mut session, &bad, "HUE-M009", "index == 0");
    verify(&mut session, source);
}
