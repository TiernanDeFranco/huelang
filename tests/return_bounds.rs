use hue::{Check, Session, Settings, native};
use std::path::Path;

const SOURCE: &str = include_str!("pass/return_bounds.hue");

fn check(session: &mut Session, source: &str) -> Check {
    session.check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pass/return_bounds.hue"),
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

fn reject(session: &mut Session, source: &str, code: &str, site: &str) {
    let cold = check(&mut Session::one_shot(), source);
    assert!(
        cold.diagnostics
            .iter()
            .any(|d| d.code == code && &source[d.span.start..d.span.end] == site),
        "{source}\n{:#?}",
        cold.diagnostics
    );
    assert_eq!(check(session, source).diagnostics, cold.diagnostics);
    assert!(native::emit(&cold).is_err());
}

#[test]
fn upper_return_bounds_prove_a_guarded_index() {
    let mut session = Session::default();
    let checked = check(&mut session, SOURCE);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let warm = check(&mut session, SOURCE);
    assert!(warm.diagnostics.is_empty());
    assert!(warm.cache.hits > 0);
    assert!(native::emit(&warm).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&warm, false, false).is_ok());
}

#[test]
fn directional_return_bounds_do_not_become_equalities_or_lower_bounds() {
    let mut session = Session::default();
    let exact_after_upper = SOURCE
        .replace(
            "ens: [result <= a + b]",
            "ens: [result <= a + b, result == a + b]",
        )
        .replace("return data[i];", "#[assert(i == a + b)]; return data[i];");
    let exact_checked = check(&mut session, &exact_after_upper);
    assert!(
        exact_checked.diagnostics.is_empty(),
        "{:#?}",
        exact_checked.diagnostics
    );
    reject(
        &mut session,
        &SOURCE.replace("return data[i];", "#[assert(i == a + b)]; return data[i];"),
        "HUE-M009",
        "i == a + b",
    );
    reject(
        &mut session,
        &SOURCE.replace("b < data.len() - a", "b <= data.len() - a"),
        "HUE-M001",
        "data[i]",
    );
    reject(
        &mut session,
        &SOURCE.replace("result <= a + b", "result >= a + b"),
        "HUE-M001",
        "data[i]",
    );
    reject(
        &mut session,
        &SOURCE
            .replace("result <= a + b", "result == a + b")
            .replace("return data[i];", "#[assert(i < a + b)]; return data[i];"),
        "HUE-M009",
        "i < a + b",
    );
    reject(
        &mut session,
        &SOURCE.replace("    ens: [result <= a + b]", ""),
        "HUE-M001",
        "data[i]",
    );
}

#[test]
fn result_on_the_right_can_be_strictly_smaller_than_the_sum() {
    let mut session = Session::default();
    let smaller = SOURCE
        .replace("result <= a + b", "a + b >= result")
        .replace("{ a + b }", "{ if b == 0 { return 0; } a + b }");
    let result = check(&mut session, &smaller);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    reject(
        &mut session,
        &smaller.replace("return data[i];", "#[assert(a <= i)]; return data[i];"),
        "HUE-M009",
        "a <= i",
    );
}
