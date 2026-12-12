use hue::{Session, Settings};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

const TYPES: &str = "
trait Shape { fn measure(self: &Self) -> i32; }
struct Circle { radius: i32 }
impl Shape for Circle {
    fn measure(self: &Circle) -> i32 { (*self).radius }
}
";

fn check(source: &str) -> hue::Check {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let path: PathBuf = std::env::temp_dir().join(format!(
        "hue-trait-owner-{}-{}.hue",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&path, format!("{TYPES}\n{source}")).unwrap();
    let result = Session::default().check(&path, Settings::default());
    fs::remove_file(path).unwrap();
    result
}

#[test]
fn the_borrow_follows_the_allocation_across_a_move() {
    let check = check(
        "
        fn read(value: &Shape) -> i32 { value.measure() }
        @fn main() -> i32 {
            let pending = try_alloc@(Circle { radius: 4 });
            if pending == None { return 0; }
            let owner: @Shape = pending.inner();
            let borrowed: &Shape = &*owner;
            let relocated = owner;
            let radius = read(borrowed);
            ~relocated;
            radius
        }
    ",
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
}

#[test]
fn a_borrow_cannot_dispatch_after_early_or_scope_exit_destruction() {
    for (body, code) in [
        (
            "let borrowed = &*owner; let moved = owner; ~moved; borrowed.measure()",
            "HUE-M003",
        ),
        (
            "let moved = owner; ~moved; let borrowed = &*owner; borrowed.measure()",
            "HUE-M003",
        ),
        (
            "let borrowed = &*owner; let value = { let moved = owner; 0 }; borrowed.measure()",
            "HUE-M003",
        ),
    ] {
        let check = check(&format!(
            "
            @fn main() -> i32 {{
                let pending = try_alloc@(Circle {{ radius: 4 }});
                if pending == None {{ return 0; }}
                let owner: @Shape = pending.inner();
                {body}
            }}
        "
        ));
        assert!(
            check.diagnostics.iter().any(|d| d.code == code),
            "{body}\n{:#?}",
            check.diagnostics
        );
    }
}

#[test]
fn a_conversion_cannot_fabricate_an_implementation() {
    let check = check(
        "
        @fn main() {
            let pending = try_alloc@(5);
            if pending != None {
                let owner: @Shape = pending.inner();
                ~owner;
            }
        }
    ",
    );
    assert!(
        check
            .diagnostics
            .iter()
            .any(|d| d.message.contains("implementation")),
        "{:#?}",
        check.diagnostics
    );
}

#[test]
fn owned_erasure_is_local_and_read_only() {
    for source in [
        "fn take(owner: @Shape) { ~owner; }",
        "@fn bad() -> @Shape { @Circle { radius: 4 } }",
        "struct Bag { owner: @Shape } fn main() {}",
        "fn take(owner: Option<@Shape>) {}",
        "fn take(owners: [@Shape; 2]) {}",
        "fn take(owners: @[&Shape]) {}",
    ] {
        let check = check(source);
        assert!(
            check.diagnostics.iter().any(|d| d.code == "HUE-T047"),
            "{source}\n{:#?}",
            check.diagnostics
        );
    }
}

#[test]
fn hosted_allocation_rejects_extended_alignment() {
    let check = check(
        "
        [#align: { 32 }] struct Overaligned { marker: u8 }
        @fn main() {
            let value = try_alloc@(Overaligned { marker: 4 });
        }
    ",
    );
    assert!(
        check
            .diagnostics
            .iter()
            .any(|d| d.code == "HUE-P001" && d.message.contains("16 bytes")),
        "{:#?}",
        check.diagnostics
    );
}
