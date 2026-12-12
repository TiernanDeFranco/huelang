use hue::{Check, Session, Settings, VerificationStatus, native};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root =
            std::env::temp_dir().join(format!("hue-iterator-{}-{nonce}-{id}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        fixture.write("main", source);
        fixture
    }

    fn write(&self, module: &str, source: &str) {
        fs::write(self.0.join(format!("{module}.hue")), source).unwrap();
    }

    fn check(&self, session: &mut Session) -> Check {
        session.check(&self.0.join("main.hue"), Settings::default())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn for_accepts_cursors_and_temporary_arrays() {
    let fixture = Fixture::new(
        r"
        use std::iter::range;
        fn values(called: &mut bool) -> std::iter::Range {
            *called = !*called;
            range(0, 4)
        }
        fn main() -> i32 {
            let mut called = false;
            let mut first = false;
            for value in values(&mut called) {
                if value == 0 { continue; }
                if value == 2 { break; }
                if value == 1 { first = true; }
            }
            for impossible in range(4, 4) {
                return 99;
            }
            let mut correct = false;
            for (index, value) in range(7, 9).enumerate() {
                if index == 1 && value == 8 { correct = true; }
            }
            for (value, limit) in [(10, 13), (14, 13)] {
                if value > limit && correct && first && called { return 17; }
            }
            1
        }
        ",
    );
    let result = fixture.check(&mut Session::default());
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let main = result
        .functions
        .iter()
        .position(|f| f.signature.name == "main")
        .unwrap();
    assert_eq!(result.summaries[main].status, VerificationStatus::Verified);
    native::emit(&result).unwrap();
    native::emit_cranelift(&result, true, false).unwrap();
}

#[test]
fn for_requires_the_standard_protocol_and_keeps_memory_checks() {
    let fixture = Fixture::new(
        r"
        use std::iter::Iterator;
        trait IntoIterator<I> { fn into_iter(self) -> I; }
        struct Fake { member: u8 }
        impl IntoIterator<Fake> for Fake { fn into_iter(self) -> Fake { self } }
        fn read() { for value in Fake { member: 0 } {} }
        ",
    );
    let mut session = Session::default();
    let rejected = fixture.check(&mut session);
    assert!(
        rejected.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "HUE-T010" && diagnostic.message.contains("std::iter::IntoIterator")
        }),
        "{:#?}",
        rejected.diagnostics
    );
    fixture.write(
        "main",
        "
        use std::iter::range;
        fn read(values: &[u8], end: usize) {
            for index in range(0, end) { let item = values[index]; }
        }
    ",
    );
    let rejected = fixture.check(&mut session);
    assert!(
        rejected
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "HUE-M001"),
        "{:#?}",
        rejected.diagnostics
    );
}

#[test]
fn for_uses_scoped_implementations_and_invalidates_cached_selection() {
    let source = r"
        use pkg::first as First;
        use pkg::second as Second;
        use pkg::model::Cursor;
        use std::iter::IntoIterator;
        impl IntoIterator<Cursor> for Cursor { fn into_iter(self) -> Cursor { self } }
        fn main() -> i32 {
            for value in Cursor { pending: true } { return value; }
            0
        }
    ";
    let fixture = Fixture::new(source);
    fixture.write("model", "pkg struct Cursor { pkg pending: bool }");
    for (provider, value) in [("first", 7), ("second", 3)] {
        fixture.write(
            provider,
            &format!(
                r"
            use pkg::model::Cursor;
            use std::iter::Iterator;
            export impl Iterator<i32> for Cursor {{
                fn next(&mut self) -> Option<i32> {{
                    if !self.pending {{ return None; }}
                    self.pending = false;
                    {value}
                }}
            }}
        "
            ),
        );
    }
    let mut session = Session::default();
    let ambiguous = fixture.check(&mut session);
    assert!(
        ambiguous.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "HUE-T002"
                && diagnostic.message.contains("more than one implementation")
                && diagnostic.related.len() == 2
        }),
        "{:#?}",
        ambiguous.diagnostics
    );
    for (provider, selection) in [("first", "First"), ("second", "Second")] {
        fixture.write(
            "main",
            &format!("{source} use impl {selection}::Iterator<i32> for Cursor;"),
        );
        let result = fixture.check(&mut session);
        assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
        let main = result
            .functions
            .iter()
            .find(|f| f.signature.name == "main")
            .unwrap();
        assert!(
            main.callees.iter().any(|&callee| {
                let callee = &result.functions[callee].signature.name;
                callee.contains(provider) && callee.ends_with("::next")
            }),
            "{:#?}",
            main.callees
        );
    }
}

#[test]
fn native_wrapper_inlining_keeps_address_taken_functions() {
    let wrappers = r"
        fn identity(value: u8) -> u8 { value }
        fn step(value: u8) -> u8 {
            if value == 255 { return 0; }
            value + 1
        }
        fn relay(value: u8) -> u8 { step(value) }
    ";
    let fixture = Fixture::new(&format!(
        "{wrappers}
        fn main() -> i32 {{
            let output = relay(identity(4));
            if output == 5 {{ 0 }} else {{ 1 }}
        }}"
    ));
    let mut session = Session::default();
    let direct = fixture.check(&mut session);
    assert!(direct.diagnostics.is_empty(), "{:#?}", direct.diagnostics);
    assert_eq!(native::emit(&direct).unwrap().functions, 2);
    assert_eq!(
        native::emit_cranelift(&direct, true, false)
            .unwrap()
            .foreign
            .functions,
        2
    );

    fixture.write(
        "main",
        &format!(
            "{wrappers}
            fn main() -> i32 {{
                let use_relay = relay;
                let output = use_relay(identity(4));
                if output == 5 {{ 0 }} else {{ 1 }}
            }}"
        ),
    );
    let indirect = fixture.check(&mut session);
    assert!(
        indirect.diagnostics.is_empty(),
        "{:#?}",
        indirect.diagnostics
    );
    assert_eq!(
        native::emit_cranelift(&indirect, true, false)
            .unwrap()
            .foreign
            .functions,
        3
    );
}
