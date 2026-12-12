use hue::{Check, Session, Settings, native};
use std::path::PathBuf;

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let suffix = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("hue-adts-{}-{suffix}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn write(&self, name: &str, contents: &str) {
        std::fs::write(self.0.join(name), contents).unwrap();
    }

    fn check(&self, session: &mut Session) -> Check {
        session.check(&self.0.join("main.hue"), Settings::default())
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn products_nominal_sums_generic_arguments_and_empty_match_compile_together() {
    let project = Project::new();
    project.write(
        "main.hue",
        r"
        enum Never {}
        enum Item<T> { End, One(T), Pair { data: T, enabled: bool } }
        struct Result { count: i32, active: bool }
        fn impossible(stop: Never) -> i32 { match stop {} }
        fn read(item: Item<i32>) -> (i32, bool) {
            match item {
                Item::End => (0, false),
                Item::One(data) => (data, true),
                Item::Pair { data, enabled } => (data, enabled),
            }
        }
        fn extract(item: Item<i32>::One) -> i32 { item.0 }
        fn select<T: Copy>(item: Item<T>) -> Option<T> {
            match item {
                Item::One(data) => data,
                _ => None,
            }
        }
        fn main() -> i32 {
            let item: Item<i32>::One = Item::One(7);
            let sum: Item<i32> = item;
            let (count, active): (i32, bool) = read(sum);
            let copy = select(sum) ?? 0;
            let Result { count: checked, active: ok } = Result { count: count, active: active };
            if ok && checked == extract(item) && copy == count { 0 } else { 1 }
        }
    ",
    );
    let checked = project.check(&mut Session::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
}

#[test]
fn guards_requires_and_guarantees_prove_variants_across_calls() {
    let project = Project::new();
    project.write(
        "main.hue",
        r"
        enum Event { Quit, Damage(u32), Move { x: i32, y: i32 } }
        fn amount(event: Event::Damage) -> u32 { event.0 }
        fn guarded(event: Event) -> u32 {
            if event is Event::Damage { return amount(event); }
            0
        }
        fn required(event: Event) -> u32
            req: [event is Event::Damage]
        { amount(event) }
        fn make() -> Event
            ens: [result is Event::Damage]
        { Event::Damage(7) }
        fn main() -> i32 {
            let event: Event::Damage = make();
            let sum: Event = event;
            if guarded(sum) == required(sum) { 0 } else { 1 }
        }
    ",
    );
    let checked = project.check(&mut Session::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(checked.reports.iter().any(|report| {
        report
            .proven_sites
            .iter()
            .any(|site| site.code == "HUE-M099")
    }));
}

#[test]
fn invalid_patterns_narrowings_and_infinite_layouts_are_diagnosed() {
    for (body, expected) in [
        ("fn f(x: Data) { match x { Data::End => {} } }", "HUE-T017"),
        (
            "fn f(x: Data) { match x { _ => {}, Data::End => {} } }",
            "HUE-T017",
        ),
        ("fn f(x: Data) -> Data::Item { x }", "HUE-M099"),
        ("fn f() -> Data::Item { Data::End }", "HUE-M099"),
        ("fn f() -> Data::End { Data::Item(1) }", "HUE-M099"),
        (
            "fn f(mut x: Data) -> i32 { if x is Data::Item { let alias = &mut x; *alias = Data::End; let narrowed: Data::Item = x; return narrowed.0; } 0 }",
            "HUE-M099",
        ),
        ("enum Infinite { Next(Infinite) }", "HUE-T016"),
    ] {
        let project = Project::new();
        project.write(
            "main.hue",
            &format!("enum Data {{ End, Item(i32) }}\n{body}"),
        );
        let checked = project.check(&mut Session::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code == expected),
            "{body}\n{:#?}",
            checked.diagnostics
        );
    }
}

#[test]
fn variant_and_enum_trait_impls_use_existing_coherence_and_typed_receivers() {
    let project = Project::new();
    let source = r"
        enum Shape { Dot, Circle { radius: f32 }, Rect { width: f32, height: f32 } }
        trait Area { fn area(&self) -> f32; }
        impl Area for Shape {
            fn area(&self: Shape::Circle) -> f32 { 3.14159 * self.radius * self.radius }
            fn area(&self: Shape::Rect) -> f32 { self.width * self.height }
        }
        trait Visible { fn visible(self) -> bool; }
        impl Visible for Shape {
            fn visible(self) -> bool { !(self is Shape::Dot) }
        }
        fn surface<T: Area>(value: &T) -> f32 { value.area() }
        fn main() -> i32 {
            let circle: Shape::Circle = Shape::Circle { radius: 1.0 };
            let rect: Shape::Rect = Shape::Rect { width: 2.0, height: 3.0 };
            let widened: Shape = circle;
            if surface(&circle) > 3.0 && surface(&rect) == 6.0 && widened.visible() { 0 } else { 1 }
        }
    ";
    project.write("main.hue", source);
    let checked = project.check(&mut Session::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    project.write(
        "main.hue",
        &format!("{source}\nfn partial_is_not_total(x: Shape) -> f32 {{ surface(&x) }}"),
    );
    let checked = project.check(&mut Session::default());
    assert!(
        !checked.diagnostics.is_empty(),
        "a partial implementation supplied a total bound"
    );
    project.write(
        "main.hue",
        &format!("{source}\nimpl Area for Shape::Rect {{ fn area(&self) -> f32 {{ 0.0 }} }}"),
    );
    let checked = project.check(&mut Session::default());
    assert!(
        checked.diagnostics.iter().any(|d| d.code == "HUE-R009"),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn enum_layout_changes_invalidate_cached_callers() {
    let project = Project::new();
    project.write(
        "kinds.hue",
        r"
        export enum Event { Quit, Damage(i32) }
        export fn make() -> Event ens: [result is Event::Damage] { Event::Damage(7) }
    ",
    );
    project.write(
        "main.hue",
        r"
        use kinds::{Event, make};
        fn main() -> i32 {
            let damage: Event::Damage = make();
            if damage.0 == 7 { 0 } else { 1 }
        }
    ",
    );
    let mut session = Session::default();
    let initial = project.check(&mut session);
    assert!(initial.diagnostics.is_empty(), "{:#?}", initial.diagnostics);
    let warm = project.check(&mut session);
    assert_eq!(warm.cache.misses, 0);
    project.write(
        "kinds.hue",
        r"
        export enum Event { Damage(i32), Added { size: i64 }, Quit }
        export fn make() -> Event ens: [result is Event::Damage] { Event::Damage(7) }
    ",
    );
    let changed = project.check(&mut session);
    assert!(changed.diagnostics.is_empty(), "{:#?}", changed.diagnostics);
    assert!(changed.cache.misses > 0);
    let fresh = project.check(&mut Session::default());
    assert_eq!(changed.diagnostics, fresh.diagnostics);
    assert_eq!(changed.summaries, fresh.summaries);
}

#[test]
fn data_equality_uses_live_payloads_and_nominal_tags() {
    let project = Project::new();
    project.write(
        "main.hue",
        r"
        enum Event { Quit, Pair(i32, bool), Code(i32) }
        fn main() -> i32 {
            let value: Event::Pair = Event::Pair(7, true);
            let same: Event = Event::Pair(7, true);
            let different = Event::Pair(7, false);
            #assert value == same;
            #assert value != different;
            #assert value != Event::Code(7);
            #assert value != Event::Quit;
            if value == same && value != different { 0 } else { 1 }
        }
    ",
    );
    let checked = project.check(&mut Session::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked, true, false).is_ok());
}
