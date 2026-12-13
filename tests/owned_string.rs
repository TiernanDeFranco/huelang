use hue::{Session, Settings};
use std::path::{Path, PathBuf};

fn example(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(path)
}

#[test]
fn fallible_growth_and_owned_copy_verify() {
    for name in [
        "owned_string/main.hue",
        "owned_string/custom_allocator.hue",
        "inline_string/main.hue",
    ] {
        let check = Session::default().check(&example(name), Settings::default());
        assert!(
            check.diagnostics.is_empty(),
            "{name}: {:#?}",
            check.diagnostics
        );
    }
}

#[test]
fn invalidated_and_escaping_views_are_rejected() {
    for (name, code, detail) in [
        ("owned_string/after_growth_fail.hue", "HUE-M003", "relocate"),
        (
            "owned_string/after_destroy_fail.hue",
            "HUE-M003",
            "destroyed",
        ),
        (
            "owned_string/escaping_view_fail.hue",
            "HUE-M004",
            "outside the caller",
        ),
        (
            "inline_string/escaping_view_fail.hue",
            "HUE-M004",
            "outside the caller",
        ),
        (
            "inline_string/replaced_backing_fail.hue",
            "HUE-M003",
            "Writing the backing bytes",
        ),
    ] {
        let check = Session::default().check(&example(name), Settings::default());
        assert!(
            check.diagnostics.iter().any(|item| {
                item.code == code && item.known.iter().any(|known| known.contains(detail))
            }),
            "{name}: {:#?}",
            check.diagnostics
        );
    }
}

#[test]
fn constructors_check_utf8_capacity_and_allocation_effects() {
    let accepted = r#"
        use std::alloc::Refuse;
        use std::string::String;

        @fn main() {
            let invalid: [u8; 4] = [240, 128, 128, 128];
            let unchecked = String::from_bytes@(&invalid);
            #assert[unchecked == None];
            let too_large = String::with_capacity@(18446744073709551615);
            #assert[too_large == None];
            {
                #allocator[Refuse]
                let refused = String::with_capacity@(1);
                #assert[refused == None];
                let empty = String::with_capacity@(0);
                #assert[empty != None];
                let owner = empty.inner();
                let length = owner.len();
                let capacity = owner.capacity();
                #assert[length == 0 && capacity == 0];
            }
        }
    "#;
    let rejected = [
        (
            "use std::string::String; fn main() { let owner = String::from@(\"text\"); }",
            "HUE-M018",
        ),
        (
            "use std::string::String; @fn main() { let owner = String::from(\"text\"); }",
            "HUE-T018",
        ),
        (
            "use std::string::String; fn fake(value: String) {}",
            "HUE-T015",
        ),
    ];

    let entry = example("owned_string/main.hue");
    let check = Session::check_entry_text(
        &entry,
        Settings::default(),
        &Default::default(),
        accepted.into(),
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    for (source, code) in rejected {
        let check = Session::check_entry_text(
            &entry,
            Settings::default(),
            &Default::default(),
            source.into(),
        );
        assert!(
            check.diagnostics.iter().any(|item| item.code == code),
            "{source}: {:#?}",
            check.diagnostics
        );
    }
}
