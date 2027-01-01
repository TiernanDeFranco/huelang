use hue::{Check, Session, Settings};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture {
    root: PathBuf,
    path: PathBuf,
}

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let time = std::time::SystemTime::UNIX_EPOCH
            .elapsed()
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("hue-frame-{}-{time}-{id}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("main.hue");
        fs::write(&path, source).unwrap();
        Self { root, path }
    }

    fn check(&self, session: &mut Session) -> Check {
        session.check(&self.path, Settings::default())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn checked(source: &str) -> Check {
    Fixture::new(source).check(&mut Session::one_shot())
}

#[test]
fn aliases_and_callers_preserve_proven_disjoint_fields() {
    let check = checked(
        r#"
        struct Player { hp: i32, money: i32, }
        fn set(p: &mut Player) {
            let alias = ^mut (*p).hp;
            *alias = 40;
        }
        fn heal(p: &mut Player)
        {
            set(p);
        }
        fn main() -> i32 {
            let mut player = Player { hp: 3, money: 72 };
            heal(&mut player);
            #[assert(player.money == 72)]
            player.money
        }
        "#,
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let report = |name: &str| {
        let function = check
            .functions
            .iter()
            .find(|f| f.signature.name == name)
            .unwrap();
        &check.reports[function.id]
    };
    for name in ["set", "heal"] {
        let writes = &report(name).write_footprint;
        assert!(!writes.unknown);
        assert_eq!(writes.writes.len(), 1);
        assert_eq!(writes.writes[0].parameter, 0);
        assert_eq!(writes.writes[0].projections, [0]);
    }
    let main = report("main");
    assert!(main.write_footprint.writes.is_empty());
    assert!(!main.write_footprint.unknown);
}

#[test]
fn slices_widen_to_their_declared_storage() {
    let check = checked(
        r#"
        fn write_one(out: &mut [i32], i: usize)
            req: [i < out.len()]
        {
            out[i] = 42;
        }
        fn main() {
            let mut values = [1, 2, 3];
            write_one(&mut values, 2);
        }
        "#,
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let write = &check.reports[0].write_footprint;
    assert!(!write.unknown);
    assert_eq!(write.writes[0].parameter, 0);
    assert!(write.writes[0].projections.is_empty());
}

#[test]
fn exact_effects_follow_subslice_offsets_through_calls() {
    let check = checked(
        r#"
        fn put_first(items: &mut [i32]) req: [items.len() > 0] {
            items[0] = 42;
        }
        fn put_second(items: &mut [i32]) req: [items.len() >= 2] {
            put_first(items[1..2]);
        }
        fn guarded(items: &mut [i32]) {
            if items.len() > 0 { items[0] = 42; }
        }
        fn example() {
            let values = [1, 2, 3, 4];
            let read: &[i32] = values[0..4];
            put_second(values[1..3]);
            guarded(values[0..0]);
            #[assert(read[0] == 1 && read[1] == 2 && read[3] == 4)];
        }
        fn shifted(start: usize) req: [start >= 1, start <= 2] {
            let values = [1, 2, 3, 4];
            put_first(values[start..start + 2]);
            #[assert(values[0] == 1 && values[3] == 4)];
        }
        "#,
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    for (name, index) in [("put_first", 0), ("put_second", 1)] {
        let function = check
            .functions
            .iter()
            .find(|function| function.signature.name == name)
            .unwrap();
        let writes = &check.reports[function.id].write_footprint;
        assert!(!writes.unknown);
        assert_eq!(writes.writes.len(), 1);
        assert_eq!(writes.writes[0].projections, [index]);
    }
}

#[test]
fn bounded_alias_writes_preserve_disjoint_slots_but_forget_possible_targets() {
    let source = r#"
        fn change(slot: &mut i32) { *slot = 99; }
        fn example(index: usize) req: [index < 2] {
            let values = [10, 20, 30, 40];
            let view = values[1..4];
            let mut current = index;
            let alias = &mut view[current];
            let other = &values[3];
            #[assert(Disjoint(alias, 1, other, 1))];
            current = 2;
            change(alias);
            #[assert(values[0] == 10 && *other == 40)];
        }
        "#;
    let check = checked(source);
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let direct = checked(&source.replace("change(alias);", "*alias = 99;"));
    assert!(direct.diagnostics.is_empty(), "{:#?}", direct.diagnostics);

    let stale = checked(&source.replace(
        "#[assert(values[0] == 10 && *other == 40)];",
        "#[assert(values[1] == 20)];",
    ));
    assert_eq!(stale.diagnostics.len(), 1, "{:#?}", stale.diagnostics);
    assert_eq!(stale.diagnostics[0].status.as_deref(), Some("UNPROVEN"));
}

#[test]
fn inferred_fixed_array_effects_keep_other_fields_and_slots() {
    let check = checked(
        r#"
        struct Pair { x: i32, y: i32 }
        fn write(items: &mut [Pair; 2]) { items[1].x = 42; }
        fn example() {
            let mut values = [Pair { x: 4, y: 7 }, Pair { x: 8, y: 12 }];
            write(&mut values);
            #[assert(values[0].x == 4 && values[1].y == 12)];
        }
        "#,
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert_eq!(
        check.reports[0].write_footprint.writes[0].projections,
        [1, 0]
    );
}

#[test]
fn a_disjoint_slot_proof_removes_the_native_guard_after_a_call() {
    let check = checked(
        r#"
        fn put_first(items: &mut [i32]) req: [items.len() > 0] {
            items[0] = 99;
        }
        fn main() -> i32 {
            let mut values = [1, 2];
            put_first(&mut values);
            if values[1] == 2 { return 0; }
            1
        }
        "#,
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let original = check
        .functions
        .iter()
        .find(|function| function.signature.name == "main")
        .unwrap();
    assert_eq!(check.reports[original.id].proven_branches.len(), 1);
    let optimized = hue::native::optimized_ir(&check).unwrap();
    let main = optimized
        .iter()
        .find(|function| function.id == original.id)
        .unwrap();
    assert!(
        main.blocks
            .iter()
            .all(|block| { !matches!(block.end, hue::ir::Terminator::Branch { .. }) })
    );
    assert!(main.blocks.iter().flat_map(|block| &block.instructions).any(|instruction| {
        matches!(&instruction.kind, hue::ir::InstrKind::Eval(expr) if matches!(expr.kind, hue::ir::ExprKind::Call(..)))
    }));
}

#[test]
fn changed_slice_effects_reverify_warm_callers() {
    let source = r#"
        fn put(items: &mut [i32]) req: [items.len() >= 2] {
            items[0] = 99;
        }
        fn example() {
            let values = [1, 2, 3, 4];
            put(values[1..3]);
            #[assert(values[2] == 3)];
        }
        "#;
    let fixture = Fixture::new(source);
    let cache = fixture.root.join("proofs.json");
    let cached = || {
        let mut session = Session::one_shot();
        session.set_proof_cache_path(cache.clone());
        session
    };
    let first = fixture.check(&mut cached());
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    let mut warm = cached();
    let restored = fixture.check(&mut warm);
    assert_eq!(restored.cache.hits, 2);
    assert_eq!(
        restored.reports[0].write_footprint,
        first.reports[0].write_footprint
    );

    fs::write(&fixture.path, source.replace("items[0]", "items[1]")).unwrap();
    let edited = fixture.check(&mut warm);
    let clean = fixture.check(&mut Session::one_shot());
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert_eq!(clean.diagnostics.len(), 1, "{:#?}", clean.diagnostics);
    assert_eq!(clean.diagnostics[0].status.as_deref(), Some("UNPROVEN"));
}

#[test]
fn write_footprints_round_trip_and_edit_invalidation_matches_clean() {
    let source = r#"
        struct Hud { score: u32, shots_left: u32 }
        fn set_score(hud: &mut Hud, score: u32) { hud.score = score; }
        fn update_hud(hud: &mut Hud, score: u32) { set_score(hud, score); }
        fn example() {
            let mut hud = Hud { score: 0, shots_left: 3 };
            update_hud(&mut hud, 40);
            #[assert(hud.shots_left == 3)];
        }
    "#;
    let fixture = Fixture::new(source);
    let cache = fixture.root.join("proofs.json");
    let mut original = Session::one_shot();
    original.set_proof_cache_path(cache.clone());
    let first = fixture.check(&mut original);
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);

    let mut warm = Session::one_shot();
    warm.set_proof_cache_path(cache.clone());
    let restored = fixture.check(&mut warm);
    assert!(restored.diagnostics.is_empty());
    assert_eq!(restored.cache.hits, 3);
    assert_eq!(
        restored.reports[0].write_footprint,
        first.reports[0].write_footprint
    );
    fs::write(
        &fixture.path,
        source.replace(
            "hud.score = score;",
            "hud.score = score; let saved = hud.shots_left; hud.shots_left = 0; hud.shots_left = saved;",
        ),
    )
    .unwrap();

    let edited = fixture.check(&mut warm);
    let clean = fixture.check(&mut Session::one_shot());
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert_eq!(edited.diagnostics[0].code, "HUE-M009");
    assert_eq!(edited.reports[0].write_footprint.writes.len(), 2);
    assert_eq!(edited.reports[1].write_footprint.writes.len(), 2);
}

#[test]
fn package_effect_edits_invalidate_persistent_callers() {
    let fixture = Fixture::new(
        r#"
        use dep::game::lib::{Hud, set_score};
        fn update(hud: &mut Hud, score: u32) { set_score(hud, score); }
        fn main() {
            let mut hud = Hud { score: 0, shots_left: 3 };
            update(&mut hud, 42);
            #[assert(hud.shots_left == 3)];
        }
    "#,
    );
    let game = fixture.root.join("game");
    fs::create_dir(&game).unwrap();
    let lib = game.join("lib.hue");
    let source = r#"
        pub struct Hud { pub score: u32, pub shots_left: u32 }
        pub fn set_score(hud: &mut Hud, score: u32) { hud.score = score; }
    "#;
    fs::write(&lib, source).unwrap();

    let cached = || {
        let mut session = Session::one_shot();
        session.set_proof_cache_path(fixture.root.join("proofs.json"));
        session
    };
    let externs = std::collections::BTreeMap::from([("game".into(), lib.clone())]);
    let check = |session: &mut Session| {
        session.check_with_externs(&fixture.path, Settings::default(), &externs)
    };
    let first = check(&mut cached());
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    let mut warm = cached();
    let restored = check(&mut warm);
    assert_eq!(restored.cache.hits, 3);

    fs::write(
        &lib,
        source.replace(
            "hud.score = score;",
            "hud.score = score; hud.shots_left = 0;",
        ),
    )
    .unwrap();
    let edited = check(&mut warm);
    let cold = check(&mut Session::one_shot());
    assert_eq!(edited.diagnostics, cold.diagnostics);
    assert_eq!(edited.diagnostics.len(), 1, "{:#?}", edited.diagnostics);
    assert_eq!(edited.diagnostics[0].code, "HUE-M009");
    assert_eq!(edited.cache.hits, 0);
}


#[test]
fn bounded_native_slice_writes_widen_without_becoming_unknown() {
    for cap in [4, 16, 64, 65, 128] {
        let source = format!(r#"
            fn fill(out: &mut [u32], n: usize) -> bool {{
                if n > {cap} || n > out.len() {{ return false; }}
                let mut i: usize = 0;
                while i < n && i < out.len() && i < {cap}
                    inv: [i <= n, i <= {cap}]
                {{ out[i] = 4; i += 1; }}
                true
            }}
            ffi export fn run() -> i32 {{
                let z: u32 = 0;
                let mut a: [u32; 2] = [z; 2];
                if !fill(&mut a, 2) {{ return 1; }}
                if a[0] == 4 && a[1] == 4 {{ 0 }} else {{ 1 }}
            }}
        "#);
        let check = checked(&source);
        assert!(check.diagnostics.is_empty(), "cap={cap}: {:#?}", check.diagnostics);
        let fill = check.functions.iter().find(|f| f.signature.name == "fill").unwrap();
        let footprint = &check.reports[fill.id].write_footprint;
        assert!(!footprint.unknown, "cap={cap}");
        assert!(footprint.writes.iter().all(|write| write.parameter == 0));
        if cap > 64 {
            assert_eq!(footprint.writes.len(), 1);
            assert!(footprint.writes[0].projections.is_empty());
        }
        let run = check.functions.iter().find(|f| f.signature.name == "run").unwrap();
        let caller = &check.reports[run.id].write_footprint;
        assert!(!caller.unknown && caller.writes.is_empty(), "cap={cap}");
    }
}

#[test]
fn widening_native_slice_does_not_admit_stale_facts_or_mutable_globals() {
    let helper = r#"
        fn fill(out: &mut [u32], n: usize) -> bool {
            if n > 65 || n > out.len() { return false; }
            let mut i: usize = 0;
            while i < n && i < out.len() && i < 65 inv: [i <= n, i <= 65] {
                out[i] = 4;
                i += 1;
            }
            true
        }
    "#;
    let stale = checked(&format!(r#"
        {helper}
        fn main() {{
            let z: u32 = 0;
            let mut a: [u32; 2] = [z; 2];
            fill(&mut a, 2);
            #[assert(a[0] == 0)];
        }}
    "#));
    assert!(stale.diagnostics.iter().any(|d| d.status.as_deref() == Some("UNPROVEN")), "{:#?}", stale.diagnostics);
    let shared = checked(&format!(r#"
        {helper}
        static mut count: u32 = 0;
        ffi export fn run() -> u32 {{
            let z: u32 = 0;
            let mut a: [u32; 2] = [z; 2];
            fill(&mut a, 2);
            count
        }}
    "#));
    assert!(shared.diagnostics.iter().any(|d| d.code == "HUE-F020"), "{:#?}", shared.diagnostics);
}
