use hue::{Session, Settings};
use std::{fs, sync::atomic::{AtomicUsize, Ordering}};

static ID: AtomicUsize = AtomicUsize::new(0);
fn check(source: &str) -> Vec<hue::diag::Diagnostic> {
    let path = std::env::temp_dir().join(format!("hue-arrow-{}-{}-{}.hue", std::process::id(), ID.fetch_add(1, Ordering::Relaxed), "fixture"));
    fs::write(&path, source).unwrap();
    let result = Session::one_shot().check(&path, Settings::default());
    let _ = fs::remove_file(&path);
    result.diagnostics
}

const SOURCE: &str = r#"
macro apply {
    ($value: expr, $callback: expr) => { ($callback)($value) }
}
struct Counter { hits: i32 }
fn main() -> i32 {
    let bonus = 2;
    let x = 40;
    let result = ((x, y) => x + y)(bonus, x);
    let mut counter = Counter { hits: 0 };
    #apply[&mut counter, (s: &mut Counter) => { (*s).hits = result; }];
    let actual = #apply[&counter, (s) => (*s).hits];
    if actual == 42 && x == 40 { 0 } else { 1 }
}
"#;

#[test]
fn scoped_arrow_callbacks_capture_infer_and_mutate() {
    let diagnostics = check(SOURCE);
    assert!(diagnostics.is_empty(), "{diagnostics:#?}");
}

#[test]
fn scoped_arrow_callbacks_do_not_escape_or_skip_verification() {
    for source in [
        "fn main() { let f = (a) => a; }",
        "fn main() { let x = ((a, b) => a)(1); }",
        "fn main() { let x = ((a: bool) => a)(1); }",
        "fn main() { let x = ((a, a) => a)(1,2); }",
        "fn main() { let x = ((a) => { let data = [0]; data[1] })(1); }",
        "fn main() { let x = (() => { return; })(); }",
        "fn main() { loop { (() => { break; })(); break; } }",
        "fn main() { let p = ((a: i32) => &a)(42); let x = *p; }",
    ] {
        let diagnostics = check(source);
        assert!(!diagnostics.is_empty(), "{source}");
    }
}

#[test]
fn definition_written_let_is_hygienic_and_scoped() {
    let source=r#"
macro apply {
    ($value:expr, $callback:expr) => {{
        let mut env = $value;
        env = env + 1;
        ($callback)(env)
    }}
}
macro nested {
    ($value:expr) => {{
        let x = $value;
        let y = { let x = x + 1; x };
        x + y
    }}
}
fn main()->i32 {
    let env = 40;
    let result = #apply[1, (v)=>v+env];
    let nested_value = #nested[20];
    if result==42 && env==40 && nested_value==41 { 0 } else { 1 }
}
"#;
    let diagnostics=check(source);
    assert!(diagnostics.is_empty(), "{diagnostics:#?}");
}

#[test]
fn unsafe_or_ambiguous_template_binders_are_rejected() {
    for source in [
        "macro bad { ($a:expr) => {{ let (x,y) = $a; x }} } fn main(){let a=#bad[(1,2)];}",
        "macro bad { ($a:expr) => {{ let x: i32 = $a; x }} } fn main(){let a=#bad[1];}",
        "macro bad { ($a:expr) => {{ let x = $a }} } fn main(){let a=#bad[1];}",
    ] {
        let diagnostics=check(source);
        assert!(!diagnostics.is_empty(), "{source}");
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(target_os = "windows", target_os = "linux")))]
fn pinned_owner_scope_lowers_to_identical_native_ir_as_direct_mutation() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/owner_scope_fast_path/main.hue");
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["ir", path, "--cranelift", "--release"]).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let text=String::from_utf8(result.stdout).unwrap().replace("\r\n", "\n");
    let body=|marker:&str| -> &str {
        let start=text.find(marker).expect("exported function marker");
        let first=text[start..].find("{\n").expect("body start")+start+2;
        let last=text[first..].find("\n}").expect("body end")+first;
        &text[first..last]
    };
    let direct=body("; direct (direct)");
    let scoped=body("; scoped (scoped)");
    assert_eq!(direct,scoped,"owner closure introduced non-equivalent IR");
    assert!(!scoped.contains("call "),"owner closure generated an indirect/native call");
    assert!(!scoped.contains("explicit_slot"),"owner closure created runtime storage");
    assert_eq!(scoped.matches("store ").count(),1);
}

#[test]
fn inherent_associated_constructor_inside_macro_input_does_not_panic() {
    let src=r#"
use std::time::Duration;
macro identity { ($value:expr) => {$value} }
fn main()->i32 {
    let duration=#identity[Duration::millis(5)];
    if duration.as_nanos()==5000000 {0}else{1}
}
"#;
    let diagnostics=check(src);
    assert!(diagnostics.is_empty(), "{diagnostics:#?}");
}
