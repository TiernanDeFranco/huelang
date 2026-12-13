use hue::{Check, Session, Settings, native};
use std::path::Path;

fn check(source: &str) -> Check {
    let entry =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pass/native_cranelift_scalar.hue");
    Session::one_shot().check_edited_entry(
        &entry,
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

#[test]
fn nested_owners_transfer_by_value_on_both_backends() {
    let result = check(include_str!("../examples/owning_records/main.hue"));
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    native::emit(&result).unwrap();
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    native::emit_cranelift(&result, false, false).unwrap();
}

#[test]
fn nested_optional_headers_exist_without_reachable_constructors() {
    let result = check(
        r#"
use std::collections::HashMap;
use std::string::String;
struct Pending { text: Option<@String>, table: Option<HashMap<i32>>, boxed: Option<@i32> }
fn present(item: Pending) -> bool {
    item.text != None || item.table != None || item.boxed != None
}
fn main() -> i32 {
    let item = Pending { text: None, table: None, boxed: None };
    if present(item) { 1 } else { 0 }
}
"#,
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let c = native::emit(&result).unwrap();
    assert!(c.header.contains("hue_owned_string"));
    assert!(c.header.contains("hue_hash_map"));
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    native::emit_cranelift(&result, false, false).unwrap();
}

#[test]
fn nested_owners_retain_move_and_lifetime_guards() {
    for (source, code) in [
        (
            r#"
struct Job { token: @i32 }
fn replace(first: Job, second: Job) {
    let mut occupied = first;
    occupied = second;
}
fn main() {}
"#,
            "HUE-M008",
        ),
        (
            r#"
struct Job { token: @i32 }
fn extract(job: Job) -> @i32 { job.token }
fn main() {}
"#,
            "HUE-M090",
        ),
        (
            r#"
use std::string::String;
struct Job { text: @String }
fn leak(job: Job) -> string { job.text.as_string() }
fn main() {}
"#,
            "HUE-M004",
        ),
    ] {
        let result = check(source);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == code),
            "expected {code}\n{source}\n{:#?}",
            result.diagnostics,
        );
    }
}
