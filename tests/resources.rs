use hue::{Check, Session, Settings};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hue-resources-{}-{now}-{id}.hue",
            std::process::id()
        ));
        fs::write(&path, source).unwrap();
        Self(path)
    }

    fn check(&self) -> Check {
        Session::one_shot().check(&self.0, Settings::default())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[test]
fn fixed_loop_bounds_are_counted_and_erased() {
    let source = r#"
        fn main() -> i32 cost: [Iterations <= 5] {
            let items = [1, 1, 1];
            let mut total = 0;
            for item in items { total += item; }
            for i in 7..9 { total += 1; }
            total
        }
    "#;
    let check = Fixture::new(source).check();
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let proof = check.functions[0].iteration_bound.as_deref().unwrap();
    assert_eq!((proof.limit, proof.upper_bound), (5, 5));

    let ordinary = Fixture::new(&source.replace("cost: [Iterations <= 5]", "")).check();
    let proved = hue::native::emit(&check).unwrap();
    let ordinary = hue::native::emit(&ordinary).unwrap();
    assert_eq!(proved.header, ordinary.header);
    assert_eq!(proved.units, ordinary.units);
}

#[test]
fn fixed_parameter_lengths_and_empty_ranges_supply_exact_bounds() {
    let fixture = Fixture::new(
        r#"
        fn reset(items: &mut [i32; 3]) cost: [Iterations <= items.len()] {
            for i in 0..items.len() { items[i] = 0; }
            for i in 5..1 {}
        }
        fn main() {
            let mut items = [1, 2, 3];
            reset(&mut items);
        }
    "#,
    );
    let check = fixture.check();
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let proof = check.functions[0].iteration_bound.as_deref().unwrap();
    assert_eq!((proof.limit, proof.upper_bound), (3, 3));
    assert!(hue::native::emit(&check).is_ok());
}

#[test]
fn insufficient_bound_and_unsupported_loops_fail_closed() {
    for (source, code) in [
        (
            "fn work() cost: [Iterations <= 3] { for i in 0..2 {} for j in 0..2 {} }",
            "HUE-K002",
        ),
        (
            "fn work(n: usize) cost: [Iterations <= 3] { for i in 0..n {} }",
            "HUE-K001",
        ),
        (
            "fn work() cost: [Iterations <= 3] { for i in 0..1 { for j in 0..2 {} } }",
            "HUE-K001",
        ),
        (
            "fn work(n: bool) cost: [Iterations <= 3] { while n { break; } }",
            "HUE-K001",
        ),
        ("fn work(n: usize) cost: [Iterations <= n] {}", "HUE-K001"),
    ] {
        let check = Fixture::new(source).check();
        let diagnostic = &check.diagnostics[0];
        assert_eq!(diagnostic.code, code, "{source}: {:#?}", check.diagnostics);
        assert_eq!(diagnostic.status.as_deref(), Some("UNPROVEN"));
        assert!(!diagnostic.contradiction);
        assert!(check.functions.iter().all(|f| f.iteration_bound.is_none()));
    }
}

#[test]
fn iteration_bound_counts_direct_runtime_work() {
    let fixture = Fixture::new(
        r#"
        fn called() { for i in 0..2 {} }
        fn main() -> i32 cost: [Iterations <= 0] {
            called();
            #{
                let mut count = 0;
                for i in 0..3 { count += 1; }
                count
            }
        }
    "#,
    );
    let check = fixture.check();
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let proof = check.functions[1].iteration_bound.as_deref().unwrap();
    assert_eq!((proof.limit, proof.upper_bound), (0, 0));
}

#[test]
fn editing_cost_or_loop_bound_rechecks_the_obligation() {
    let source = "fn main() cost: [Iterations <= 2] { for i in 0..2 {} }";
    let fixture = Fixture::new(source);
    let settings = Settings::default();
    let mut session = Session::default();
    let cold = session.check(&fixture.0, settings);
    assert!(cold.diagnostics.is_empty());
    let warm = session.check(&fixture.0, settings);
    assert_eq!(warm.cache.hits, 1);
    assert_eq!(
        warm.functions[0]
            .iteration_bound
            .as_deref()
            .unwrap()
            .upper_bound,
        2
    );
    for edit in [
        source.replace("<= 2", "<= 1"),
        source.replace("0..2", "0..3"),
    ] {
        fs::write(&fixture.0, edit).unwrap();
        let changed = session.check(&fixture.0, settings);
        assert_eq!(changed.diagnostics, fixture.check().diagnostics);
        assert_eq!(changed.diagnostics[0].code, "HUE-K002");
    }
}
