use hue::{Check, Session, Settings};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Source(PathBuf);

impl Source {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("hue-ghost-{}-{sequence}.hue", std::process::id()));
        fs::write(&path, source).unwrap();
        Self(path)
    }

    fn check(&self) -> Check {
        Session::one_shot().check(&self.0, Settings::default())
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[test]
fn ghost_bindings_observe_runtime_storage_and_do_not_reach_codegen() {
    let source = Source::new(
        r#"
        contract Nonempty(items: &[i32; 2]) {
            let size: usize = items.len();
            size > 0
        }
        fn main() -> i32 {
            let data = [2, 3];
            let observed = 5;
            [#assert: {
                let observed = data[0];
                let ghost_only = 9123456;
                observed < ghost_only && Nonempty(&data)
            }]
            [#assert: { for i in 0..2 { { let current = data[i]; current > 0 } } }]
            [#assert: { observed == 5 }]
            observed
        }
        "#,
    );
    let check = source.check();
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(
        check
            .functions
            .iter()
            .flat_map(|f| &f.locals)
            .all(|l| l.name != "ghost_only")
    );
    let output = hue::native::emit(&check).unwrap();
    assert!(output.units.iter().all(|unit| !unit.contains("9123456")));
}

#[test]
fn ghost_binding_initializers_are_checked_even_if_unused() {
    for (initializer, code) in [("items[3]", "HUE-M001"), ("1 / 0", "HUE-M007")] {
        let source = Source::new(&format!(
            "fn main() {{ let items = [1, 2]; [#assert: {{ let unused = {initializer}; true }}] }}"
        ));
        let check = source.check();
        let error = &check.diagnostics[0];
        assert_eq!(error.code, code);
        assert_eq!(error.status.as_deref(), Some("VIOLATION"));
    }
}

#[test]
fn rejects_ghost_mutation_allocation_and_runtime_leaks() {
    for (source, code) in [
        (
            "fn main() { [#assert: { let mut g = 0; g == 0 }] }",
            "HUE-T012",
        ),
        ("fn main() { [#assert: { let g = @1; true }] }", "HUE-T012"),
        (
            "fn main() { [#assert: { let g = 1; let p = &g; true }] }",
            "HUE-T012",
        ),
        (
            "fn main() -> i32 { [#assert: { let g = 1; g == 1 }] g }",
            "HUE-T002",
        ),
        (
            "fn main() { [#assert: { let g = 1; g = 2; true }] }",
            "HUE-T012",
        ),
    ] {
        let check = Source::new(source).check();
        assert!(
            check.diagnostics.iter().any(|error| error.code == code),
            "{source}: {:#?}",
            check.diagnostics
        );
    }
}

#[test]
fn a_projected_old_value_is_a_scalar_snapshot_on_both_return_paths() {
    let source = Source::new(
        r#"
        struct Stats { hp: i32, }
        struct Player { stats: Stats, money: i32, }

        fn heal(player: &mut Player, early: bool)
            req: [(*player).stats.hp == 10]
            ens: [{
                let before = old((*player).stats.hp);
                (*player).stats.hp == before + 1 &&
                (*player).money == old((*player).money)
            }]
        {
            (*player).stats.hp = 11;
            if early { return; }
        }
        "#,
    );
    let check = source.check();
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);

    let broken = fs::read_to_string(&source.0)
        .unwrap()
        .replace("(*player).stats.hp = 11;", "(*player).stats.hp = 10;");
    fs::write(&source.0, broken).unwrap();
    let rejected = source.check();
    assert!(
        rejected
            .diagnostics
            .iter()
            .any(|error| { error.code == "HUE-M009" && error.contradiction }),
        "{:#?}",
        rejected.diagnostics
    );
}

#[test]
fn changing_a_ghost_contract_invalidates_cached_caller_verification() {
    let source = Source::new(
        "fn use_index(i: usize) req: [{ let max: usize = 2; i < max }] {}
         fn main() { use_index(1); }",
    );
    let mut session = Session::default();
    assert!(
        session
            .check(&source.0, Settings::default())
            .diagnostics
            .is_empty()
    );
    assert_eq!(session.check(&source.0, Settings::default()).cache.hits, 2);
    let edited = fs::read_to_string(&source.0).unwrap().replace("= 2", "= 1");
    fs::write(&source.0, edited).unwrap();
    let warm = session.check(&source.0, Settings::default());
    let clean = source.check();
    assert!(
        clean
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M009")
    );
    assert_eq!(warm.diagnostics, clean.diagnostics);
    assert_eq!(warm.cache.misses, 2);
}
