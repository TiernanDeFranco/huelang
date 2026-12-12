use hue::{Check, Session, Settings, native};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

struct Fixture(PathBuf);

impl Fixture {
    fn check(source: &str) -> Check {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "hue-option-variants-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        let entry = fixture.0.join("main.hue");
        fs::write(&entry, source).unwrap();
        Session::default().check(&entry, Settings::default())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn exact_options_support_generic_copy_extraction_and_widening() {
    let check = Fixture::check(
        r"
        fn borrowed(value: &Option<i32>::Some) -> i32 {
            value.inner()
        }
        fn extract<T: Copy>(value: Option<T>::Some) -> T {
            value.inner()
        }
        fn update(value: &mut Option<i32>::Some, replacement: i32) {
            value.0 = replacement;
        }
        fn widen(value: Option<i32>::None) -> Option<i32>
            ens: [result is Option::None]
        {
            value
        }
        fn from_ref(value: &Option<i32>) -> i32 {
            if (*value) is Option::Some {
                let exact: Option<i32>::Some = *value;
                exact.inner()
            } else {
                0
            }
        }
        fn main() -> i32 {
            let mut value: Option<i32>::Some = Option::Some(3);
            update(&mut value, 3);
            let first = borrowed(&value);
            let second = extract(value);
            let parent: Option<i32> = value;
            let third = from_ref(&parent);
            let absent: Option<i32>::None = Option::None;
            if widen(absent) == Option::None && first == second && second == third { 0 } else { 1 }
        }
        ",
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(native::emit(&check).is_ok());
    assert!(native::emit_cranelift(&check, true, false).is_ok());
}

#[test]
fn verified_option_extraction_does_not_emit_a_branch() {
    let check = Fixture::check(
        r"
        fn extract(value: Option<i32>) -> i32
            req: [value is Option::Some]
        {
            let exact: Option<i32>::Some = value;
            exact.inner()
        }
        fn main() -> i32 { extract(Option::Some(0)) }
        ",
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let c = native::emit(&check).unwrap();
    assert!(c.units.iter().all(|unit| !unit.contains("if (")));
    let clif = native::emit_cranelift(&check, true, true).unwrap();
    assert!(!clif.code.ir.unwrap().contains("brif"));
}

#[test]
fn matching_exact_options_covers_only_their_known_variant() {
    let valid = Fixture::check(
        r"
        fn one_arm(value: Option<i32>::Some) -> i32 {
            match value { Option::Some(n) => n }
        }
        fn main() -> i32 {
            let value: Option<i32>::Some = Option::Some(0);
            one_arm(value)
        }
        ",
    );
    assert!(valid.diagnostics.is_empty(), "{:#?}", valid.diagnostics);
    let invalid = Fixture::check(
        r"
        fn impossible_arm(value: Option<i32>::Some) -> i32 {
            match value { Option::None => 0, Option::Some(n) => n }
        }
        ",
    );
    assert!(
        invalid
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-T017"),
        "{:#?}",
        invalid.diagnostics
    );
}

#[test]
fn exact_option_narrowing_cannot_assume_or_keep_an_invalid_tag() {
    for (source, code) in [
        (
            "fn bad(value: Option<i32>) -> Option<i32>::None { value }",
            "HUE-M099",
        ),
        (
            "fn bad(value: Option<i32>) -> i32 { let exact: Option<i32>::Some = value; exact.inner() }",
            "HUE-M006",
        ),
        (
            "fn bad(value: Option<i32>::None) -> i32 { value.inner() }",
            "HUE-T007",
        ),
        (
            "fn bad(value: &mut Option<i32>::Some) { *value = Option::None; }",
            "HUE-M006",
        ),
        ("fn bad(value: Option<@i32>::Some) {}", "HUE-T016"),
        (
            "fn bad(mut value: Option<i32>) -> i32 { if value is Option::Some { let alias = &mut value; *alias = Option::None; let exact: Option<i32>::Some = value; exact.inner() } else { 0 } }",
            "HUE-M006",
        ),
    ] {
        let check = Fixture::check(source);
        assert!(
            check.diagnostics.iter().any(|error| error.code == code),
            "{source}\n{:#?}",
            check.diagnostics
        );
    }
}
