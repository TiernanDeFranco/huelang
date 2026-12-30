use hue::{Session, Settings};
use std::{fs, sync::atomic::{AtomicUsize, Ordering}};
static NEXT: AtomicUsize = AtomicUsize::new(0);
fn check(source: &str) -> hue::Check {
    let directory = std::env::temp_dir().join(format!("hue-lend-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&directory).unwrap();
    let path=directory.join("main.hue");
    fs::write(&path, source).unwrap();
    let result = Session::one_shot().check(&path, Settings::default());
    let _ = fs::remove_file(&path);
    let _ = fs::remove_dir(&directory);
    result
}
const FULL: &str = include_str!("../examples/lent_callbacks/main.hue");

#[test]
fn synchronous_lending_proves_callback_without_proving_foreign_implementation() {
    let source = FULL.replace("use C \"lender.c\";", "");
    let result = check(&source);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let update = result.functions.iter().find(|f| f.signature.name == "update" || f.signature.name.ends_with("::update")).expect("verified callback");
    assert_eq!(result.summaries[update.id].status, hue::VerificationStatus::Verified);
    assert!(!result.summaries[update.id].assumes_foreign_contracts);
    let main = result.functions.iter().find(|f| f.signature.name == "main" || f.signature.name.ends_with("::main")).expect("caller");
    assert!(result.summaries[main.id].assumes_foreign_contracts);
}

#[test]
fn synchronous_lending_rejects_unproved_or_unmodeled_access() {
    let source = FULL.replace("use C \"lender.c\";", "");
    for modified in [
        source.replace("Lend(cb, env)", "Call(cb)"),
        source.replace("Read(env), Write(env), Lend", "Read(env), Lend"),
        source.replace("Lend(cb, env)", "Lend(env, cb)"),
        source.replace("req: [Disjoint(state, 1, env, 1)]", "req: [Disjoint(state, 1, env, 1), (*env).amount == 2]"),
        source.replace("req: [Disjoint(state, 1, env, 1)]", ""),
        source.replace("(*env).observed = (*state).hits;", "let one = [0]; (*env).observed = one[1];"),
        source.replace("struct Environment { amount: i32, observed: i32 }", "struct Environment { amount: i32, observed: i32, address: ^mut i32 }"),
    ] {
        let result = check(&modified);
        assert!(!result.diagnostics.is_empty(), "{modified}");
    }
}

#[test]
fn disjoint_closed_object_parameters_require_distinct_full_objects() {
    let source = r#"
#[abi(C)]
struct State { hits: i32 }
fn update(a: &mut State, b: &mut State) req: [Disjoint(a, 1, b, 1)] {
    (*a).hits=42;
    (*b).hits=7;
}
fn main() {
    let mut a=State { hits:0 };
    let mut b=State { hits:0 };
    update(&mut a, &mut b);
}
"#;
    let good = check(source);
    assert!(good.diagnostics.is_empty(), "{:#?}", good.diagnostics);
    let alias = check(&source.replace("update(&mut a, &mut b)", "update(&mut a, &mut a)"));
    assert!(!alias.diagnostics.is_empty(), "aliased writable arguments accepted");
    let tiny = check(&source.replace("Disjoint(a, 1, b, 1)", "Disjoint(a, 0, b, 1)"));
    assert!(!tiny.diagnostics.is_empty(), "zero extent established false isolation");
}

const THUNK_BODY: &str = r#"(state, env) => {
    let amount = (*env).amount;
    if (*state).hits == 40 && amount == 2 { (*state).hits = 42; };
    (*env).observed = (*state).hits;
    (*state).hits
}"#;

#[test]
fn native_lending_generates_independently_verified_arrow_thunk() {
    let source=FULL.replace("use C \"lender.c\";", "")
        .replace("lend(update, &mut env)", &format!("lend({THUNK_BODY}, &mut env)"));
    let result=check(&source);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let thunk=result.functions.iter().find(|f| f.signature.name.contains("<lend-arrow:")).expect("generated thunk");
    assert_eq!(result.summaries[thunk.id].status, hue::VerificationStatus::Verified);
    assert!(!result.summaries[thunk.id].assumes_foreign_contracts);
}

#[test]
fn native_arrow_rejects_unpacked_lexical_capture() {
    let source=FULL.replace("use C \"lender.c\";", "")
        .replace("let result = lend(update, &mut env);",
            &format!("let amount = 2; let result = lend({}, &mut env);", THUNK_BODY.replace("let amount = (*env).amount;", "")));
    let result=check(&source);
    assert!(result.diagnostics.iter().any(|d| d.message.contains("captures an enclosing local")), "{:#?}", result.diagnostics);
}

#[test]
fn native_lend_macro_creates_a_private_hygienic_environment() {
    let source=FULL.replace("use C \"lender.c\";", "")
        .replace("fn main() -> i32 {", r#"
fn make_environment(amount:i32)->Environment { Environment { amount:amount, observed:0 } }
macro visit {
    ($amount:expr,$callback:expr) => {{
        let mut temporary=make_environment($amount);
        lend($callback,&mut temporary)
    }}
}
fn main() -> i32 {"#)
        .replace("let mut env = Environment { amount: 2, observed: 0 };", "let temporary = 2;")
        .replace("lend(update, &mut env)", &format!("#visit[temporary, {THUNK_BODY}]"))
        .replace("result == 42 && env.observed == 42", "result == 42 && temporary == 2");
    let result=check(&source);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert!(result.functions.iter().any(|f| f.signature.name.contains("<lend-arrow:")));
}

#[test]
fn native_scoped_loan_lexical_capture() {
    let source = include_str!("../examples/scoped_native_loan/main.hue").replace("\r\n", "\n").replace("use C \"lender.c\";", "");
    let result = check(&source);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
}

#[test]
fn native_scoped_loan_refusals() {
    let source = include_str!("../examples/scoped_native_loan/main.hue").replace("\r\n", "\n").replace("use C \"lender.c\";", "");
    for invalid in [
        source.replace("close_state(loan);", ""),
        source.replace("close_state(loan);", "close_state(loan); close_state(loan);"),
        source.replace("let result = ($callback)(loan.as_mut());", "let result = ($callback)(loan.as_mut()); let other = open_state(1);"),
        source.replace("if !loan.is_null()", "if true"),
        source.replace("let result = ($callback)(loan.as_mut());\n            close_state(loan);", "let s = loan.as_mut(); close_state(loan); let result = (*s).hits;"),
        source.replace("Loan(close_state)", ""),
        source.replace("EndLoan(state)", "Read(state)"),
    ] {
        assert_ne!(invalid, source, "negative fixture mutation must change the source");
        let result = check(&invalid);
        assert!(!result.diagnostics.is_empty(), "Invalid accepted: {invalid}");
    }
}


#[test]
fn native_scoped_loan_rejects_escape_and_unmodeled_calls() {
    let prefix = r#"
#[abi(C)]
struct State { hits: i32 }
trusted ffi fn open_state(enabled:i32) -> ^mut State effects: [Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects: [EndLoan(state)];
trusted ffi fn other_close(state:^mut State) effects: [EndLoan(state)];
trusted ffi fn read_state()->i32 effects: [];
fn helper()->i32 { read_state() }
"#;
    for body in [
        "if !loan.is_null() { let borrowed = loan.as_mut(); close_state(loan); let x = (*borrowed).hits; };",
        "if !loan.is_null() { let borrowed = loan.as_mut(); let array = [borrowed]; close_state(loan); };",
        "if !loan.is_null() { let borrowed = loan.as_mut(); let raw = ^mut *borrowed; let list = [raw]; close_state(loan); };",
        "if !loan.is_null() { let x = helper(); close_state(loan); };",
        "if !loan.is_null() { let x = read_state(); close_state(loan); };",
        "if !loan.is_null() { other_close(loan); };",
        "if !loan.is_null() { let visitor = (s) => { return; }; close_state(loan); };",
    ] {
        let result = check(&format!("{prefix} fn main() {{ let loan = open_state(1); {body} }}"));
        assert!(!result.diagnostics.is_empty(), "Invalid accepted: {body}");
    }
}


#[test]
fn native_scoped_loan_accepts_only_independent_local_helpers() {
    let prefix = r#"
#[abi(C)]
struct State { hits:i32 }
trusted ffi fn open_state(enabled:i32) -> ^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(state:^mut State) effects:[EndLoan(state)];
trusted ffi fn read_state()->i32 effects:[];
fn total(s:&State)->i32 { (*s).hits }
fn update(s:&mut State, amount:i32)->i32 {
    if (*s).hits == 40 && amount == 2 { (*s).hits=42; };
    (*s).hits
}
fn helper()->i32 { 2 }
fn main()->i32 {
    let loan = open_state(1);
    if !loan.is_null() {
        let s = loan.as_mut();
        let value = update(s, helper());
        let read = total(&*s);
        close_state(loan);
        if value == read { 0 } else { 1 }
    } else { 1 }
}
"#;
    let checked=check(prefix);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let directory = std::env::temp_dir().join(format!("hue-loan-edit-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&directory).unwrap();
    let path=directory.join("main.hue");
    fs::write(&path,prefix).unwrap();
    let mut session=Session::default();
    assert!(session.check(&path,Settings::default()).diagnostics.is_empty());
    let changed=prefix.replace("fn helper()->i32 { 2 }", "fn helper()->i32 { read_state() }");
    fs::write(&path,&changed).unwrap();
    let warm=session.check(&path,Settings::default());
    let cold=Session::one_shot().check(&path,Settings::default());
    assert!(!warm.diagnostics.is_empty());
    assert_eq!(warm.diagnostics,cold.diagnostics);
    let _=fs::remove_file(&path); let _=fs::remove_dir(&directory);
    for bad in [
        prefix.replace("fn helper()->i32 { 2 }", "fn helper()->i32 { read_state() }"),
        prefix.replace("let read = total(&*s);\n        close_state(loan);", "close_state(loan); let read = total(&*s);"),
        prefix.replace("fn total(s:&State)->i32 { (*s).hits }", "fn total(s:&State)->i32 { #[trust((*s).hits >= 0, reason=\"native side assumptions\")]; (*s).hits }"),
    ] {
        assert_ne!(bad, prefix);
        let result=check(&bad);
        assert!(!result.diagnostics.is_empty(), "Accepted non-independent helper: {bad}");
    }
}
