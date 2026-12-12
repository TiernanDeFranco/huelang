use hue::{Check, Session, Settings, native};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "hue-variant-methods-{}-{nonce}-{id}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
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

const EVENTS: &str = r"
    enum Event<T> { Quit, Data(T), Move { x: f32, y: f32 } }

    impl<T> Event<T>::Quit {
        export fn is_terminal(&self) -> bool ens: [result] { true }
    }
    impl<T> Event<T>::Data {
        export fn inner(self) -> T { self.0 }
        fn replace(&mut self, value: T) { self.0 = value; }
    }
    impl<T> Event<T>::Move {
        export fn x(&self) -> f32 { self.x }
        fn update_x(&mut self, x: f32) { self.x = x; }
    }
";

#[test]
fn all_forms_admit_generic_inherent_methods_and_real_receivers() {
    let project = Project::new();
    project.write(
        "main.hue",
        &format!(
            "{EVENTS}\n{}",
            r"
        fn terminal(outcome: &Event<u32>::Quit) -> bool { outcome.is_terminal() }
        fn extract<T: Copy>(data: Event<T>::Data) -> T { data.inner() }
        fn main() -> i32 {
            let stop: Event<u32>::Quit = Event::<u32>::Quit;
            let mut value: Event<i32>::Data = Event::<i32>::Data(4);
            value.replace(7);
            let mut moved: Event<bool>::Move = Event::Move { x: 1.0, y: 2.0 };
            moved.update_x(5.0);
            let list: [Event<i32>::Data; 1] = [value];
            let stopped = terminal(&stop);
            #assert stopped;
            if extract(list[0]) == 7 && moved.x() == 5.0 { 0 } else { 1 }
        }
    "
        ),
    );
    let checked = project.check(&mut Session::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked, true, false).is_ok());
}

#[test]
fn a_guard_enables_partial_dispatch_only_for_covered_tags() {
    let project = Project::new();
    let source = r"
        enum State { Ascending(i32), Missing, Descending(i32) }
        impl State::Ascending {
            fn value(&self) -> i32 { self.0 }
        }
        impl State::Descending {
            fn value(&self) -> i32 { self.0 }
        }
        fn route(state: State) -> i32
            req: [state is State::Ascending || state is State::Descending]
        { state.value() }
        fn main() -> i32 {
            if route(State::Descending(42)) == 42 { 0 } else { 1 }
        }
    ";
    project.write("main.hue", source);
    let checked = project.check(&mut Session::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked, true, false).is_ok());

    project.write(
        "main.hue",
        &format!("{source}\nfn uncovered(state: State) -> i32 {{ state.value() }}"),
    );
    let checked = project.check(&mut Session::default());
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|d| d.code.starts_with("HUE-M")),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checked_methods_keep_visibility_contracts_and_mutability() {
    let project = Project::new();
    project.write(
        "event.hue",
        r"
        export enum Event { End, Data(i32) }
        impl Event::Data {
            fn private_value(self) -> i32 { self.0 }
            export fn needs_positive(self) -> i32 req: [self.0 > 0] { self.0 }
            export fn change(&mut self) { self.0 = 5; }
        }
    ",
    );
    for (source, expected) in [
        (
            "fn fail(item: Event::Data) -> i32 { item.private_value() }",
            "HUE-T002",
        ),
        (
            "fn fail() -> i32 { let item: Event::Data = Event::Data(0); item.needs_positive() }",
            "HUE-M009",
        ),
        ("fn fail(item: &Event::Data) { item.change(); }", "HUE-T007"),
    ] {
        project.write("main.hue", &format!("use event::Event;\n{source}"));
        let checked = project.check(&mut Session::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code == expected),
            "{source}\n{:#?}",
            checked.diagnostics
        );
    }
}

#[test]
fn exact_inherent_and_parent_methods_have_stable_precedence_after_edits() {
    let project = Project::new();
    let declaration = r"
        export enum Mode { Ready, Busy }
        impl Mode { export fn rank(self) -> i32 ens: [result == 1] { 1 } }
    ";
    project.write("mode.hue", declaration);
    project.write(
        "main.hue",
        r"
        use mode::Mode;
        fn rank(mode: Mode) -> i32 { mode.rank() }
        fn rank_ready(mode: Mode::Ready) -> i32 { mode.rank() }
        fn main() -> i32 {
            let ready: Mode::Ready = Mode::Ready;
            if rank(ready) == 1 && rank_ready(ready) == 1 { 0 } else { 1 }
        }
    ",
    );
    let mut session = Session::default();
    let checked = project.check(&mut session);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    project.write("mode.hue", &format!("{declaration}\nimpl Mode::Ready {{ export fn rank(self) -> i32 ens: [result == 2] {{ 2 }} }}"));
    let edited = project.check(&mut session);
    assert!(edited.diagnostics.is_empty(), "{:#?}", edited.diagnostics);
    let cold = project.check(&mut Session::default());
    assert_eq!(edited.diagnostics, cold.diagnostics);
    assert_eq!(edited.summaries, cold.summaries);
}
