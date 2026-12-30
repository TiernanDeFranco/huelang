use hue::{Session, Settings};
use std::{
    env, fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::SystemTime,
};

static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let sequence = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!(
            "hue-static-{}-{stamp}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn write(&self, name: &str, source: &str) {
        fs::write(self.0.join(name), source).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn static_identity_contracts_and_effects_compose_across_modules() {
    let fixture = Fixture::new();
    fixture.write(
        "state.hue",
        r#"
        pub static mut counter: u32 = 0;
        pub static mut untouched: u32 = 7;
        pub fn increment()
            req: [counter < 4294967295]
            ens: [counter == old(counter) + 1]
        { counter += 1; }
    "#,
    );
    fixture.write(
        "main.hue",
        r#"
        use state::counter as count;
        pub static MAX_LEVEL: u32 = LIMIT * 3;
        static LIMIT: u32 = 12;
        fn step()
            req: [count < 4294967295]
            ens: [count == old(count) + 1]
        { state::increment(); }
        fn main() {
            step();
            state::increment();
            #[assert(count == 2)];
            #[assert(state::untouched == 7)];
            #[assert(MAX_LEVEL == 36)];
        }
    "#,
    );
    let result = Session::default().check(&fixture.0.join("main.hue"), Settings::default());
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
}

#[test]
fn static_storage_rejects_unproved_effects_and_state() {
    for (source, code) in [
        ("static n: u32 = 0; fn main() { n = 3; }", "HUE-T005"),
        (
            "static mut n: u32 = 0; fn main() { let p = &n; }",
            "HUE-T045",
        ),
        (
            "static n: u32 = m; static m: u32 = n; fn main() {}",
            "HUE-T045",
        ),
        (
            "static mut n: u32 = 1; static m: u32 = n; fn main() {}",
            "HUE-T045",
        ),
        ("static n: u8 = 250 + 9; fn main() {}", "HUE-T045"),
        ("static n: i8 = -128 % -1; fn main() {}", "HUE-T045"),
        (
            "static mut c: u32 = 0; contract main() ens: [c == 0] { #[assert(c == 0)]; }",
            "HUE-M009",
        ),
        (
            "static mut n: u32 = 0; fn main() { let x = #n; }",
            "HUE-C002",
        ),
        (
            "static mut n: u32 = 0; fn main() { f(); } fn f() { main(); }",
            "HUE-T045",
        ),
        (
            "static mut n: u32 = 0; fn f() { #[assert(n == 0)]; } fn main() {}",
            "HUE-M009",
        ),
        (
            "static mut n: u32 = 0; fn update(v: u32) { n = v; } fn main() { #[assert(n == 0)]; update(2); #[assert(n == 0)]; }",
            "HUE-M009",
        ),
        (
            "static mut n: u32 = 0; fn secret() ens: [n == old(n)] { n = 1; } fn main() { secret(); }",
            "HUE-M009",
        ),
    ] {
        let fixture = Fixture::new();
        fixture.write("main.hue", source);
        let result = Session::default().check(&fixture.0.join("main.hue"), Settings::default());
        assert!(
            result
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == code),
            "{source}\n{:#?}",
            result.diagnostics
        );
    }
}

#[test]
fn initializer_edit_rechecks_dependent_module() {
    let fixture = Fixture::new();
    fixture.write(
        "main.hue",
        "fn unrelated() -> bool { true } fn main() { #[assert(state::n == 3)]; }",
    );
    fixture.write("state.hue", "pub static mut n: u32 = 3;");
    let root = fixture.0.join("main.hue");
    let mut session = Session::default();
    assert!(
        session
            .check(&root, Settings::default())
            .diagnostics
            .is_empty()
    );
    fixture.write("state.hue", "pub static mut n: u32 = 4;");
    let warm = session.check(&root, Settings::default());
    let clean = Session::default().check(&root, Settings::default());
    assert_eq!(warm.type_cache.hits, 1);
    assert_eq!(warm.diagnostics[0].code, "HUE-M009");
    assert_eq!(warm.diagnostics[0].code, clean.diagnostics[0].code);
    assert_eq!(warm.diagnostics[0].status, clean.diagnostics[0].status);
    assert_eq!(warm.diagnostics[0].span, clean.diagnostics[0].span);
}

#[test]
fn worker_with_transitive_static_effect_is_ineligible() {
    let fixture = Fixture::new();
    fixture.write(
        "main.hue",
        r#"
        trusted ffi @fn launch(worker: fn(u64) -> u64, input: u64) -> u64
            effects: [Spawn(worker), Alloc, Dealloc];
        static mut n: u64 = 0;
        fn write(input: u64) { n = input; }
        fn worker(input: u64) -> u64 { write(input); input }
        @fn main() { launch@(worker, 1); }
    "#,
    );
    let result = Session::default().check(&fixture.0.join("main.hue"), Settings::default());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "HUE-F018"),
        "{:#?}",
        result.diagnostics
    );
}

#[test]
fn warm_callers_invalidate_when_a_callee_switches_static_targets() {
    let fixture = Fixture::new();
    fixture.write(
        "main.hue",
        "fn main() { state::touch(); #[assert(state::n == 0)]; }",
    );
    let module = "pub static mut n: u32 = 0; static mut m: u32 = 0; pub fn touch() { m = 4; }";
    fixture.write("state.hue", module);
    let root = fixture.0.join("main.hue");
    let mut session = Session::default();
    assert!(
        session
            .check(&root, Settings::default())
            .diagnostics
            .is_empty()
    );
    fixture.write("state.hue", &module.replace("m = 4", "n = 4"));
    let warm = session.check(&root, Settings::default());
    let clean = Session::default().check(&root, Settings::default());
    assert_eq!(warm.diagnostics[0].code, "HUE-M009");
    assert_eq!(warm.diagnostics[0].status, clean.diagnostics[0].status);
    assert_eq!(warm.diagnostics[0].span, clean.diagnostics[0].span);
}
