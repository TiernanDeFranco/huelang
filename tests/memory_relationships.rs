//! Executable index for examples/memory_relationships/README.md.
//! The normal test run needs no system linker. Native execution is opt-in.
use hue::{Session, Settings, native};
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::UNIX_EPOCH,
};

const VERIFIED: &[&str] = &[
    "memory_relationships/exported",
    "memory_relationships/arena.hue",
    "memory_relationships/selection.hue",
    "memory_relationships/script_state.hue",
    "memory_relationships/split.hue",
    "memory_relationships/copy_prefix.hue",
    "memory_relationships/copy_values.hue",
    "memory_relationships/take_restore.hue",
    "memory_relationships/owner_slot.hue",
    "memory_relationships/cleanup.hue",
    "memory_relationships/copied_task.hue",
    "initialized_prefix",
    "manual_storage",
    "inline_scene",
    "data_stacks",
    "owned_buffer_growth",
    "scoped_allocation",
    "recoverable_heap",
    "static_storage",
    "trait_collections",
    "variant_methods",
    "async_children",
    "contract_calls.hue",
    "symbolic_loop",
    "valid/buffer_edit.hue",
    "valid/reference_first.hue",
    "valid/slice_aliases.hue",
    "failure_types/memory_alias_fixed.hue",
    "failure_types/memory_disjoint_fixed.hue",
    "failure_types/memory_lifetime_fixed.hue",
];
const CONDITIONAL: &[&str] = &[
    "parallel_pool",
    "parallel_particles",
    "worker_channel",
    "thread",
];
const CHECK_ONLY: &str = "memory_relationships/recycle.hue";
const COPY: &str = include_str!("../examples/memory_relationships/copy_prefix.hue");
const ARENA: &str = include_str!("../examples/memory_relationships/arena.hue");

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        Self::at(UNIX_EPOCH.elapsed().unwrap().as_nanos())
    }

    fn at(nonce: u128) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "hue-relationships-{}-{nonce}-{id}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn fixtures_created_in_one_clock_tick_are_independent() {
    let tick = UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let first = Scratch::at(tick);
    let second = Scratch::at(tick);
    assert_ne!(first.0, second.0);
    drop(first);
    assert!(second.0.is_dir());
}

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(name)
}

fn report(command: &str, name: &str) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hue"));
    cmd.arg(command).arg(example(name)).arg("--json");
    if command == "verify" {
        cmd.arg("--clean");
    }
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{name}: {} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn check_public_examples_and_distinguish_trust() {
    for &name in VERIFIED.iter().chain([&CHECK_ONLY]) {
        let result = report("verify", name);
        assert_eq!(result["status"], "VERIFIED", "{name}: {result}");
    }
    for &name in CONDITIONAL {
        let result = report("verify", name);
        assert_eq!(
            result["status"], "CONDITIONAL",
            "{name}: review any change to runtime trust"
        );
    }
}

#[test]
fn copy_helpers_only_update_borrowed_storage() {
    let result = report("verify", "memory_relationships/copy_values.hue");
    let functions = result["verification"].as_array().unwrap();
    for name in ["replace", "take", "swap_at"] {
        let path = format!("std::memory::{name}");
        let helper = functions.iter().find(|f| f["function"] == path).unwrap();
        let summary = &helper["summary"];
        assert_eq!(summary["allocation"], "free", "{path}");
        assert_eq!(summary["assumes_foreign_contracts"], false, "{path}");
        for effect in [
            "may_allocate",
            "may_deallocate",
            "may_resize",
            "may_invalidate_heap",
        ] {
            assert_eq!(summary["effects"][effect], false, "{path}: {effect}");
        }
        assert_eq!(
            helper["write_footprint"],
            serde_json::json!({
                "unknown": false, "writes": [{"parameter": 0, "projections": []}]
            }),
            "{path}"
        );
    }
}

#[test]
fn failures_match_the_intended_operation_not_just_an_exit_code() {
    // hue test already pins one diagnostic and its exact code per block.
    // Also pin what failed and where: unrelated diagnostics must not count.
    let cases: &[(&str, &[(&str, &str)])] = &[
        (
            "memory_relationships/copy_values_fail.hue",
            &[
                ("initialized value", "replace(&mut slot, 42)"),
                ("matching Copy type", "replace(&mut slot, next)"),
                ("matching Copy type", "take(&mut slot)"),
                ("matching Copy type", "replace(&mut slot, &b)"),
                ("Optional extraction", "(*observer).inner()"),
                ("violates the callee", "swap_at(values[1..3], 0, 2)"),
                ("unestablished precondition", "swap_at(values, i, 0)"),
            ],
        ),
        (
            "memory_relationships/owner_slots_fail.hue",
            &[
                ("invalidated storage", "return *slot;"),
                ("Optional extraction", "twice = slot.inner()"),
                ("not proven empty", "slot = next;"),
                ("not proven empty", "slot = next;"),
                ("invalidated storage", "*active"),
                ("invalidated storage", "*observer"),
                ("invalidated storage", "return *slot;"),
                ("not proven empty", "slot = None;"),
            ],
        ),
        (
            "memory_relationships/boundaries_fail.hue",
            &[
                ("only immutable scalar", "async fn later"),
                ("foreign precondition", "map_u64@"),
                ("after release", "map_indices_u64@"),
            ],
        ),
        (
            "memory_relationships/identities_fail.hue",
            &[
                ("Optional extraction", "slots[0].inner()"),
                ("Optional extraction", "slots.get(old).inner()"),
                ("unestablished precondition", "return read("),
                ("unestablished precondition", "return pick("),
                ("violates the callee", "read(&a, &b.state)"),
            ],
        ),
        (
            "memory_relationships/initialize_fail.hue",
            &[
                ("initialized prefix", "data[n]"),
                ("zero-based loop", "{"),
                ("violates the callee", "initialize(p);"),
            ],
        ),
        (
            "memory_relationships/lifetimes_fail.hue",
            &[
                ("cannot escape", "return &local;"),
                ("invalidated storage", "*view"),
                ("invalidated storage", "*view"),
                ("invalidated storage", "*owner"),
            ],
        ),
        (
            "memory_relationships/relationships_fail.hue",
            &[
                ("in bounds", "words[key]"),
                ("Optional extraction", "selected.inner()"),
                ("assertion cannot be proven", "count == before"),
                ("in bounds", "dst[i] = src[i];"),
                ("representable", "dst[i] = src[i] + 1;"),
            ],
        ),
        (
            "memory_relationships/states_fail.hue",
            &[
                ("pop invalidated", "view[0]"),
                ("backing lifetime ended", "view[0]"),
                ("Optional extraction", "pending.inner()"),
                ("read-only", "*reader = 8;"),
                ("proven variant", "payload(event)"),
                ("partitions must be disjoint", "for_each_pair_u64_mut@"),
            ],
        ),
        (
            "failure_types/memory_alias_fail.hue",
            &[("in bounds", "(*cursor).index")],
        ),
        (
            "failure_types/memory_disjoint_fail.hue",
            &[("violates the callee", "write_regions(")],
        ),
        (
            "failure_types/memory_lifetime_fail.hue",
            &[("invalidated storage", "cached_view[0]")],
        ),
    ];
    for &(name, expected) in cases {
        let result = report("test", name);
        let tests = result["tests"].as_array().unwrap();
        assert_eq!(tests.len(), expected.len(), "{name}");
        for (t, &(reason, site)) in tests.iter().zip(expected) {
            assert_eq!(t["status"], "EXPECTED_FAILURE", "{name}: {t}");
            let d = &t["diagnostics"][0];
            let details = format!("{} {} {}", d["message"], d["reason"], d["related"]);
            assert!(details.contains(reason), "{name}: expected {reason}: {d}");
            assert!(
                d["location"]["source_line"]
                    .as_str()
                    .unwrap()
                    .contains(site),
                "{name}: expected {site}: {d}"
            );
        }
    }
}

fn check_edits(positive: &str, cases: &[(String, Option<&str>)]) {
    let scratch = Scratch::new();
    let file = scratch.0.join("main.hue");
    let mut session = Session::default();
    for (source, expected) in cases
        .iter()
        .flat_map(|(src, code)| [(positive, None), (src.as_str(), *code)])
        .chain([(positive, None)])
    {
        fs::write(&file, source).unwrap();
        let check = session.check(&file, Settings::default());
        let warm = session.check(&file, Settings::default());
        let cold = Session::one_shot().check(&file, Settings::default());
        assert_eq!(check.diagnostics, cold.diagnostics, "{source}");
        assert_eq!(warm.diagnostics, cold.diagnostics, "{source}");
        if let Some(code) = expected {
            assert!(
                check.diagnostics.iter().any(|d| d.code == code),
                "Expected {code}: {source} {:#?}",
                check.diagnostics
            );
            assert!(native::emit(&check).is_err());
            assert!(native::emit_cranelift(&check, false, false).is_err());
        } else {
            assert!(
                check.diagnostics.is_empty(),
                "{source} {:#?}",
                check.diagnostics
            );
            assert_eq!(warm.summaries, cold.summaries);
            native::emit(&check).unwrap();
            native::emit_cranelift(&check, false, false).unwrap();
        }
    }
}

#[test]
fn script_state_follows_the_selected_field_even_when_values_match() {
    let good = include_str!("../examples/memory_relationships/script_state.hue");
    let crossed = good.replacen("read(&a, &a.state)", "read(&a, &b.state)", 1);
    let relation = "SameInstance(&(*script).state, state)";
    let value_only = crossed.replacen(relation, "(*script).state.ticks == (*state).ticks", 1);
    let detached = good.replace(
        "let saved = &a.state;",
        "let copy = a.state; let saved = &copy;",
    );
    let dispatch = "dispatch(&a, &mut a.state);";
    let wrong_writer = good.replace(dispatch, "let mut copy = a.state; dispatch(&a, &mut copy);");
    let (before, dispatch_body) = good.split_once("fn dispatch").unwrap();
    let weak = format!(
        "{before}fn dispatch{}",
        dispatch_body.replace("SameInstance", "SamePlace")
    );
    check_edits(
        good,
        &[
            (crossed, Some("HUE-M009")),
            (value_only, None),
            (detached, Some("HUE-M009")),
            (wrong_writer, Some("HUE-M009")),
            (weak, Some("HUE-M009")),
            (
                good.replace(relation, "SamePlace(state, &(*script).state)"),
                None,
            ),
            (
                good.replace(relation, "!Disjoint(&(*script).state, 1, state, 1)"),
                None,
            ),
            (
                good.replace(relation, "(*script).state.ticks == (*state).ticks"),
                Some("HUE-M090"),
            ),
            // Invalid ranges can make Disjoint false without proving aliasing.
            (
                good.replace(relation, "!Disjoint(&(*script).state, 2, state, 1)"),
                Some("HUE-M090"),
            ),
            (
                good.replace(
                    dispatch,
                    "dispatch(&a, &mut a.state); #[assert(a.state.ticks == 7)];",
                ),
                Some("HUE-M009"),
            ),
            (
                good.replace("(*script).state.ticks == 8", "(*script).state.ticks == 7"),
                Some("HUE-M009"),
            ),
        ],
    );
}

#[test]
fn instance_tracks_whole_replacement_even_with_equal_contents() {
    let good = include_str!("../examples/memory_relationships/script_state.hue");
    let change = |action: &str| good.replace("dispatch(&a, &mut a.state);", action);
    let stale = change("a = Script { state: State { ticks: 7 } };");
    let helper = format!(
        "fn reset(p: &mut State) {{ *p = State {{ ticks: 7 }}; }}\n{}",
        change("reset(&mut a.state);")
    );
    check_edits(
        good,
        &[
            (stale.clone(), Some("HUE-M009")),
            (
                stale.replace("read(&a, saved)", "read(&a, &*saved)"),
                Some("HUE-M009"),
            ),
            (stale.replace("SameInstance", "SamePlace"), None),
            (stale.replace("read(&a, saved)", "read(&a, &a.state)"), None),
            (change("a.state = State { ticks: 7 };"), Some("HUE-M009")),
            (
                change("let alias = &mut a.state; *alias = State { ticks: 7 };"),
                Some("HUE-M009"),
            ),
            (helper, Some("HUE-M009")),
            (change("a.state.ticks = 8;"), None),
            (
                good.replace("(*state).ticks = 8;", "*state = State { ticks: 8 };"),
                Some("HUE-M009"),
            ),
        ],
    );
}

#[test]
fn exact_place_forwards_without_granting_write_access_or_assuming_aliases() {
    let good = r#"
struct Cell { x: i32 }
struct Pair { left: Cell, right: Cell }
fn get(p: &Pair, c: &Cell) -> i32 req: [SamePlace(&(*p).left, c)] { (*c).x }
fn forward(p: &Pair, c: &Cell) -> i32 req: [SamePlace(c, &(*p).left)] { get(p, c) }
fn main() -> i32 {
    let p = Pair { left: Cell { x: 1 }, right: Cell { x: 1 } };
    #[assert(!SamePlace(&p.left, &p.right))];
    forward(&p, &p.left)
}"#;
    check_edits(
        good,
        &[
            (
                good.replace("forward(&p, &p.left)", "forward(&p, &p.right)"),
                Some("HUE-M009"),
            ),
            (
                good.replace("req: [SamePlace(c, &(*p).left)]", ""),
                Some("HUE-M009"),
            ),
            (
                good.replace("{ (*c).x }", "{ (*c).x = 1; (*c).x }"),
                Some("HUE-T005"),
            ),
            (
                good.replace("SamePlace(c, &(*p).left)", "!Disjoint(c, 1, &(*p).left, 1)"),
                None,
            ),
        ],
    );
}

#[test]
fn alias_write_footprints_preserve_unrelated_fields_in_either_parameter_order() {
    let good = r#"
struct Node { x: i32 }
struct Row { key: i32, node: Node }
fn set(node: &mut Node, row: &Row)
    req: [SameInstance(node, &(*row).node)]
{
    (*node).x = 9;
    #[assert((*row).node.x == 9)];
}
fn main() -> i32 {
    let mut row = Row { key: 2, node: Node { x: 1 } };
    let saved = &row.node;
    set(&mut row.node, &row);
    #[assert(row.key == 2)];
    #[assert(SameInstance(saved, &row.node))];
    0
}
"#;
    check_edits(
        good,
        &[
            (
                good.replace("row.key == 2", "row.node.x == 1"),
                Some("HUE-M009"),
            ),
            (
                good.replace("(*node).x = 9;", "*node = Node { x: 9 };"),
                Some("HUE-M009"),
            ),
            (
                good.replace(
                    "let saved = &row.node;",
                    "let saved = &row.node; row.key = 2;",
                ),
                None,
            ),
        ],
    );
}

#[test]
fn owner_slots_require_vacancy_on_every_path_before_the_source_move() {
    let good = include_str!("../examples/memory_relationships/owner_slot.hue");
    check_edits(good, &[
        (good.replace("local = running;", "local = running; local = local;"), Some("HUE-M008")),
        (good.replace("slot = active;", "slot = active; run(&mut *active);"), Some("HUE-M003")),
        (good.replace("slot = active;", "slot = active; slot = None;"), Some("HUE-M008")),
        (good.replace("run(&mut *active);", "let bad = slot.inner();"), Some("HUE-M006")),
        (good.replace("slot = active;", "~active; slot = active;"), Some("HUE-M003")),
        (good.replace("let mut active =", "let observer = &slot; let mut active =")
             .replace("#[assert(slot != None)];", "#[assert(*observer != None)];"), Some("HUE-M003")),
        // Whole local slots only. Replacements through arbitrary references
        // need separate alias/transfer rules.
        ("fn projected(p: &mut Option<@i32>, value: @i32) { *p = value; }".into(), Some("HUE-T013")),
        ("fn missing(mut x: @i32, b: bool) -> i32 { let y = x; if b { x = y; } return *x; }".into(), Some("HUE-M003")),
        ("fn both(mut x: @i32, b: bool) -> i32 { let y = x; if b { x = y; } else { x = y; } return *x; } fn main() -> i32 { 0 }".into(), None),
        ("fn vacant(mut slot: Option<@i32>, value: @i32) { if slot == None { slot = value; } } fn main() -> i32 { 0 }".into(), None),
        ("fn first(value: @i32) -> i32 { let mut empty: @i32; empty = value; *empty } fn main() -> i32 { 0 }".into(), None),
    ]);
}

#[test]
fn private_write_changes_recheck_only_the_related_caller_facts() {
    let scratch = Scratch::new();
    let project = example("memory_relationships/exported");
    fs::create_dir(scratch.0.join("logic")).unwrap();
    for file in ["hue.toml", "main.hue", "logic/hue.toml", "logic/lib.hue"] {
        fs::copy(project.join(file), scratch.0.join(file)).unwrap();
    }
    let provider = scratch.0.join("logic/lib.hue");
    let good = fs::read_to_string(&provider).unwrap();
    let verify = |cached: bool, success: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_hue"));
        cmd.current_dir(&scratch.0).args(["verify", "--json"]);
        if cached {
            cmd.args(["--proof-cache", "proof.cache", "--cache-explain"]);
        } else {
            cmd.arg("--clean");
        }
        let out = cmd.output().unwrap();
        assert_eq!(
            out.status.success(),
            success,
            "cached={cached}, stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    fn cache_step(report: &Value, name: &str, expected: &str) {
        let entry = report["verification_cache"]["decisions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["function"] == name)
            .unwrap();
        assert_eq!(entry["decision"], expected, "{name}: {entry}");
    }

    fn field_written(report: &Value, field: usize) {
        for name in ["logic::lib::set_payload", "logic::lib::update"] {
            let entry = report["verification"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["function"] == name)
                .unwrap();
            assert_eq!(
                entry["write_footprint"],
                serde_json::json!({
                    "unknown": false, "writes": [{"parameter": 0, "projections": [field]}]
                }),
                "{name}: {entry}"
            );
        }
    }

    // Same inferred write, different value. Recheck the private body, not
    // its wrapper or caller. A cached safety proof is not an output test.
    field_written(&verify(true, true), 1);
    fs::write(
        &provider,
        good.replace("(*slot).value = 42;", "(*slot).value = 43;"),
    )
    .unwrap();
    let changed_value = verify(true, true);
    field_written(&changed_value, 1);
    field_written(&verify(false, true), 1);
    cache_step(
        &changed_value,
        "logic::lib::set_payload",
        "persistent_key_changed",
    );
    for name in ["logic::lib::update", "pkg::main::lookup"] {
        cache_step(&changed_value, name, "persistent_hit");
    }

    for (changed, site) in [
        (
            good.replace("put_first(pair[1..2]);", "put_first(pair[0..1]);"),
            "let selected = pick(",
        ),
        (
            good.replace("(*slot).value = 42;", "(*slot).generation = 7;"),
            "return read(",
        ),
    ] {
        fs::write(&provider, &good).unwrap();
        verify(true, true);
        assert!(verify(true, true).to_string().contains("persistent_hit"));
        fs::write(&provider, changed).unwrap();
        let cached = verify(true, false);
        assert_eq!(cached["diagnostics"], verify(false, false)["diagnostics"]);
        if site == "return read(" {
            // The private helper is last in its file so this edit cannot
            // move the wrapper's source span and force a spurious miss.
            field_written(&cached, 0);
            for name in [
                "logic::lib::set_payload",
                "logic::lib::update",
                "pkg::main::lookup",
            ] {
                cache_step(&cached, name, "persistent_key_changed");
            }
            for name in [
                "logic::lib::read",
                "pkg::main::lookup_after_refresh",
                "pkg::main::route",
            ] {
                cache_step(&cached, name, "persistent_hit");
            }
        }
        let diagnostics = cached["diagnostics"].as_array().unwrap();
        assert!(
            diagnostics.iter().any(|d| d["code"] == "HUE-M009"
                && d["location"]["source_line"]
                    .as_str()
                    .unwrap()
                    .contains(site)),
            "{cached}"
        );
    }
    fs::write(provider, good).unwrap();
    field_written(&verify(true, true), 1);

    // Checking the old generation alone cannot authorize a read after
    // refresh. Removing only the second guard must fail at the read.
    let caller = scratch.0.join("main.hue");
    let original = fs::read_to_string(&caller).unwrap();
    let guard = "if (*observer).generation != token { return -2; }";
    let snapshot = original
        .replace(
            "refresh(&mut slot, incoming);",
            "let saved = (*observer).generation; refresh(&mut slot, incoming);",
        )
        .replace(guard, "if saved != token { return -2; }");
    for invalid in [original.replace(guard, ""), snapshot] {
        fs::write(&caller, invalid).unwrap();
        let stale = verify(true, false);
        assert_eq!(stale["diagnostics"], verify(false, false)["diagnostics"]);
        assert!(
            stale["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "HUE-M009"
                    && d["location"]["source_line"].as_str().unwrap().trim()
                        == "read(observer, token)"
                    && d["required"].to_string().contains("generation == token")),
            "{stale}"
        );
        fs::write(&caller, &original).unwrap();
        verify(true, true);
        verify(false, true);
    }
}

#[test]
fn source_bound_independence_and_destination_coverage_are_separate() {
    check_edits(
        COPY,
        &[
            (
                COPY.replace("req: [dst.len() <= src.len()]", ""),
                Some("HUE-M001"),
            ),
            (
                COPY.replace("req: [Disjoint(src, src.len(), dst, dst.len())]", ""),
                Some("HUE-M090"),
            ),
            (COPY.replace("src.len(), dst", "0, dst"), Some("HUE-M090")),
            (
                COPY.replace("dst[i] = src[i];", "dst[i] = dst[i];"),
                Some("HUE-M090"),
            ),
            (
                COPY.replace("dst[i] = src[i];", "dst[i] = src[i] + 1;"),
                Some("HUE-M007"),
            ),
            (
                COPY.replace("n <= src.len(), n <= 4", "n <= 4"),
                Some("HUE-M009"),
            ),
            (
                COPY.replace(
                    "let used = copy_prefix(src, dst[0..n]);",
                    "let used = copy_prefix(src, dst[0..n]); return dst[n];",
                ),
                Some("HUE-M002"),
            ),
            (
                COPY.replace("dst[i] = src[i];", "dst[i] = src[i] % 99 + 1;"),
                None,
            ),
            (
                COPY.replace(
                    "src: &[i32], dst: &mut [i32]",
                    "dst: &mut [i32], src: &[i32]",
                )
                .replace("copy_prefix(src, dst[0..n])", "copy_prefix(dst[0..n], src)")
                .replace("dst.len() <= src.len()", "src.len() >= dst.len()"),
                None,
            ),
        ],
    );
}

#[test]
fn fixed_capacity_uses_the_same_checked_value_in_either_guard_order() {
    let ordered = "key < (*arena).used && (*arena).used <= (*arena).words.len()";
    check_edits(
        ARENA,
        &[
            (
                ARENA.replace(
                    ordered,
                    "(*arena).used <= (*arena).words.len() && key < (*arena).used",
                ),
                None,
            ),
            (
                ARENA.replace(
                    ordered,
                    "key <= (*arena).used && (*arena).used < (*arena).words.len()",
                ),
                None,
            ),
            (
                ARENA.replace(
                    ordered,
                    "key <= (*arena).used && (*arena).used <= (*arena).words.len()",
                ),
                Some("HUE-M001"),
            ),
            (
                ARENA.replace(ordered, "key < (*arena).used && (*arena).used <= 5"),
                Some("HUE-M001"),
            ),
            (
                ARENA.replace(ordered, "key < (*arena).used"),
                Some("HUE-M001"),
            ),
            (
                r#"fn changed(key: usize, mut used: usize) -> i32 {
            let words = [1,2,3,4];
            if key < used {
                let alias = &mut used;
                *alias = 2;
                if used <= words.len() { return words[key]; }
            }
            0
        }"#
                .into(),
                Some("HUE-M001"),
            ),
        ],
    );
}

#[test]
#[ignore = "requires a native host toolchain or HUE_TEST_PORTABLE_CLI"]
fn native_examples_return_zero_with_both_backends() {
    let scratch = Scratch::new();
    let cli = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for &name in VERIFIED.iter().chain(CONDITIONAL) {
        for backend in ["c", "cranelift"] {
            let index = Path::new(name).file_name().unwrap().to_string_lossy();
            let binary = scratch.0.join(format!("{index}-{backend}.exe"));
            let out = Command::new(&cli)
                .arg("run")
                .arg(example(name))
                .args(["--backend", backend, "--out"])
                .arg(&binary)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{name} ({backend}): {} {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}
