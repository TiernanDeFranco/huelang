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
            std::env::temp_dir().join(format!("hue-perm-{}-{time}-{id}", std::process::id()));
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
fn bounded_alias_reads_writes_and_local_effects_compose() {
    let check = checked(
        r#"
        struct Player { hp: i32, gold: i32, }
        fn set_hp(player: &mut Player) { (*player).hp = 40; }
        fn heal(player: &mut Player) -> i32
        {
            let alias = ^(*player).gold;
            set_hp(player);
            *alias
        }
        fn replace_first(items: &mut [i32]) {
            if 0 < items.len() { items[0] = 15; }
        }
        fn unreachable_read(player: &Player) -> i32 {
            if false { return (*player).hp; }
            10
        }
        fn proof_read(player: &Player) -> i32
            req: [(*player).gold >= 0]
            ens: [(*player).gold >= 0]
        {
            #[assert((*player).gold >= 0)]
            10
        }
        fn main() -> i32 {
            let mut player = Player { hp: 3, gold: 72 };
            let mut values = [1, 2, 3];
            replace_first(&mut values);
            #[assert(player.gold == 72)]
            heal(&mut player)
        }
    "#,
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let heal = &check.reports[1];
    assert!(!heal.read_footprint.unknown);
    assert_eq!(heal.read_footprint.reads[0].projections, [1]);
    assert_eq!(heal.write_footprint.writes[0].projections, [0]);
}

#[test]
fn compound_writes_and_indirect_reads_propagate_actual_effects() {
    let check = checked(
        r#"
        struct Player { hp: i32, gold: i32 }
        fn load_gold(player: &Player) -> i32 { player.gold }
        fn relay(player: &Player) -> i32 {
            let callback = load_gold;
            callback(player)
        }
        fn update(player: &mut Player) { player.hp += 0; }
    "#,
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert_eq!(check.reports[1].read_footprint.reads[0].projections, [1]);
    assert_eq!(check.reports[2].read_footprint.reads[0].projections, [0]);
    assert_eq!(check.reports[2].write_footprint.writes[0].projections, [0]);
}

#[test]
fn unseen_calls_publish_unknown_effects() {
    let check = checked(
        r#"
        ffi {
            #[trust(scalar_noalloc)]
            fn foreign() -> i32;
        }
        fn relay() -> i32 { foreign() }
        fn recurse() { recurse(); }
    "#,
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    for name in ["relay", "recurse"] {
        let id = check
            .functions
            .iter()
            .find(|f| f.signature.name == name)
            .unwrap()
            .id;
        assert!(check.reports[id].read_footprint.unknown);
        assert!(check.reports[id].write_footprint.unknown);
    }
}

#[test]
fn effect_metadata_is_restricted_to_foreign_boundaries() {
    let check = checked("fn example() effects: [] {}");
    assert_eq!(check.diagnostics[0].code, "HUE-P001");
    assert!(check.diagnostics[0].message.contains("requires BorrowHandle"));
}

#[test]
fn native_emission_erases_proof_clauses() {
    let plain = checked("fn value(x: i32) -> i32 { x } fn main() -> i32 { value(6) }");
    let annotated = checked(
        r#"
        fn value(x: i32) -> i32
            req: [x <= 10]
            ens: [result == x]
        {
            #[assert(x <= 10)]
            x
        }
        fn main() -> i32 { value(6) }
        "#,
    );
    let plain = hue::native::emit_with_limit(&plain, 1).unwrap();
    let annotated = hue::native::emit_with_limit(&annotated, 1).unwrap();
    assert_eq!(annotated.header, plain.header);
    assert_eq!(annotated.units, plain.units);
}

#[test]
fn access_authority_does_not_come_from_effect_annotations() {
    for (source, expected) in [
        (
            "struct Hud { score: u32 } fn bad(hud: &Hud) { hud.score = 4; }",
            "HUE-T005",
        ),
        ("fn bad() -> i32 { let mut n: i32; n }", "HUE-M002"),
        ("fn bad(items: &mut [i32; 1]) { items[1] = 2; }", "HUE-M001"),
    ] {
        let check = checked(source);
        assert!(
            check.diagnostics.iter().any(|d| d.code == expected),
            "{source}: {:#?}",
            check.diagnostics
        );
    }

    let check = checked(
        r#"
        struct Hud { score: u32, shots_left: u32 }
        fn example() {
            let mut hud = Hud { score: 0, shots_left: 3 };
            let first = &mut hud;
            let second = &mut *first;
            first.score = 10;
            #[assert(second.score == 10)];
            second.shots_left = 2;
            #[assert(first.score == 10 && first.shots_left == 2)];
        }
    "#,
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
}


#[test]
fn bounded_native_slice_reads_widen_without_becoming_unknown() {
    for (reference, argument) in [("&[u32]", "&a"), ("&mut [u32]", "&mut a")] {
        for cap in [4, 16, 64, 65, 128] {
            let source = format!(r#"
                fn scan(input: {reference}, n: usize) -> bool {{
                    if n > {cap} || n > input.len() {{ return false; }}
                    let mut i: usize = 0;
                    while i < n && i < input.len() && i < {cap}
                        inv: [i <= n, i <= {cap}]
                    {{ if input[i] != 4 {{ return false; }} i += 1; }}
                    true
                }}
                ffi export fn run() -> i32 {{
                    let z: u32 = 4;
                    let mut a: [u32; 2] = [z; 2];
                    if scan({argument}, 2) {{ 0 }} else {{ 1 }}
                }}
            "#);
            let check = checked(&source);
            assert!(check.diagnostics.is_empty(), "{reference} cap={cap}: {:#?}", check.diagnostics);
            let scan = check.functions.iter().find(|f| f.signature.name == "scan").unwrap();
            let footprint = &check.reports[scan.id].read_footprint;
            assert!(!footprint.unknown);
            assert!(footprint.reads.iter().all(|read| read.parameter == 0));
            if cap > 64 {
                assert_eq!(footprint.reads.len(), 1);
                assert!(footprint.reads[0].projections.is_empty());
            }
            let run = check.functions.iter().find(|f| f.signature.name == "run").unwrap();
            let caller = &check.reports[run.id].read_footprint;
            assert!(!caller.unknown && caller.reads.is_empty());
        }
    }
}

#[test]
fn widened_read_summary_does_not_hide_unrelated_or_unsafe_memory() {
    let source = r#"
        fn scan(input: &[u32], unrelated: &u32, n: usize) -> bool {
            if *unrelated != 4 || n > 65 || n > input.len() { return false; }
            let mut i: usize = 0;
            while i < n && i < input.len() && i < 65 inv: [i <= n, i <= 65] {
                if input[i] != 4 { return false; }
                i += 1;
            }
            true
        }
    "#;
    let check = checked(source);
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(check.reports[0].read_footprint.unknown, "distinct roots cannot widen to one");
    let illegal = checked("fn bad(input: &[u32]) -> u32 { input[0] }");
    assert!(!illegal.diagnostics.is_empty());
    let global = checked("static mut count: u32 = 0; ffi export fn run() -> u32 { count }");
    assert!(global.diagnostics.iter().any(|d| d.code == "HUE-F020"));
}
