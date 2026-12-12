use hue::{Session, Settings};
use std::{fs, path::PathBuf, time::SystemTime};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "hue-existential-type-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, source: &str) -> PathBuf {
        let path = self.0.join("main.hue");
        fs::write(&path, source).unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn existential_arrays_dispatch_valid_postcondition_bearing_implementations() {
    let project = Fixture::new();
    let entry = project.write(
        r#"
trait Measured {
    fn measure(self: &Self, minimum: i32) -> i32
        ens: [result >= minimum]
       ;
}
struct Circle { radius: i32 }
struct Rectangle { width: i32, height: i32 }
impl Measured for Circle {
    fn measure(self: &Circle, minimum: i32) -> i32 {
        if (*self).radius >= minimum { (*self).radius } else { minimum }
    }
}
impl Measured for Rectangle {
    fn measure(self: &Rectangle, minimum: i32) -> i32 {
        if (*self).width >= minimum { (*self).width } else { minimum }
    }
}
fn read(shape: &Measured) -> i32 { shape.measure(5) }
fn selected(items: &[&Measured], index: usize) -> i32 {
    if index < items.len() { return read(items[index]); }
    0
}
fn main() -> i32 {
    let circle = Circle { radius: 3 };
    let rectangle = Rectangle { width: 9, height: 2 };
    let items: [&Measured; 2] = [&circle, &rectangle];
    selected(&items, 1)
}
"#,
    );
    let check = Session::default().check(&entry, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
}

#[test]
fn a_trait_reference_cannot_hide_an_invalid_implementation_contract() {
    let project = Fixture::new();
    let entry = project.write(
        r#"
trait Measured {
    fn measure(self: &Self) -> i32 ens: [result >= 2];
}
struct Circle { radius: i32 }
impl Measured for Circle {
    fn measure(self: &Circle) -> i32 { 1 }
}
fn main() -> i32 {
    let circle = Circle { radius: 3 };
    let shape: &Measured = &circle;
    shape.measure()
}
"#,
    );
    let check = Session::default().check(&entry, Settings::default());
    assert!(
        check
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "HUE-M009"
                && diagnostic.status.as_deref() == Some("VIOLATION")),
        "{:#?}",
        check.diagnostics
    );
}

#[test]
fn rejects_trait_reference_positions_without_a_checked_representation() {
    let project = Fixture::new();
    let prefix = "trait Shape { fn measure(self: &Self) -> i32; }";
    for suffix in [
        "fn reject(value: Option<Shape>) {}",
        "fn reject(value: &mut Shape) {}",
        "fn reject(value: ^Shape) {}",
        "fn reject(value: @[Shape]) {}",
        "fn reject(value: [&Shape; 2]) {}",
        "fn reject(value: &Shape) -> &Shape { value }",
        "struct Holder { entry: &Shape } fn main() {}",
    ] {
        let entry = project.write(&format!("{prefix} {suffix}"));
        let check = Session::default().check(&entry, Settings::default());
        assert!(
            check
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "HUE-T047"),
            "{suffix}\n{:#?}",
            check.diagnostics
        );
    }
}
