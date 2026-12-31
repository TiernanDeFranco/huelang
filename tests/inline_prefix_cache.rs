use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "hue-inline-prefix-cache-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn write(&self, name: &str, source: &str) {
        fs::write(self.root.join(name), source).unwrap();
    }

    fn verify(&self, flags: &[&str]) -> Value {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_hue"))
            .args(["verify", "--json", "--cache-explain"])
            .arg(self.root.join("main.hue"))
            .args(["--proof-cache"])
            .arg(self.root.join("proofs.json"))
            .args(flags)
            .output()
            .unwrap();
        assert!(
            matches!(output.status.code(), Some(0 | 1)),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stdout)))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for name in [
            "main.hue",
            "model.hue",
            "ops.hue",
            "issue.hue",
            "proofs.json",
        ] {
            let _ = fs::remove_file(self.root.join(name));
        }
        let _ = fs::remove_dir(&self.root);
    }
}

const MODEL: &str = r#"#[invariant(Initialized(data, len))]
#[invariant(len <= 4)]
pub struct Buffer {
    data: [i32; 4],
    pub len: usize,
    pub frontier: usize,
}

pub fn run() -> i32 {
    let mut b: Buffer;
    b.len = 0;
    b.frontier = 0;
    b.data[b.len] = 7;
    b.len += 1;
    b.data[0]
}
"#;

const STD_BUFFER: &str = include_str!("../std/src/collections/buffer.hue");

const STD_SWAP_REMOVE_CALLER: &str = r#"fn main() -> i32 {
    let mut rows = [7, 12, 25, 0];
    let mut used: usize = 3;
    let removed = model::swap_remove(rows[0..used], 1);
    #[assert(removed == 12)];
    #[assert(rows[1] == 25)];
    #[assert(rows[2] == 25)];
    used -= 1;
    #[assert(used == 2)];
    removed
}
"#;

const WRITES_MODEL: &str = r#"pub fn write_slot(items: &mut [i32], i: usize, j: usize) -> i32
    req: [i < items.len(), j < items.len()]
    ens: [WritesOnly(items, i), CopiedFrom(result, old(items[i]))]
{
    let previous = items[i];
    items[i] = 17;
    previous
}
"#;

const WRITES_CALLER: &str = r#"fn main() -> i32 {
    let mut rows = [10, 20, 30, 40];
    let removed = model::write_slot(rows[1..3], 0, 1);
    #[assert(removed == 20)];
    #[assert(rows[2] == 30)];
    removed
}
"#;

fn cache_decision<'a>(result: &'a Value, function: &str) -> &'a str {
    result["verification_cache"]["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["function"] == function)
        .unwrap_or_else(|| panic!("missing cache decision for {function}: {result:#}"))["decision"]
        .as_str()
        .unwrap()
}

fn verification_status<'a>(result: &'a Value, function: &str) -> &'a str {
    result["verification"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["function"] == function)
        .unwrap_or_else(|| panic!("missing verification for {function}: {result:#}"))["summary"]
        ["status"]
        .as_str()
        .unwrap()
}

fn equivalent(actual: &Value, clean: &Value) {
    for field in ["ok", "status", "diagnostics", "verification"] {
        assert_eq!(actual[field], clean[field], "mismatched {field}");
    }
}

#[test]
fn initialized_prefix_field_change_invalidates_external_and_caller_proofs() {
    let fixture = Fixture::new();
    fixture.write("model.hue", MODEL);
    fixture.write("main.hue", "fn main() -> i32 { model::run() }\n");

    let cold = fixture.verify(&[]);
    assert_eq!(cold["status"], "VERIFIED", "{cold:#}");
    let warm = fixture.verify(&[]);
    assert_eq!(warm["status"], "VERIFIED", "{warm:#}");
    assert_eq!(cache_decision(&warm, "pkg::main::main"), "persistent_hit");
    equivalent(&warm, &cold);

    // The record layout is unchanged. Only the initialized-prefix frontier
    // changes, so a cache keyed by ordinary source text must still discard the
    // old dependency summary and every caller depending on it.
    fixture.write(
        "model.hue",
        &MODEL.replace("Initialized(data, len)", "Initialized(data, frontier)"),
    );
    let changed = fixture.verify(&[]);
    assert_eq!(changed["status"], "REJECTED", "{changed:#}");
    assert!(
        changed["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-M002"),
        "{changed:#}"
    );
    assert_ne!(
        cache_decision(&changed, "pkg::main::main"),
        "persistent_hit",
        "changed frontier replayed the old caller proof: {changed:#}"
    );
    equivalent(&changed, &fixture.verify(&["--clean"]));
}

#[test]
fn imported_inline_prefix_cannot_be_constructed_through_private_storage() {
    let fixture = Fixture::new();
    fixture.write("model.hue", MODEL);
    fixture.write(
        "main.hue",
        "fn main() -> i32 {\n\
            let mut b: model::Buffer;\n\
            b.len = 0;\n\
            b.frontier = 0;\n\
            0\n\
        }\n",
    );
    let rejected = fixture.verify(&["--clean"]);
    assert_eq!(rejected["status"], "REJECTED", "{rejected:#}");
    assert!(
        rejected["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-T016"),
        "private inline-prefix fields became externally constructible: {rejected:#}"
    );
}

#[test]
fn std_swap_remove_contract_edits_invalidate_callers_and_restore_cleanly() {
    let fixture = Fixture::new();
    fixture.write("model.hue", STD_BUFFER);
    fixture.write("main.hue", STD_SWAP_REMOVE_CALLER);

    let cold = fixture.verify(&[]);
    assert_eq!(cold["status"], "VERIFIED", "{cold:#}");
    let warm = fixture.verify(&[]);
    assert_eq!(warm["status"], "VERIFIED", "{warm:#}");
    assert_eq!(cache_decision(&warm, "pkg::main::main"), "persistent_hit");
    assert_eq!(verification_status(&warm, "pkg::main::main"), "VERIFIED");
    equivalent(&warm, &cold);

    // Remove only the replacement guarantee. The implementation stays byte
    // for byte identical, so the caller's #[assert(rows[1] == 25)] must be
    // rechecked and rejected instead of replaying the old caller proof.
    let replacement_clause = "          CopiedFrom(live[index], old(live[live.len() - 1])),";
    assert_eq!(STD_BUFFER.matches(replacement_clause).count(), 1);
    let without_replacement = STD_BUFFER.replace(replacement_clause, "");
    assert!(without_replacement.contains("live[index] = live[live.len() - 1];"));
    assert!(
        without_replacement.contains("CopiedFrom(live[live.len() - 1], old(live[live.len() - 1]))")
    );
    fixture.write("model.hue", &without_replacement);
    let changed = fixture.verify(&[]);
    assert_eq!(changed["status"], "REJECTED", "{changed:#}");
    assert!(
        changed["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-M009"),
        "{changed:#}"
    );
    assert_ne!(
        cache_decision(&changed, "pkg::main::main"),
        "persistent_hit",
        "caller replayed a stale replacement proof: {changed:#}"
    );
    let changed_clean = fixture.verify(&["--clean"]);
    assert_eq!(changed_clean["status"], "REJECTED", "{changed_clean:#}");
    equivalent(&changed, &changed_clean);
    let changed_warm = fixture.verify(&[]);
    assert_eq!(changed_warm["status"], "REJECTED", "{changed_warm:#}");
    assert_ne!(
        cache_decision(&changed_warm, "pkg::main::main"),
        "persistent_hit",
        "warm rejection replayed a stale caller proof: {changed_warm:#}"
    );
    equivalent(&changed_warm, &changed_clean);

    fixture.write("model.hue", STD_BUFFER);
    let restored = fixture.verify(&[]);
    assert_eq!(restored["status"], "VERIFIED", "{restored:#}");
    let restored_warm = fixture.verify(&[]);
    assert_eq!(restored_warm["status"], "VERIFIED", "{restored_warm:#}");
    assert_eq!(
        cache_decision(&restored_warm, "pkg::main::main"),
        "persistent_hit",
        "restored caller proof did not persist: {restored_warm:#}"
    );

    // Writing the removed element back in place of the last row must reject
    // the callee and discard all dependent facts.
    let wrong_body = STD_BUFFER.replace(
        "    live[index] = live[live.len() - 1];",
        "    live[index] = removed;",
    );
    fixture.write("model.hue", &wrong_body);
    let wrong = fixture.verify(&[]);
    assert_eq!(wrong["status"], "REJECTED", "{wrong:#}");
    assert_eq!(
        verification_status(&wrong, "pkg::model::swap_remove"),
        "REJECTED",
        "changed callee was accepted: {wrong:#}"
    );
    assert_ne!(
        cache_decision(&wrong, "pkg::model::swap_remove"),
        "persistent_hit",
        "changed callee replayed its old proof: {wrong:#}"
    );
    assert_ne!(
        cache_decision(&wrong, "pkg::main::main"),
        "persistent_hit",
        "caller replayed a proof from the rejected callee: {wrong:#}"
    );
    equivalent(&wrong, &fixture.verify(&["--clean"]));
}

#[test]
fn writes_only_contract_edits_invalidate_subview_callers_and_bodies() {
    let fixture = Fixture::new();
    fixture.write("model.hue", WRITES_MODEL);
    fixture.write("main.hue", WRITES_CALLER);

    let cold = fixture.verify(&[]);
    assert_eq!(cold["status"], "VERIFIED", "{cold:#}");
    let warm = fixture.verify(&[]);
    assert_eq!(warm["status"], "VERIFIED", "{warm:#}");
    assert_eq!(cache_decision(&warm, "pkg::main::main"), "persistent_hit");
    equivalent(&warm, &cold);

    // Widening the allowed write set leaves the unrelated in-window assertion
    // unproven. The caller must be rechecked under the new dependency.
    let widened = WRITES_MODEL.replace("WritesOnly(items, i)", "WritesOnly(items, i, j)");
    fixture.write("model.hue", &widened);
    let changed = fixture.verify(&[]);
    assert_eq!(changed["status"], "REJECTED", "{changed:#}");
    assert!(
        changed["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-M009"),
        "{changed:#}"
    );
    assert_ne!(
        cache_decision(&changed, "pkg::main::main"),
        "persistent_hit",
        "widened WritesOnly contract replayed the old caller proof: {changed:#}"
    );
    let changed_clean = fixture.verify(&["--clean"]);
    assert_eq!(changed_clean["status"], "REJECTED", "{changed_clean:#}");
    equivalent(&changed, &changed_clean);
    let changed_warm = fixture.verify(&[]);
    assert_eq!(changed_warm["status"], "REJECTED", "{changed_warm:#}");
    assert_ne!(
        cache_decision(&changed_warm, "pkg::main::main"),
        "persistent_hit",
        "warm widened-contract rejection replayed stale caller facts: {changed_warm:#}"
    );
    equivalent(&changed_warm, &changed_clean);

    // Restore the narrow contract and make the body violate it with a second
    // write. The callee itself must reject, and no caller proof may survive.
    fixture.write("model.hue", WRITES_MODEL);
    let restored = fixture.verify(&[]);
    assert_eq!(restored["status"], "VERIFIED", "{restored:#}");
    let restored_warm = fixture.verify(&[]);
    assert_eq!(restored_warm["status"], "VERIFIED", "{restored_warm:#}");
    assert_eq!(
        cache_decision(&restored_warm, "pkg::main::main"),
        "persistent_hit",
        "restored narrow WritesOnly proof did not persist: {restored_warm:#}"
    );

    let extra_write = WRITES_MODEL.replace(
        "    items[i] = 17;",
        "    items[i] = 17;\n    items[j] = 19;",
    );
    fixture.write("model.hue", &extra_write);
    let body_changed = fixture.verify(&[]);
    assert_eq!(body_changed["status"], "REJECTED", "{body_changed:#}");
    assert!(
        body_changed["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-M009"),
        "{body_changed:#}"
    );
    assert_eq!(
        verification_status(&body_changed, "pkg::model::write_slot"),
        "REJECTED",
        "extra write escaped the narrow contract: {body_changed:#}"
    );
    assert_ne!(
        cache_decision(&body_changed, "pkg::model::write_slot"),
        "persistent_hit",
        "extra write replayed the old callee proof: {body_changed:#}"
    );
    assert_ne!(
        cache_decision(&body_changed, "pkg::main::main"),
        "persistent_hit",
        "caller replayed facts from the rejected WritesOnly callee: {body_changed:#}"
    );
    equivalent(&body_changed, &fixture.verify(&["--clean"]));
}

#[test]
fn replacing_a_proof_with_a_premise_drops_warm_slice_preservation() {
    let fixture = Fixture::new();
    fixture.write("model.hue", WRITES_MODEL);
    // Isolate the untouched cell from the independent result postcondition.
    fixture.write(
        "main.hue",
        &WRITES_CALLER.replace("    #[assert(removed == 20)];", ""),
    );
    assert_eq!(fixture.verify(&[])["status"], "VERIFIED");
    let warm = fixture.verify(&[]);
    assert_eq!(cache_decision(&warm, "pkg::main::main"), "persistent_hit");

    let limit = "WritesOnly(items, i)";
    let helper = |output: &Value| {
        output["verification"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["function"] == "pkg::model::write_slot")
            .unwrap()
            .clone()
    };
    assert_eq!(helper(&warm)["verified_ensures"][0], limit);
    let conditional = WRITES_MODEL.replace(
        "items[i] = 17;",
        r#"#[trust(i == j, reason = "Matching sensor slots")];
    items[j] = 17;"#,
    );
    fixture.write("model.hue", &conditional);
    let changed = fixture.verify(&[]);
    assert_eq!(changed["status"], "REJECTED", "{changed:#}");
    assert_eq!(changed["assumes_local_trust"], true);
    assert_eq!(helper(&changed)["conditional_ensures"][0], limit);
    assert!(
        helper(&changed)["verified_ensures"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_ne!(
        cache_decision(&changed, "pkg::main::main"),
        "persistent_hit"
    );
    assert_eq!(changed["diagnostics"][0]["code"], "HUE-M009");
    equivalent(&changed, &fixture.verify(&["--clean"]));
}

#[test]
fn append_snapshot_edits_invalidate_the_warm_caller() {
    let model = r#"#[invariant(Initialized(data, len))]
pub struct Rows<T> { pkg data: [T; 4], pkg len: usize }
pub fn push<T: Copy>(r: &mut Rows<T>, value: T, other: T)
    req: [(*r).len < 4]
    ens: [(*r).len == old((*r).len) + 1,
          WritesOnly((*r).data, old((*r).len)),
          CopiedFrom((*r).data[old((*r).len)], old(value))]
{
    (*r).data[(*r).len] = value;
    (*r).len += 1;
}
"#;
    let caller = r#"use model::Rows;
fn main() -> i32 {
    let mut b: Rows<i32>;
    b.len = 0;
    model::push(&mut b, 7, 8);
    model::push(&mut b, 9, 10);
    #[assert(b.data[0] == 7 && b.data[1] == 9)];
    0
}
"#;
    let fixture = Fixture::new();
    fixture.write("main.hue", caller);
    fixture.write("model.hue", model);
    let cold = fixture.verify(&[]);
    assert_eq!(cold["status"], "VERIFIED", "{cold:#}");
    let warm = fixture.verify(&[]);
    equivalent(&warm, &cold);
    for name in ["pkg::main::main", "pkg::model::push"] {
        assert_eq!(cache_decision(&warm, name), "persistent_hit");
    }
    let changed = model
        .replace("old(value)", "old(other)")
        .replace("= value;", "= other;");
    fixture.write("model.hue", &changed);
    let next = fixture.verify(&[]);
    assert_eq!(next["status"], "REJECTED", "{next:#}");
    assert_eq!(verification_status(&next, "pkg::model::push"), "VERIFIED");
    assert_eq!(next["diagnostics"][0]["code"], "HUE-M009");
    assert_ne!(cache_decision(&next, "pkg::main::main"), "persistent_hit");
    equivalent(&next, &fixture.verify(&["--clean"]));
}

#[test]
fn inline_record_callers_recheck_each_element_guarantee_and_store() {
    // Keep the data field at projection 1 and write row 0 through a
    // symbolic index. Confusing the field and row loses the other row.
    let model = r#"#[invariant(Initialized(data, len))]
pub struct Rows<T> { pkg len: usize, pkg data: [T; 4] }

pub fn replace<T: Copy>(r: &mut Rows<T>, i: usize, j: usize, v: T) -> T
    req: [i < (*r).len, j < (*r).len]
    ens: [WritesOnly((*r).data, i), CopiedFrom(result, old((*r).data[i]))]
{
    let previous = (*r).data[i];
    (*r).data[i] = v;
    previous
}
"#;
    let caller = r#"use model::Rows;
fn main() -> i32 {
    let mut b: Rows<i32>;
    b.len = 0;
    b.data[0] = 7;
    b.len += 1;
    b.data[1] = 8;
    b.len += 1;
    let old_value = model::replace(&mut b, 0, 1, 17);
    #[assert(old_value == 7)];
    #[assert(b.data[1] == 8)];
    old_value
}
"#;
    let fixture = Fixture::new();
    fixture.write("main.hue", caller);
    for (from, to, failed_line, callee_status) in [
        (
            "WritesOnly((*r).data, i)",
            "WritesOnly((*r).data, i, j)",
            "#[assert(b.data[1] == 8)]",
            "VERIFIED",
        ),
        (
            ", CopiedFrom(result, old((*r).data[i]))",
            "",
            "#[assert(old_value == 7)]",
            "VERIFIED",
        ),
        (
            "(*r).data[i] = v;",
            "(*r).data[i] = v;\n    (*r).data[j] = v;",
            "(*r).data[j] = v;",
            "REJECTED",
        ),
    ] {
        fixture.write("model.hue", model);
        let cold = fixture.verify(&[]);
        assert_eq!(cold["status"], "VERIFIED", "{cold:#}");
        let warm = fixture.verify(&[]);
        equivalent(&warm, &cold);
        assert_eq!(cache_decision(&warm, "pkg::main::main"), "persistent_hit");

        assert_eq!(model.matches(from).count(), 1);
        fixture.write("model.hue", &model.replace(from, to));
        let changed = fixture.verify(&[]);
        assert_eq!(changed["status"], "REJECTED", "{changed:#}");
        assert_eq!(
            verification_status(&changed, "pkg::model::replace"),
            callee_status
        );
        assert_ne!(
            cache_decision(&changed, "pkg::main::main"),
            "persistent_hit"
        );
        assert!(
            changed["diagnostics"].as_array().unwrap().iter().any(|d| {
                d["code"] == "HUE-M009"
                    && d["location"]["source_line"]
                        .as_str()
                        .is_some_and(|line| line.contains(failed_line))
            }),
            "expected failure on {failed_line}: {changed:#}"
        );
        equivalent(&changed, &fixture.verify(&["--clean"]));
    }
}

const NESTED_MODEL: &str = r#"#[invariant(Initialized(data, len))]
pub struct Column<T> {
    pkg len: usize,
    pkg data: [T; 4],
}

#[invariant(left.len == right.len)]
pub struct Pair<T> {
    pkg left: Column<T>,
    pkg right: Column<T>,
}
"#;

#[test]
fn removing_either_lookup_guarantee_invalidates_the_two_way_caller() {
    let fixture = Fixture::new();
    let model = include_str!("../std/src/collections/sparse.hue");
    fixture.write(
        "main.hue",
        r#"use model::{Key,lookup};
fn check_match(s:&[usize], d:&[Key], key:Key) {
    let found=lookup(s,d,key);
    if found==None {return;}
    let row=found.inner();
    #[assert(key.slot<s.len() && s[key.slot]==row)];
    #[assert(d[row].slot==key.slot && d[row].generation==key.generation)];
}
fn main()->i32 {0}"#,
    );
    for (from, to) in [
        (
            "dense[result.inner()] == wanted",
            "result.inner() < dense.len()",
        ),
        (
            "sparse[wanted.slot] == result.inner()",
            "wanted.slot < sparse.len()",
        ),
        (
            "if key.generation != wanted.generation",
            "if key.generation == wanted.generation",
        ),
        ("let row = sparse[wanted.slot];", "let row: usize = 0;"),
        (
            "if key.generation != wanted.generation { return None; }",
            r#"let actual=key.generation; let expected=wanted.generation;
                   #[trust(actual==expected, reason="caller validated generation")];"#,
        ),
    ] {
        fixture.write("model.hue", model);
        let good = fixture.verify(&[]);
        assert_eq!(good["status"], "VERIFIED", "{}", good["diagnostics"]);
        let warm = fixture.verify(&[]);
        assert_eq!(
            cache_decision(&warm, "pkg::main::check_match"),
            "persistent_hit"
        );
        let changed = model.replace(from, to);
        assert_ne!(model, changed);
        fixture.write("model.hue", &changed);
        let rejected = fixture.verify(&[]);
        assert_eq!(rejected["status"], "REJECTED", "{from}");
        if to.contains("#trust") {
            assert_eq!(rejected["assumes_local_trust"], true);
            let lookup = rejected["verification"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["function"] == "pkg::model::lookup")
                .unwrap();
            assert!(lookup["verified_ensures"].as_array().unwrap().is_empty());
            assert_eq!(lookup["conditional_ensures"].as_array().unwrap().len(), 4);
            assert_ne!(
                cache_decision(&rejected, "pkg::main::check_match"),
                "persistent_hit"
            );
        }
        assert!(
            rejected["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "HUE-M009"),
            "{}",
            rejected["diagnostics"]
        );
        equivalent(&rejected, &fixture.verify(&["--clean"]));
    }
}

#[test]
fn sparse_store_rejects_wrong_insert_and_remap_even_after_a_cache_hit() {
    let fixture = Fixture::new();
    fixture.write(
        "issue.hue",
        include_str!("../examples/sparse_store/issue.hue"),
    );
    fixture.write(
        "main.hue",
        include_str!("../examples/sparse_store/main.hue"),
    );
    fixture.write(
        "model.hue",
        include_str!("../examples/sparse_store/model.hue"),
    );
    let ops = include_str!("../examples/sparse_store/ops.hue");
    for (from, to) in [
        ("data[key.slot] = next;", "data[key.slot] = 4;"),
        ("data[moved.slot] = index;", "data[moved.slot] = last;"),
        (
            "data[removed_key.slot] = 4;",
            "data[removed_key.slot] = index;",
        ),
        (
            "if (*self).sparse.data[moved.slot] != last { return None; }",
            "",
        ),
    ] {
        fixture.write("ops.hue", ops);
        let baseline = fixture.verify(&[]);
        assert_eq!(
            baseline["status"], "VERIFIED",
            "{}",
            baseline["diagnostics"]
        );
        assert_eq!(
            cache_decision(&fixture.verify(&[]), "pkg::main::main"),
            "persistent_hit"
        );
        let changed = ops.replace(from, to);
        assert_ne!(changed, ops);
        fixture.write("ops.hue", &changed);
        let bad = fixture.verify(&[]);
        assert_eq!(bad["status"], "REJECTED", "{from}");
        assert!(
            bad["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "HUE-M009"),
            "{from}: {}",
            bad["diagnostics"]
        );
        equivalent(&bad, &fixture.verify(&["--clean"]));
    }
}

// Specialize the proof, never the executable. The extra inputs name an
// arbitrary live association. The generic body, original guarantees and
// separate modules come straight from the example. Every live watch is
// either before the last row or exactly that row.
fn removal_with_observer(tail: bool) -> String {
    let ops = include_str!("../examples/sparse_store/ops.hue").replace("\r\n", "\n");
    let header = "pub fn remove(&mut self, key: Key) -> Option<T>\n        ens: [";
    assert_eq!(ops.matches(header).count(), 1);
    let (relation, position) = if tail {
        (
            "==",
            "result != None || (*self).sparse.data[keep.slot] == watch,
              result == None || (*self).sparse.data[keep.slot] < watch",
        )
    } else {
        ("<", "(*self).sparse.data[keep.slot] == watch")
    };
    let observed = format!(
        "pub fn remove(&mut self, key: Key, keep: Key, watch: usize) -> Option<T>
        req: [watch < (*self).entities.len, keep.slot < (*self).sparse.len,
              (*self).entities.data[watch].slot == keep.slot,
              (*self).entities.data[watch].generation == keep.generation,
              (*self).sparse.data[keep.slot] == watch, keep.slot != key.slot,
              watch {relation} (*self).entities.len - 1]
        ens: [(*self).sparse.data[keep.slot] < (*self).entities.len,
              {position},
              (*self).entities.data[(*self).sparse.data[keep.slot]] == keep,
              CopiedFrom((*self).components.data[(*self).sparse.data[keep.slot]], old((*self).components.data[watch])),
              "
    );
    ops.replacen(header, &observed, 1)
}

#[test]
fn removing_by_key_preserves_every_other_live_association() {
    const REMOVE: &str = "pkg::ops::impl(pkg::model::Store<T>)::remove";
    const INVERSE: &str = "(*self).sparse.data[keep.slot] < (*self).entities.len";
    const KEY: &str = "(*self).entities.data[(*self).sparse.data[keep.slot]] == keep";
    const COPY: &str = "CopiedFrom((*self).components.data[(*self).sparse.data[keep.slot]]";
    let fixture = Fixture::new();
    fixture.write("main.hue", "use model; use ops; fn main() -> i32 { 0 }");
    fixture.write(
        "model.hue",
        include_str!("../examples/sparse_store/model.hue"),
    );
    let verify = |clean: bool| {
        let mut flags = vec!["--audit", "--deny-trust", "--deny-unchecked"];
        if clean {
            flags.push("--clean");
        }
        fixture.verify(&flags)
    };
    for tail in [false, true] {
        let ops = removal_with_observer(tail);
        let reject = |from: &str, to: &str, failed_clause: &str| {
            fixture.write("ops.hue", &ops);
            let good = verify(false);
            assert_eq!(good["status"], "VERIFIED", "{}", good["diagnostics"]);
            assert_eq!(verification_status(&good, REMOVE), "VERIFIED");
            let warm = verify(false);
            equivalent(&warm, &good);
            assert_eq!(cache_decision(&warm, REMOVE), "persistent_hit");

            let (before, method) = ops.split_once("pub fn remove(").unwrap();
            assert_eq!(method.matches(from).count(), 1, "{from}");
            let changed = format!("{before}pub fn remove({}", method.replace(from, to));
            fixture.write("ops.hue", &changed);
            let bad = verify(false);
            assert_eq!(bad["status"], "REJECTED", "tail={tail}, {from}");
            assert_ne!(cache_decision(&bad, REMOVE), "persistent_hit");
            assert_eq!(verification_status(&bad, REMOVE), "REJECTED");
            assert!(
                bad["diagnostics"].as_array().unwrap().iter().any(|d| {
                    d["code"] == "HUE-M009"
                        && d["location"]["source_line"]
                            .as_str()
                            .is_some_and(|line| line.contains(failed_clause))
                }),
                "tail={tail}, {from}: {}",
                bad["diagnostics"]
            );
            equivalent(&bad, &verify(true));
        };
        reject(", keep.slot != key.slot", "", INVERSE);
        reject(
            "(*self).sparse.data[keep.slot] == watch, keep.slot",
            "keep.slot",
            INVERSE,
        );
        reject(
            "(*self).entities.data[watch].generation == keep.generation,",
            "",
            KEY,
        );
        reject(
            "if row == None { return None; };",
            "if row == None { (*self).sparse.data[keep.slot] = 4; return None; };",
            INVERSE,
        );
        if tail {
            reject(
                "result == None || (*self).sparse.data[keep.slot] < watch",
                "result == None || (*self).sparse.data[keep.slot] == watch",
                "== watch",
            );
        } else {
            reject(
                "if (*self).sparse.data[moved.slot] != last { return None; }",
                "if moved.slot == key.slot { return None; }",
                INVERSE,
            );
        }
        let row = if tail { "index" } else { "watch" };
        for (column, wrong, clause) in [("components", "removed", COPY), ("entities", "key", KEY)] {
            reject(
                "        self.remove_at(index)",
                &format!(
                    "        let removed = self.remove_at(index);
        if {row} < (*self).{column}.len {{ (*self).{column}.data[{row}] = {wrong}; }};
        removed"
                ),
                clause,
            );
        }
        reject(
            "        self.remove_at(index)",
            "        let removed = self.remove_at(index);
        (*self).sparse.data[keep.slot] = 4;
        removed",
            INVERSE,
        );
    }
}

#[test]
fn removing_by_key_refuses_a_stale_generation_in_the_same_slot() {
    const REMOVE: &str = "pkg::ops::impl(pkg::model::Store<T>)::remove";
    let ops = include_str!("../examples/sparse_store/ops.hue").replace("\r\n", "\n");
    let header = "pub fn remove(&mut self, key: Key) -> Option<T>\n        ens: [";
    assert_eq!(ops.matches(header).count(), 1);
    let observed = ops.replace(
        header,
        "pub fn remove(&mut self, key: Key, watch: usize) -> Option<T>
        req: [watch < (*self).entities.len, key.slot < (*self).sparse.len,
              (*self).sparse.data[key.slot] == watch,
              (*self).entities.data[watch].slot == key.slot,
              (*self).entities.data[watch].generation != key.generation]
        ens: [result == None,
              (*self).entities.len == old((*self).entities.len),
              (*self).sparse.data[key.slot] == watch,
              CopiedFrom((*self).entities.data[watch], old((*self).entities.data[watch])),
              CopiedFrom((*self).components.data[watch], old((*self).components.data[watch])),
              ",
    );
    let fixture = Fixture::new();
    fixture.write("main.hue", "use model; use ops; fn main() -> i32 { 0 }");
    fixture.write(
        "model.hue",
        include_str!("../examples/sparse_store/model.hue"),
    );
    let flags = ["--audit", "--deny-trust", "--deny-unchecked"];
    fixture.write("ops.hue", &observed);
    let good = fixture.verify(&flags);
    assert_eq!(good["status"], "VERIFIED", "{}", good["diagnostics"]);
    let (before, method) = observed.split_once("pub fn remove(").unwrap();
    for (from, to, clause) in [
        (
            "generation != key.generation",
            "generation == key.generation",
            "ens: [result == None,",
        ),
        (
            "data[key.slot] == watch,",
            "data[key.slot] <= watch,",
            "ens: [result == None,",
        ),
        (
            "let row = lookup(",
            "(*self).entities.data[watch] = key;\n        let row = lookup(",
            "ens: [result == None,",
        ),
        (
            "if row == None { return None; };",
            "if row == None { (*self).sparse.data[key.slot] = 4; return None; };",
            "sparse.data[key.slot] == watch",
        ),
    ] {
        let warm = fixture.verify(&flags);
        equivalent(&warm, &good);
        assert_eq!(cache_decision(&warm, REMOVE), "persistent_hit");
        assert!(method.contains(from));
        let changed = format!("{before}pub fn remove({}", method.replacen(from, to, 1));
        fixture.write("ops.hue", &changed);
        let bad = fixture.verify(&flags);
        assert_ne!(cache_decision(&bad, REMOVE), "persistent_hit");
        assert_eq!(verification_status(&bad, REMOVE), "REJECTED");
        assert!(
            bad["diagnostics"].as_array().unwrap().iter().any(|d| {
                d["code"] == "HUE-M009"
                    && d["location"]["source_line"]
                        .as_str()
                        .is_some_and(|line| line.contains(clause))
            }),
            "{to}: {}",
            bad["diagnostics"]
        );
        equivalent(
            &bad,
            &fixture.verify(&["--audit", "--deny-trust", "--deny-unchecked", "--clean"]),
        );
        fixture.write("ops.hue", &observed);
        equivalent(&fixture.verify(&flags), &good);
    }
}

#[test]
fn removing_by_key_moves_the_tail_to_the_exact_entry_row_of_the_victim() {
    // Keep the unrestricted tail proof above. This additional observation
    // names the entry inverse when the requested slot exists, even if the
    // candidate is stale or the generation is wrong.
    const REMOVE: &str = "pkg::ops::impl(pkg::model::Store<T>)::remove";
    const ENTRY: &str = "(*self).sparse.data[key.slot] == victim";
    const EXIT: &str = "result == None || (*self).sparse.data[keep.slot] == victim";
    let ops = removal_with_observer(true)
        .replace("watch: usize)", "watch: usize, victim: usize)")
        .replace(
            "req: [watch <",
            &format!("req: [key.slot < (*self).sparse.len, {ENTRY}, watch <"),
        )
        .replace(
            "ens: [(*self).sparse.data[keep.slot]",
            &format!("ens: [{EXIT},\n              (*self).sparse.data[keep.slot]"),
        );
    assert_eq!(ops.matches(ENTRY).count(), 1);
    assert_eq!(ops.matches(EXIT).count(), 1);
    let fixture = Fixture::new();
    fixture.write("main.hue", "use model; use ops; fn main() -> i32 { 0 }");
    fixture.write(
        "model.hue",
        include_str!("../examples/sparse_store/model.hue"),
    );
    let flags = ["--audit", "--deny-trust", "--deny-unchecked"];
    fixture.write("ops.hue", &ops);
    let good = fixture.verify(&flags);
    assert_eq!(
        verification_status(&good, REMOVE),
        "VERIFIED",
        "{}",
        good["diagnostics"]
    );
    for (from, to) in [
        (ENTRY, "(*self).sparse.data[key.slot] <= victim"),
        (
            EXIT,
            "result == None || (*self).sparse.data[keep.slot] != victim",
        ),
    ] {
        let warm = fixture.verify(&flags);
        equivalent(&warm, &good);
        assert_eq!(cache_decision(&warm, REMOVE), "persistent_hit");
        fixture.write("ops.hue", &ops.replace(from, to));
        let bad = fixture.verify(&flags);
        assert_eq!(verification_status(&bad, REMOVE), "REJECTED");
        assert_ne!(cache_decision(&bad, REMOVE), "persistent_hit");
        assert!(
            bad["diagnostics"].as_array().unwrap().iter().any(|d| {
                d["code"] == "HUE-M009"
                    && d["location"]["source_line"].as_str().is_some_and(|line| {
                        line.contains("result == None || (*self).sparse.data[keep.slot]")
                            && line.contains("victim")
                    })
            }),
            "{}",
            bad["diagnostics"]
        );
        equivalent(
            &bad,
            &fixture.verify(&["--clean", "--audit", "--deny-trust", "--deny-unchecked"]),
        );
        fixture.write("ops.hue", &ops);
        equivalent(&fixture.verify(&flags), &good);
    }
}

const REFUSAL: &str = include_str!("fixtures/std_stress_sparse_refusal.hue");
const STRICT: &[&str] = &["--audit", "--deny-trust", "--deny-unchecked"];
const STRICT_CLEAN: &[&str] = &["--audit", "--deny-trust", "--deny-unchecked", "--clean"];

fn refusal_fixture() -> Fixture {
    let f = Fixture::new();
    f.write(
        "model.hue",
        include_str!("../examples/sparse_store/model.hue"),
    );
    f.write("ops.hue", include_str!("../examples/sparse_store/ops.hue"));
    f.write("main.hue", REFUSAL);
    f
}

fn rejected_observation(f: &Fixture, assertion: &str) -> Value {
    let bad = f.verify(STRICT);
    assert_eq!(bad["status"], "REJECTED");
    assert_ne!(cache_decision(&bad, "pkg::main::observe"), "persistent_hit");
    assert!(
        bad["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "HUE-M009"
                && d["location"]["source_line"]
                    .as_str()
                    .is_some_and(|line| line.contains(assertion))),
        "{}",
        bad["diagnostics"]
    );
    equivalent(&bad, &f.verify(STRICT_CLEAN));
    bad
}

#[test]
fn refusal_write_invalidates_warm_caller_even_with_identical_field_set() {
    const REMOVE: &str = "pkg::ops::impl(pkg::model::Store<T>)::remove";
    fn footprint(r: &Value) -> &Value {
        &r["verification"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["function"] == REMOVE)
            .unwrap()["write_footprint"]
    }
    let f = refusal_fixture();
    let ops = include_str!("../examples/sparse_store/ops.hue");
    let (head, body) = ops.split_once("pub fn remove(").unwrap();
    let write = "if key.slot < (*self).sparse.len { (*self).sparse.data[key.slot] = 4; };";
    let variant = |effect: &str| {
        format!(
            "{head}pub fn remove({}",
            body.replacen(
                "if row == None { return None; };",
                &format!("if row == None {{ {effect} return None; }};"),
                1
            )
        )
    };
    // Even writing the same value through an alias counts as a write.
    let alias = "let q = self; if (*q).components.len > 0 { (*q).components.data[0] = (*q).components.data[0]; };";
    let width = alias.len().max(write.len());
    let good = variant(&" ".repeat(width));
    f.write("ops.hue", &good);
    let cold = f.verify(STRICT);
    assert_eq!(cold["status"], "VERIFIED", "{}", cold["diagnostics"]);
    assert_eq!(footprint(&cold)["only_on_some"], true);
    let warm = f.verify(STRICT);
    assert_eq!(
        cache_decision(&warm, "pkg::main::observe"),
        "persistent_hit"
    );
    equivalent(&warm, &cold);
    assert_eq!(warm["audit"], cold["audit"]);

    for effect in [write, alias] {
        f.write("ops.hue", &variant(&format!("{effect:width$}")));
        let bad = rejected_observation(&f, "sparse.data[keep.slot] == watch");
        assert_eq!(verification_status(&bad, REMOVE), "VERIFIED");
        assert_eq!(footprint(&bad)["writes"], footprint(&cold)["writes"]);
        assert!(footprint(&bad).get("only_on_some").is_none());
        f.write("ops.hue", &good);
        equivalent(&f.verify(STRICT), &cold);
    }
}

#[test]
fn refusal_samples_require_matching_outcome_and_no_intervening_write() {
    let f = refusal_fixture();
    assert_eq!(f.verify(STRICT)["status"], "VERIFIED");
    let before = |stmt: &str| REFUSAL.replace("let outcome", &format!("{stmt} let outcome"));
    for (source, assertion) in [
        (before("#[assert((*p).entities.len == n)];"), "entities.len == n"),
        (REFUSAL.replace("if outcome == None", "if outcome != None"), "entities.len == n"),
        (before("let again = p.remove(key);"), "entities.len == n"),
        (REFUSAL.replace("let outcome = removed;", "let outcome = p.read(key);"), "entities.len == n"),
        (before("(*p).sparse.data[keep.slot] = 4;"), "sparse.data[keep.slot] == watch"),
        (before("let q = p; if watch < (*q).components.len { (*q).components.data[watch] = 77; }"), "components.data[watch] == previous"),
        (REFUSAL.replace("#[assert((*p).entities.len < n)];", "if watch < (*p).components.len { #[assert((*p).components.data[watch] == previous)]; }"),"components.data[watch] == previous"),
    ] {
        assert_ne!(source, REFUSAL);
        f.write("main.hue", &source);
        rejected_observation(&f, assertion);
    }
}

#[path = "fixtures/sparse_mutations.rs"]
mod sparse_mutations;

const MOVING: &str = include_str!("fixtures/std_stress_sparse_moving.hue");
const KEY_REMOVE: &str = "pkg::ops::impl(pkg::model::Store<T>)::remove";

fn removal_effects(r: &Value) -> &Value {
    &r["verification"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["function"] == KEY_REMOVE)
        .unwrap()["write_footprint"]
}

const INSERT_CALLER: &str = include_str!("fixtures/sparse_insert_generic.hue");
const INSERT: &str = "pkg::ops::impl(pkg::model::Store<T>)::insert";

fn insert_effects(r: &Value) -> &Value {
    &r["verification"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["function"] == INSERT)
        .unwrap()["write_footprint"]
}

// Separate method-body proof for an occupied slot, including requests
// with a different generation. No observer is passed to production code.
#[test]
fn insertion_into_an_occupied_slot_refuses_without_replacing_its_row() {
    let f = refusal_fixture();
    f.write("main.hue", "use model; use ops; fn main() -> i32 { 0 }");
    let ops = include_str!("../examples/sparse_store/ops.hue").replace("\r\n", "\n");
    let header = "key: Key, value: T) -> bool\n        ens: [";
    assert_eq!(ops.matches(header).count(), 1);
    let observed = ops.replace(
        header,
        "key: Key, value: T, watch: usize) -> bool
        req: [key.slot < (*self).sparse.len, watch < (*self).entities.len,
              (*self).sparse.data[key.slot] == watch]
        ens: [result == false,
              (*self).entities.len == old((*self).entities.len),
              (*self).components.len == old((*self).components.len),
              (*self).sparse.data[key.slot] == watch,
              CopiedFrom((*self).entities.data[watch], old((*self).entities.data[watch])),
              CopiedFrom((*self).components.data[watch], old((*self).components.data[watch])),
              ",
    );
    for (fault, clause) in [
        (
            observed.replace(
                "data[key.slot] < (*self).entities.len",
                "data[key.slot] > (*self).entities.len",
            ),
            "result == false",
        ),
        (
            sparse_mutations::overwrite_full(&observed),
            "CopiedFrom((*self).components.data[watch]",
        ),
    ] {
        assert_ne!(fault, observed);
        f.write("ops.hue", &observed);
        let good = f.verify(STRICT);
        assert_eq!(good["status"], "VERIFIED", "{}", good["diagnostics"]);
        equivalent(&good, &f.verify(STRICT_CLEAN));
        assert_eq!(cache_decision(&f.verify(STRICT), INSERT), "persistent_hit");
        f.write("ops.hue", &fault);
        let bad = f.verify(STRICT);
        assert_eq!(verification_status(&bad, INSERT), "REJECTED");
        assert_ne!(cache_decision(&bad, INSERT), "persistent_hit");
        assert!(
            bad["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "HUE-M009"
                    && d["location"]["source_line"]
                        .as_str()
                        .is_some_and(|line| line.contains(clause))),
            "{}",
            bad["diagnostics"]
        );
        equivalent(&bad, &f.verify(STRICT_CLEAN));
    }
}

#[test]
fn insertion_preserves_generic_and_concrete_live_associations() {
    let f = refusal_fixture();
    for source in [
        INSERT_CALLER,
        include_str!("fixtures/std_stress_sparse_insert.hue"),
    ] {
        f.write("main.hue", source);
        let cold = f.verify(STRICT);
        assert_eq!(cold["status"], "VERIFIED", "{}", cold["diagnostics"]);
        let effects = insert_effects(&cold);
        assert_eq!(effects["indexed"].as_array().unwrap().len(), 4);
        assert_ne!(effects["only_on_some"], true);
        assert!(effects.get("required_match").is_none());
        assert!(effects.get("forwarded").is_none());
        equivalent(&cold, &f.verify(STRICT_CLEAN));
        let warm = f.verify(STRICT);
        equivalent(&cold, &warm);
        assert_eq!(
            cache_decision(&warm, "pkg::main::observe"),
            "persistent_hit"
        );
    }
}

#[test]
fn insertion_rechecks_changed_coordinates_on_success_and_refusal() {
    let f = refusal_fixture();
    let ops = include_str!("../examples/sparse_store/ops.hue");
    f.write("main.hue", INSERT_CALLER);
    let original = f.verify(STRICT);
    assert_eq!(original["status"], "VERIFIED");
    let assert_lost = |changed: &str| {
        assert_ne!(changed, ops);
        f.write("ops.hue", changed);
        let bad = rejected_observation(&f, "sparse.data[keep.slot] == watch");
        assert_eq!(verification_status(&bad, INSERT), "VERIFIED");
        assert_eq!(
            insert_effects(&original)["writes"],
            insert_effects(&bad)["writes"]
        );
        assert!(insert_effects(&bad).get("indexed").is_none());
    };
    for (column, value) in [("components", "value"), ("entities", "key")] {
        let write = |index: &str| {
            ops.replace("(*self).sparse.data[key.slot] = next;",
            &format!("(*self).{column}.data[{index}] = {value};\n        (*self).sparse.data[key.slot] = next;"))
        };
        let good = write("next");
        let bad = write("0   ");
        assert_eq!(good.len(), bad.len());
        f.write("ops.hue", &good);
        let ok = f.verify(STRICT);
        assert_eq!(ok["status"], "VERIFIED", "{}", ok["diagnostics"]);
        assert_eq!(
            cache_decision(&f.verify(STRICT), "pkg::main::observe"),
            "persistent_hit"
        );
        assert_lost(&bad);
    }
    assert_lost(&ops.replace("let next = (*self).entities.len;",
        "if (*self).sparse.len > 0 { (*self).sparse.data[0] = 4; }\n        let next = (*self).entities.len;"));
    // The same slice index selects a different backing slot after rebasing.
    let view = |offset: usize| {
        ops.replace(
            "let next = (*self).entities.len;",
            &format!(
                "if key.slot < 4 && (*self).sparse.len == 8 {{
            let mut slots = (*self).sparse.data[{offset}..8];
            slots[key.slot] = 4;
        }}
        let next = (*self).entities.len;"
            ),
        )
    };
    f.write("ops.hue", &view(0));
    assert_eq!(f.verify(STRICT)["status"], "VERIFIED");
    assert_eq!(
        cache_decision(&f.verify(STRICT), "pkg::main::observe"),
        "persistent_hit"
    );
    assert_lost(&view(1));
    assert_lost(&sparse_mutations::overwrite_full(ops));
    f.write("ops.hue", ops);
    equivalent(&original, &f.verify(STRICT));
}

#[test]
fn insertion_needs_separation_live_lengths_and_no_later_alias_store() {
    let f = refusal_fixture();
    let ops = include_str!("../examples/sparse_store/ops.hue").replace("\r\n", "\n");
    f.write("main.hue", INSERT_CALLER);
    f.write("ops.hue", &ops.replace("(*self).entities.len >= old((*self).entities.len),\n              (*self).components.len >= old((*self).components.len),", ""));
    rejected_observation(&f, "watch < (*p).entities.len");
    // Without the vacancy proof even a known occupant cannot be retained.
    f.write("ops.hue", &sparse_mutations::occupied_guard(&ops, "=="));
    f.write(
        "main.hue",
        &INSERT_CALLER.replace("keep.slot != key.slot", "keep.slot == key.slot"),
    );
    rejected_observation(&f, "sparse.data[keep.slot] == watch");
    f.write("ops.hue", &ops);
    for predicate in ["added", "!added"] {
        let assertion = format!("#[assert({predicate})];");
        f.write(
            "main.hue",
            &INSERT_CALLER.replace(
                "    p.insert(key, value)",
                &format!("    let added = p.insert(key, value);\n    {assertion}\n    added"),
            ),
        );
        rejected_observation(&f, &assertion);
    }
    for (col, value, assertion) in [
        ("entities", "key", "entities.data[watch] == keep"),
        ("components", "value", "CopiedFrom("),
    ] {
        let edited = INSERT_CALLER.replace("    p.insert(key, value)", &format!(
            "    let q = p; let added = p.insert(key, value);\n    #[assert(watch < (*q).entities.len)];\n    (*q).{col}.data[watch] = {value};\n    added"));
        f.write("main.hue", &edited);
        rejected_observation(&f, assertion);
    }
}

const OCCUPIED: &str = include_str!("fixtures/std_stress_sparse_occupied.hue");
const OCCUPIED_GENERIC: &str = include_str!("fixtures/sparse_occupied_generic.hue");

#[test]
fn occupied_public_calls_preserve_a_live_association_for_any_requested_slot() {
    let f = refusal_fixture();
    for source in [
        OCCUPIED,
        OCCUPIED_GENERIC,
        include_str!("fixtures/sparse_any_insert_generic.hue"),
    ] {
        f.write("main.hue", source);
        let cold = f.verify(STRICT);
        assert_eq!(cold["status"], "VERIFIED", "{}", cold["diagnostics"]);
        assert!(insert_effects(&cold)["required_vacancy"].is_object());
        equivalent(&cold, &f.verify(STRICT_CLEAN));
        let warm = f.verify(STRICT);
        equivalent(&warm, &cold);
        assert_eq!(
            cache_decision(&warm, "pkg::main::observe"),
            "persistent_hit"
        );
    }
}

#[test]
fn occupied_public_proof_depends_on_guard_even_with_identical_write_indices() {
    let f = refusal_fixture();
    f.write("main.hue", OCCUPIED);
    let ops = include_str!("../examples/sparse_store/ops.hue");
    let good = sparse_mutations::occupied_guard(ops, "<");
    let bad = sparse_mutations::occupied_guard(ops, "==");
    assert_eq!(good.len(), bad.len());
    let guard = "if (*self).sparse.data[key.slot] < (*self).entities.len { return false; }";
    // Isolate the no-write success case from the method's length guarantee.
    let weak = ops.replace("result == false ||", "true ||");
    for (valid, fault) in [
        (good, bad),
        (
            ops.to_owned(),
            ops.replace(guard, &guard.replace("key.slot", "0")),
        ),
        (
            weak.clone(),
            weak.replace(guard, &guard.replace("return false", "return true")),
        ),
    ] {
        assert_ne!(valid, fault);
        f.write("ops.hue", &valid);
        let before = f.verify(STRICT);
        assert_eq!(before["status"], "VERIFIED", "{}", before["diagnostics"]);
        assert_eq!(
            cache_decision(&f.verify(STRICT), "pkg::main::observe"),
            "persistent_hit"
        );
        f.write("ops.hue", &fault);
        let after = rejected_observation(&f, "#[assert(!added)]");
        assert_eq!(verification_status(&after, INSERT), "VERIFIED");
        for name in ["writes", "indexed"] {
            assert_eq!(insert_effects(&before)[name], insert_effects(&after)[name]);
        }
        assert!(insert_effects(&after).get("required_vacancy").is_none());
        f.write("ops.hue", &valid);
        equivalent(&before, &f.verify(STRICT));
    }
    let writes_on_refusal = ops.replace(
        guard,
        &guard.replace(
            "return false;",
            "(*self).sparse.data[key.slot] = 4; return false;",
        ),
    );
    f.write("ops.hue", &writes_on_refusal);
    let after = rejected_observation(&f, "#[assert(!added)]");
    assert_eq!(verification_status(&after, INSERT), "VERIFIED");
    assert!(insert_effects(&after).get("required_vacancy").is_none());
}

#[test]
fn occupied_public_calls_require_current_evidence_and_the_exact_slot() {
    let f = refusal_fixture();
    for (source, clause) in [
        (
            OCCUPIED.replace("if key.slot != keep.slot { return None; }", ""),
            "#[assert(!added)]",
        ),
        (
            OCCUPIED.replace("if key.slot != keep.slot", "if key.slot == keep.slot"),
            "#[assert(!added)]",
        ),
        (
            OCCUPIED.replace(
                "let added =",
                "let q = p; (*q).sparse.data[keep.slot] = 4; let added =",
            ),
            "#[assert(!added)]",
        ),
        (
            OCCUPIED.replace(
                "let added =",
                "let q = p; (*q).entities.data[watch] = key; let added =",
            ),
            "entities.data[watch] == keep",
        ),
        (
            OCCUPIED_GENERIC.replace("data[keep.slot] == watch]", "data[keep.slot] >= watch]"),
            "ens: [result == false,",
        ),
    ] {
        f.write("main.hue", &source);
        rejected_observation(&f, clause);
    }
    f.write(
        "main.hue",
        &OCCUPIED.replace("key.slot >= (*p).sparse.len", "key.slot <= (*p).sparse.len"),
    );
    let bad = f.verify(STRICT);
    assert_eq!(bad["status"], "REJECTED");
    assert!(bad["diagnostics"].as_array().unwrap().iter().any(|d| {
        d["code"] == "HUE-M009"
            && d["location"]["source_line"]
                .as_str()
                .is_some_and(|line| line.contains("ens: [result == false,"))
    }));
    equivalent(&bad, &f.verify(STRICT_CLEAN));
}

const STALE: &str = include_str!("fixtures/std_stress_sparse_stale.hue");

#[test]
fn stale_public_call_requires_the_original_generation_on_every_path() {
    let f = refusal_fixture();
    f.write("main.hue", STALE);
    let ops = include_str!("../examples/sparse_store/ops.hue");
    let good = sparse_mutations::lookup_generation(ops, "key.generation");
    let fixed = sparse_mutations::lookup_generation(ops, "10");
    assert_eq!(good.len(), fixed.len());
    f.write("ops.hue", &good);
    let cold = f.verify(STRICT);
    assert_eq!(cold["status"], "VERIFIED", "{}", cold["diagnostics"]);
    let warm = f.verify(STRICT);
    equivalent(&warm, &cold);
    assert_eq!(
        cache_decision(&warm, "pkg::main::observe"),
        "persistent_hit"
    );
    let before = removal_effects(&warm);
    assert!(before["required_match"].is_object());
    f.write("ops.hue", &fixed);
    let bad = rejected_observation(&f, "removed == None");
    assert_eq!(verification_status(&bad, KEY_REMOVE), "VERIFIED");
    let after = removal_effects(&bad);
    for field in ["writes", "only_on_some", "indexed", "forwarded"] {
        assert_eq!(before[field], after[field], "{field}");
    }
    assert!(after.get("required_match").is_none());
    f.write("ops.hue", &good);
    equivalent(&f.verify(STRICT), &cold);
    for op in ["==", "!="] {
        let branch = good.replace(
            "let candidate = Key { slot: key.slot, generation: key.generation };",
            &format!("let mut candidate = key; if key.generation {op} 9 {{ candidate = Key {{ slot: key.slot, generation: 10 }}; }};"));
        assert_ne!(branch, good);
        f.write("ops.hue", &branch);
        let bad = rejected_observation(&f, "removed == None");
        assert_eq!(verification_status(&bad, KEY_REMOVE), "VERIFIED");
        assert!(removal_effects(&bad).get("required_match").is_none());
    }
}

#[test]
fn stale_public_call_requires_live_coordinates_and_a_real_mismatch() {
    let f = refusal_fixture();
    f.write("main.hue", STALE);
    let good = f.verify(STRICT);
    assert_eq!(good["status"], "VERIFIED", "{}", good["diagnostics"]);
    equivalent(&good, &f.verify(STRICT_CLEAN));
    let same = STALE.replace(
        "if key.generation == keep.generation",
        "if key.generation != keep.generation",
    );
    let write =
        |stmt: &str| STALE.replace("let removed =", &format!("let q = p; {stmt} let removed ="));
    for (changed, assertion) in [
        (same.clone(), "removed == None"),
        (
            same.replace("removed == None", "removed != None"),
            "removed != None",
        ),
        (
            STALE.replace("if key.slot != keep.slot", "if key.slot == keep.slot"),
            "removed == None",
        ),
        (
            STALE.replace("if key.generation == keep.generation { return None; }", ""),
            "removed == None",
        ),
        (write("(*q).entities.data[watch] = key;"), "removed == None"),
        (write("(*q).sparse.data[keep.slot] = 0;"), "removed == None"),
    ] {
        assert_ne!(changed, STALE);
        f.write("main.hue", &changed);
        rejected_observation(&f, assertion);
    }
    for (from, to) in [
        ("key.slot >= (*p).sparse.len", "key.slot <= (*p).sparse.len"),
        (
            "data[key.slot] >= (*p).entities.len",
            "data[key.slot] <= (*p).entities.len",
        ),
    ] {
        let changed = STALE.replace(from, to);
        assert_ne!(changed, STALE);
        f.write("main.hue", &changed);
        let bad = f.verify(STRICT);
        assert_eq!(bad["status"], "REJECTED");
        assert!(bad["diagnostics"].as_array().unwrap().iter().any(|d| {
            d["code"] == "HUE-M009"
                && d["location"]["source_line"]
                    .as_str()
                    .is_some_and(|line| line.contains("ens: [result == None]"))
        }));
        equivalent(&bad, &f.verify(STRICT_CLEAN));
    }
}

#[test]
fn stale_public_call_preserves_generic_occupant_without_branching() {
    let f = refusal_fixture();
    let source = include_str!("fixtures/sparse_stale_generic.hue");
    f.write("main.hue", source);
    let good = f.verify(STRICT);
    assert_eq!(good["status"], "VERIFIED", "{}", good["diagnostics"]);
    equivalent(&good, &f.verify(STRICT_CLEAN));
    assert_eq!(
        cache_decision(&f.verify(STRICT), "pkg::main::observe"),
        "persistent_hit"
    );
    for (from, to) in [
        (
            "generation != key.generation",
            "generation == key.generation",
        ),
        ("data[key.slot] == watch", "data[key.slot] <= watch"),
    ] {
        let changed = source.replace(from, to);
        assert_ne!(changed, source);
        f.write("main.hue", &changed);
        rejected_observation(&f, "ens: [result == None,");
    }
}

#[test]
fn moving_tail_requires_each_forwarded_guarantee_even_with_unchanged_writes() {
    let f = refusal_fixture();
    f.write("main.hue", MOVING);
    let ops = include_str!("../examples/sparse_store/ops.hue").replace("\r\n", "\n");
    for (clause, assertion) in [
        (
            "index >= (*self).entities.len ||\n                  (*self).sparse.data[old((*self).entities.data[(*self).entities.len - 1].slot)] == index",
            "sparse.data[keep.slot] == victim",
        ),
        (
            "index >= (*self).entities.len ||\n                  CopiedFrom((*self).entities.data[index], old((*self).entities.data[(*self).entities.len - 1]))",
            "entities.data[victim] == keep",
        ),
        (
            "index >= (*self).components.len ||\n                  CopiedFrom((*self).components.data[index], old((*self).components.data[(*self).components.len - 1]))",
            "components.data[victim] == previous",
        ),
    ] {
        f.write("ops.hue", &ops);
        let cold = f.verify(STRICT);
        assert_eq!(cold["status"], "VERIFIED", "{}", cold["diagnostics"]);
        let warm = f.verify(STRICT);
        equivalent(&warm, &cold);
        assert_eq!(warm["audit"], cold["audit"]);
        for name in [KEY_REMOVE, "pkg::main::observe"] {
            assert_eq!(cache_decision(&warm, name), "persistent_hit");
        }
        let changed = ops.replace(clause, &format!("{:width$}", "true", width = clause.len()));
        assert_ne!(changed, ops);
        f.write("ops.hue", &changed);
        let bad = rejected_observation(&f, assertion);
        assert_eq!(verification_status(&bad, KEY_REMOVE), "VERIFIED");
        let (before, after) = (removal_effects(&warm), removal_effects(&bad));
        for field in ["only_on_some", "indexed", "writes"] {
            assert_eq!(before[field], after[field]);
        }
        assert_eq!(before["forwarded"].as_array().unwrap().len(), 3);
        assert_eq!(after["forwarded"].as_array().unwrap().len(), 2);
    }
}

#[test]
fn moving_tail_copy_must_hold_on_every_delegated_path() {
    let f = refusal_fixture();
    f.write("main.hue", MOVING);
    let ops = include_str!("../examples/sparse_store/ops.hue").replace("\r\n", "\n");
    let (methods, _) = ops.rsplit_once('}').unwrap();
    let helper = methods[methods.find("    pub fn remove_at(").unwrap()..]
        .replace("pub fn remove_at(", "pub fn other_at(");
    let weaker = helper.replace(
        sparse_mutations::COMPONENT_COPY,
        &format!(
            "{:width$}",
            "true",
            width = sparse_mutations::COMPONENT_COPY.len()
        ),
    );
    assert_ne!(helper, weaker);
    for (yes, no) in [("remove_at", "other_at"), ("other_at", "remove_at")] {
        let branch = methods.replace("        self.remove_at(index)",
            &format!("        ; if key.generation == 9 {{ return self.{yes}(index); }}\n        self.{no}(index)"));
        f.write("ops.hue", &format!("{branch}{helper}}}"));
        let good = f.verify(STRICT);
        assert_eq!(good["status"], "VERIFIED", "{}", good["diagnostics"]);
        assert_eq!(
            cache_decision(&f.verify(STRICT), "pkg::main::observe"),
            "persistent_hit"
        );
        f.write("ops.hue", &format!("{branch}{weaker}}}"));
        let bad = rejected_observation(&f, "components.data[victim] == previous");
        assert_eq!(verification_status(&bad, KEY_REMOVE), "VERIFIED");
        assert_eq!(
            removal_effects(&bad)["forwarded"].as_array().unwrap().len(),
            2
        );
    }
    f.write("ops.hue", &sparse_mutations::wrong_tail_component(&ops));
    let bad = rejected_observation(&f, "components.data[victim] == previous");
    assert_eq!(verification_status(&bad, KEY_REMOVE), "VERIFIED");
}

#[test]
fn moving_tail_requires_live_destination_matching_outcome_and_current_samples() {
    let f = refusal_fixture();
    f.write("main.hue", MOVING);
    assert_eq!(f.verify(STRICT)["status"], "VERIFIED");
    let before = |stmt: &str| MOVING.replace("let outcome", &format!("{stmt} let outcome"));
    let inverse = "sparse.data[keep.slot] == victim";
    for (s,assertion) in [
        (before("#[assert((*p).sparse.data[keep.slot] == victim)];"),inverse),
        (MOVING.replace("if outcome == None { return None; }","if outcome == None { #[assert((*p).sparse.data[keep.slot] == victim)]; return None; }"),inverse),
        (MOVING.replace("if watch != last { return None; }",""),inverse),
        (MOVING.replace("if victim >= last { return None; }","").replace("#[assert(victim < (*p).entities.len)];",""),inverse),
        (before("(*p).sparse.data[keep.slot] = 4;"),inverse),
        (before("let q = p; if victim < (*q).components.len { (*q).components.data[victim] = 77; }"),"components.data[victim] == previous"),
        (before("let again = p.remove(key);"),"entities.len == last"),
    ] {
        assert_ne!(s,MOVING);
        f.write("main.hue",&s);
        rejected_observation(&f,assertion);
    }
}

#[test]
fn moving_tail_success_without_a_write_cannot_inherit_another_paths_copies() {
    let f = refusal_fixture();
    let ops = include_str!("../examples/sparse_store/ops.hue").replace("\r\n", "\n");
    let (head, method) = ops.split_once("pub fn remove(").unwrap();
    let (contract, body) = method.split_once("        let row = lookup(").unwrap();
    // Allow unchanged lengths on success and add an early Some. The
    // refusal write guarantee is still true but its converse is false.
    let (contract, _) = contract
        .split_once(",\n              result == None ||")
        .unwrap();
    let body=body.replace("self.remove_at(index)", "; if key.generation == 9 { return (*self).components.data[index]; }\n        self.remove_at(index)");
    f.write(
        "ops.hue",
        &format!("{head}pub fn remove({contract}]\n    {{\n        let row = lookup({body}"),
    );
    f.write(
        "main.hue",
        &MOVING.replace(
            "#[assert((*p).entities.len == last)];",
            "if victim >= (*p).entities.len { return None; }",
        ),
    );
    let bad = rejected_observation(&f, "sparse.data[keep.slot] == victim");
    assert_eq!(verification_status(&bad, KEY_REMOVE), "VERIFIED");
    let effects = removal_effects(&bad);
    assert_eq!(effects["only_on_some"], true);
    assert!(effects.get("forwarded").is_none());
    assert!(effects.get("required_match").is_none());
}

#[test]
fn unrelated_live_key_survives_any_distinct_public_remove_request() {
    let f = refusal_fixture();
    let source = include_str!("fixtures/sparse_unrelated_generic.hue");
    f.write("main.hue", source);
    let cold = f.verify(STRICT);
    assert_eq!(cold["status"], "VERIFIED", "{}", cold["diagnostics"]);
    equivalent(&cold, &f.verify(STRICT_CLEAN));
    assert_eq!(
        cache_decision(&f.verify(STRICT), "pkg::main::observe"),
        "persistent_hit"
    );
    for (from, to, assertion) in [
        (
            "entities.data[(*p).sparse.data[keep.slot]] == keep",
            "entities.data[(*p).sparse.data[keep.slot]] == key",
            "entities.data[(*p).sparse.data[keep.slot]] == key",
        ),
        (
            "(*p).sparse.data[keep.slot] == watch]",
            "(*p).sparse.data[keep.slot] <= watch]",
            "sparse.data[keep.slot] == watch",
        ),
        (
            "keep.generation != key.generation",
            "keep.generation == key.generation",
            "refused == None",
        ),
        ("victim == watch", "victim != watch", "refused == None"),
        (
            "watch == old((*p).entities.len) - 1 ||",
            "",
            "sparse.data[keep.slot] == watch",
        ),
        (
            "old((*p).components.data[watch])",
            "old((*p).components.data[0])",
            "CopiedFrom((*p).components.data[",
        ),
    ] {
        let changed = source.replace(from, to);
        assert_ne!(changed, source);
        f.write("main.hue", &changed);
        rejected_observation(&f, assertion);
    }

    // A moved tail's entry row is outside the new live prefix. The exit
    // inverse is essential even when comparing against the correct old value.
    let stale = source.replace(
        "components.data[(*p).sparse.data[keep.slot]]",
        "components.data[watch]",
    );
    assert_ne!(stale, source);
    f.write("main.hue", &stale);
    let bad = f.verify(STRICT);
    assert_eq!(bad["status"], "REJECTED");
    assert_ne!(cache_decision(&bad, "pkg::main::observe"), "persistent_hit");
    assert!(
        bad["diagnostics"].as_array().unwrap().iter().any(|d| {
            d["code"] == "HUE-M002"
                && d["location"]["source_line"]
                    .as_str()
                    .is_some_and(|line| line.contains("CopiedFrom((*p).components.data[watch]"))
        }),
        "{}",
        bad["diagnostics"]
    );
    equivalent(&bad, &f.verify(STRICT_CLEAN));
    f.write("main.hue", source);
    equivalent(&cold, &f.verify(STRICT));
}

#[test]
fn moving_tail_and_stationary_keys_share_one_generic_public_call() {
    let f = refusal_fixture();
    let source = include_str!("fixtures/sparse_survivor_generic.hue");
    f.write("main.hue", source);
    let cold = f.verify(STRICT);
    assert_eq!(cold["status"], "VERIFIED", "{}", cold["diagnostics"]);
    equivalent(&cold, &f.verify(STRICT_CLEAN));
    assert_eq!(
        cache_decision(&f.verify(STRICT), "pkg::main::observe"),
        "persistent_hit"
    );
    for (from, to, assertion) in [
        (
            "result == None || watch < old((*p).entities.len) - 1 ||",
            "result == None ||",
            "sparse.data[keep.slot] == victim",
        ),
        (
            "watch == old((*p).entities.len) - 1 ||",
            "",
            "sparse.data[keep.slot] == watch",
        ),
        (
            "old((*p).components.data[watch])",
            "old((*p).components.data[victim])",
            "CopiedFrom((*p).components.data[",
        ),
        (", victim != watch]", "]", "victim < watch"),
    ] {
        let changed = source.replace(from, to);
        assert_ne!(changed, source);
        f.write("main.hue", &changed);
        rejected_observation(&f, assertion);
    }
}

#[test]
fn moving_tail_generic_caller_proves_entry_origin_at_repaired_inverse() {
    let f = refusal_fixture();
    let source = include_str!("fixtures/sparse_moving_generic.hue").replace("\r\n", "\n");
    f.write("main.hue", &source);
    let cold = f.verify(STRICT);
    assert_eq!(cold["status"], "VERIFIED", "{}", cold["diagnostics"]);
    equivalent(&cold, &f.verify(STRICT_CLEAN));
    assert_eq!(
        cache_decision(&f.verify(STRICT), "pkg::main::observe"),
        "persistent_hit"
    );
    for changed in [
        source
            .replace(
                "victim < watch]",
                "victim < watch, victim < (*p).components.len]",
            )
            .replace(
                "old((*p).components.data[watch])",
                "old((*p).components.data[victim])",
            ),
        source.replace(
            "    removed\n}",
            "    (*p).components.data[victim] = removed.inner();\n    removed\n}",
        ),
    ] {
        assert_ne!(changed, source);
        f.write("main.hue", &changed);
        rejected_observation(&f, "CopiedFrom((*p).components.data[");
    }
}

const STATIONARY: &str = include_str!("fixtures/std_stress_sparse_stationary.hue");

#[test]
fn stationary_key_needs_every_delegated_write_limit_and_the_inverse_guard() {
    const REMOVE: &str = "pkg::ops::impl(pkg::model::Store<T>)::remove";
    let f = refusal_fixture();
    f.write("main.hue", STATIONARY);
    let ops = include_str!("../examples/sparse_store/ops.hue").replace("\r\n", "\n");
    // Keep the caller, public signature and wide field effects unchanged.
    // The helper still verifies after weakening any one of its limits.
    for (from, to) in [
        (
            "if (*self).sparse.data[moved.slot] != last { return None; }",
            "if moved.slot == key.slot { return None; }",
        ),
        ("WritesOnly((*self).entities.data, index),", ""),
        ("WritesOnly((*self).components.data, index),", ""),
        (
            "WritesOnly((*self).sparse.data, old((*self).entities.data[index].slot),\n                         old((*self).entities.data[(*self).entities.len - 1].slot)),",
            "",
        ),
        (
            "self.remove_at(index)",
            "; (*self).components.data[0] = (*self).components.data[index]; self.remove_at(index)",
        ),
    ] {
        f.write("ops.hue", &ops);
        let good = f.verify(STRICT);
        assert_eq!(good["status"], "VERIFIED", "{}", good["diagnostics"]);
        let warm = f.verify(STRICT);
        equivalent(&warm, &good);
        assert_eq!(
            cache_decision(&warm, "pkg::main::observe"),
            "persistent_hit"
        );
        assert_eq!(cache_decision(&warm, REMOVE), "persistent_hit");
        let changed = ops.replace(from, &format!("{to:width$}", width = from.len()));
        assert_ne!(changed, ops);
        f.write("ops.hue", &changed);
        let bad = rejected_observation(&f, "sparse.data[keep.slot] == watch");
        assert_eq!(verification_status(&bad, REMOVE), "VERIFIED", "{from}");
        let footprint = |r: &Value| {
            r["verification"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["function"] == REMOVE)
                .unwrap()["write_footprint"]
                .clone()
        };
        assert_eq!(footprint(&bad)["writes"], footprint(&good)["writes"]);
        assert_eq!(footprint(&bad)["only_on_some"], true);
        assert!(
            footprint(&good)["indexed"]
                .as_array()
                .is_some_and(|w| !w.is_empty())
        );
        assert!(footprint(&bad).get("indexed").is_none());
    }
}

#[test]
fn stationary_key_preserves_a_generic_copy_without_comparing_payloads() {
    let f = refusal_fixture();
    let source = include_str!("fixtures/sparse_stationary_generic.hue");
    f.write("main.hue", source);
    let cold = f.verify(STRICT);
    assert_eq!(cold["status"], "VERIFIED", "{}", cold["diagnostics"]);
    assert_eq!(
        cache_decision(&f.verify(STRICT), "pkg::main::observe"),
        "persistent_hit"
    );
    equivalent(&cold, &f.verify(STRICT_CLEAN));
    for changed in [
        source.replace(
            "old((*p).components.data[watch])",
            "old((*p).components.data[(*p).components.len - 1])",
        ),
        source.replace(
            "    removed",
            "    (*p).components.data[watch] = removed.inner();\n    removed",
        ),
    ] {
        assert_ne!(changed, source);
        f.write("main.hue", &changed);
        rejected_observation(&f, "CopiedFrom((*p).components.data[watch]");
    }
}

#[test]
fn stationary_key_cannot_use_a_post_removal_index_as_an_entry_coordinate() {
    let f = refusal_fixture();
    // Isolate the component assertion. The second call overwrites the
    // new last component, which can be the observer's original row.
    let source = STATIONARY
        .replace("#[assert((*p).sparse.data[keep.slot] == watch)];", "")
        .replace("#[assert((*p).entities.data[watch] == keep)];", "");
    f.write("main.hue", &source);
    let ops = include_str!("../examples/sparse_store/ops.hue").to_owned()
        + r#"
fn overwrite<T: Copy>(data: &mut [T], index: usize, value: T)
    req: [index < data.len()]
    ens: [WritesOnly(data, index)]
{
    data[index] = value;
}
"#;
    f.write("ops.hue", &ops);
    assert_eq!(f.verify(STRICT)["status"], "VERIFIED");
    assert_eq!(
        cache_decision(&f.verify(STRICT), "pkg::main::observe"),
        "persistent_hit"
    );
    let changed = ops.replace(
        "self.remove_at(index)",
        r#"let taken = self.remove_at(index);
        if (*self).components.len > 0 {
            let tail = (*self).components.len - 1;
            overwrite((*self).components.data[0..(*self).components.len], tail, taken);
        };
        taken"#,
    );
    f.write("ops.hue", &changed);
    let bad = rejected_observation(&f, "components.data[watch] == previous");
    assert_eq!(
        verification_status(&bad, "pkg::ops::impl(pkg::model::Store<T>)::remove"),
        "VERIFIED"
    );
}

#[test]
fn stationary_key_requires_separation_and_current_observations() {
    let f = refusal_fixture();
    f.write("main.hue", STATIONARY);
    let cold = f.verify(STRICT);
    assert_eq!(cold["status"], "VERIFIED", "{}", cold["diagnostics"]);
    equivalent(&cold, &f.verify(STRICT_CLEAN));
    let before = |stmt: &str| STATIONARY.replace("let removed =", &format!("{stmt} let removed ="));
    for (source, assertion) in [
        (
            STATIONARY.replace("if watch >= last { return None; };", ""),
            "watch < (*p).entities.len",
        ),
        (
            STATIONARY.replace("if keep.slot == key.slot { return None; }", ""),
            "sparse.data[keep.slot] == watch",
        ),
        (
            before("(*p).sparse.data[keep.slot] = 4;"),
            "sparse.data[keep.slot] == watch",
        ),
        (
            before("let q = p; (*q).components.data[watch] = 77;"),
            "components.data[watch] == previous",
        ),
        (
            before("(*p).entities.data[watch] = key;"),
            "entities.data[watch] == keep",
        ),
    ] {
        assert_ne!(source, STATIONARY);
        f.write("main.hue", &source);
        rejected_observation(&f, assertion);
    }
}

#[test]
fn removing_a_dynamic_write_limit_or_repair_invalidates_the_warm_observer() {
    let fixture = Fixture::new();
    fixture.write(
        "main.hue",
        include_str!("fixtures/std_stress_sparse_survival.hue"),
    );
    fixture.write(
        "model.hue",
        include_str!("../examples/sparse_store/model.hue"),
    );
    let ops = include_str!("../examples/sparse_store/ops.hue").replace("\r\n", "\n");
    for clause in [
        "WritesOnly((*self).entities.data, index),",
        "WritesOnly((*self).components.data, index),",
        "WritesOnly((*self).sparse.data, old((*self).entities.data[index].slot),\n                         old((*self).entities.data[(*self).entities.len - 1].slot)),",
        "(*self).sparse.data[old((*self).entities.data[index].slot)] == 4,",
        "index >= (*self).entities.len ||\n                  (*self).sparse.data[old((*self).entities.data[(*self).entities.len - 1].slot)] == index,",
    ] {
        fixture.write("ops.hue", &ops);
        let good = fixture.verify(&[]);
        assert_eq!(good["status"], "VERIFIED", "{}", good["diagnostics"]);
        assert_eq!(
            cache_decision(&fixture.verify(&[]), "pkg::main::preserve"),
            "persistent_hit"
        );
        let changed = ops.replace(clause, "");
        assert_ne!(changed, ops);
        fixture.write("ops.hue", &changed);
        let rejected = fixture.verify(&[]);
        assert_ne!(
            cache_decision(&rejected, "pkg::main::preserve"),
            "persistent_hit"
        );
        assert_eq!(rejected["status"], "REJECTED", "{clause}");
        assert!(
            rejected["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "HUE-M009"
                    && d["location"]["source_line"]
                        .as_str()
                        .is_some_and(|line| line.contains("#[assert("))),
            "{clause}: {}",
            rejected["diagnostics"]
        );
        equivalent(&rejected, &fixture.verify(&["--clean"]));
    }
}

const NESTED_CALLER: &str = r#"use model::Pair;
fn main() -> i32 {
    let mut pair: Pair<i32>;
    pair.left.len = 0;
    pair.right.len = 0;

    pair.left.data[pair.left.len] = 11;
    pair.left.len += 1;
    pair.right.data[pair.right.len] = 101;
    pair.right.len += 1;

    #[assert(pair.left.len == pair.right.len)];
    0
}
"#;
#[test]
fn nested_child_and_outer_invariant_edits_invalidate_callers() {
    let model = NESTED_MODEL;
    let caller = NESTED_CALLER;
    let fixture = Fixture::new();
    fixture.write("main.hue", caller);

    for (label, changed) in [
        (
            "child invariant",
            model.replace(
                "#[invariant(Initialized(data, len))]",
                "#[invariant(Initialized(data, len))]\n#[invariant(len <= 4)]",
            ),
        ),
        (
            "outer invariant",
            model.replace(
                "#[invariant(left.len == right.len)]",
                "#[invariant(left.len <= right.len)]",
            ),
        ),
    ] {
        fixture.write("model.hue", model);
        let cold = fixture.verify(&[]);
        assert_eq!(cold["status"], "VERIFIED", "{label} baseline: {cold:#}");
        let warm = fixture.verify(&[]);
        assert_eq!(
            warm["status"], "VERIFIED",
            "{label} warm baseline: {warm:#}"
        );
        assert_eq!(
            cache_decision(&warm, "pkg::main::main"),
            "persistent_hit",
            "{label} baseline did not persist: {warm:#}"
        );

        fixture.write("model.hue", &changed);
        let changed_result = fixture.verify(&[]);
        assert_eq!(
            changed_result["status"], "VERIFIED",
            "{label} edit should remain valid: {changed_result:#}"
        );
        assert_ne!(
            cache_decision(&changed_result, "pkg::main::main"),
            "persistent_hit",
            "{label} edit replayed the old caller proof: {changed_result:#}"
        );
        equivalent(&changed_result, &fixture.verify(&["--clean"]));
    }
}

#[test]
fn changing_nested_invariants_or_hiding_unwritten_storage_invalidates_a_warm_construction() {
    let fixture = Fixture::new();
    fixture.write("main.hue", NESTED_CALLER);
    for (from, to, code) in [
        ("pkg data:", "data:", "HUE-T016"),
        ("pkg len:", "len:", "HUE-T016"),
        ("pkg left:", "left:", "HUE-T016"),
        ("left.len == right.len", "left.len < right.len", "HUE-M024"),
        (
            "pub struct Column",
            "#[invariant(len <= 0)]\npub struct Column",
            "HUE-M024",
        ),
    ] {
        fixture.write("model.hue", NESTED_MODEL);
        assert_eq!(fixture.verify(&[])["status"], "VERIFIED");
        let warm = fixture.verify(&[]);
        assert_eq!(cache_decision(&warm, "pkg::main::main"), "persistent_hit");
        let changed = NESTED_MODEL.replace(from, to);
        assert_ne!(changed, NESTED_MODEL);
        fixture.write("model.hue", &changed);
        let rejected = fixture.verify(&[]);
        assert_eq!(rejected["status"], "REJECTED", "{to}: {rejected:#}");
        assert!(
            rejected["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|diagnostic| diagnostic["code"] == code),
            "{to}: {rejected:#}"
        );
        equivalent(&rejected, &fixture.verify(&["--clean"]));
    }
}

#[test]
fn replay_requires_current_entry_success_and_refusal_guarantees() {
    let f = Fixture::new();
    let source = include_str!("fixtures/sparse_replay.hue").replace(
        "use std::collections::sparse::advance_generation;",
        "use model::advance_generation;",
    );
    f.write("main.hue", &source);
    let std = include_str!("../std/src/collections/sparse.hue").replace("\r\n", "\n");
    let start = std.find("pub fn advance_generation(").unwrap();
    let body = &std[start..];
    let helper = &body[..body.find("\n}").unwrap() + 2];
    for (clause, assertion) in [
        (
            "result == None || old(generations[slot]) == expected,",
            "replay == None",
        ),
        (
            "result == None || generations[slot] == result.inner(),",
            "g[i] == fresh",
        ),
        (
            "result != None || generations[slot] == old(generations[slot]),",
            "g[i] == fresh",
        ),
    ] {
        f.write("model.hue", helper);
        let good = f.verify(STRICT);
        assert_eq!(good["status"], "VERIFIED", "{}", good["diagnostics"]);
        equivalent(&good, &f.verify(STRICT_CLEAN));
        assert_eq!(
            cache_decision(&f.verify(STRICT), "pkg::main::observe"),
            "persistent_hit"
        );
        assert!(helper.contains(clause));
        f.write("model.hue", &helper.replace(clause, ""));
        rejected_observation(&f, assertion);
    }
}

#[test]
fn sparse_issuance_checks_history_and_retirement_after_warm_edits() {
    let f = refusal_fixture();
    let issuance = include_str!("../examples/sparse_store/issue.hue");
    let ops = include_str!("../examples/sparse_store/ops.hue");
    f.write(
        "main.hue",
        include_str!("fixtures/std_stress_sparse_issue.hue"),
    );
    for (file, original, from, to, code) in [
        (
            "ops.hue",
            ops,
            "if generation < (*self).generations.data[key.slot] { return false; }",
            "",
            "HUE-M009",
        ),
        (
            "ops.hue",
            ops,
            "data[key.slot] = generation + 1;",
            "data[key.slot] = generation;",
            "HUE-M009",
        ),
        (
            "ops.hue",
            ops,
            "data[key.slot] = generation + 1;",
            "data[0] = generation + 1;",
            "HUE-M009",
        ),
        (
            "issue.hue",
            issuance,
            "if next > 4294967295 { return None; }",
            "",
            "HUE-M007",
        ),
        (
            "issue.hue",
            issuance,
            "generation: u32(next)",
            "generation: 0",
            "HUE-M009",
        ),
    ] {
        f.write("ops.hue", ops);
        f.write("issue.hue", issuance);
        let valid = f.verify(STRICT);
        assert_eq!(valid["status"], "VERIFIED", "{}", valid["diagnostics"]);
        let warm = f.verify(STRICT);
        equivalent(&valid, &warm);
        assert_eq!(cache_decision(&warm, "pkg::main::trial"), "persistent_hit");
        assert!(original.contains(from));
        f.write(file, &original.replace(from, to));
        let bad = f.verify(STRICT);
        assert_eq!(bad["status"], "REJECTED", "{from}");
        assert!(
            bad["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == code),
            "{from}: {}",
            bad["diagnostics"]
        );
        equivalent(&bad, &f.verify(STRICT_CLEAN));
    }
}

#[test]
fn sparse_history_survives_removal_and_other_slot_insertion() {
    let f = refusal_fixture();
    let source = include_str!("fixtures/sparse_history.hue");
    let ops = include_str!("../examples/sparse_store/ops.hue");
    let clear = "(*self).sparse.data[removed_key.slot] = 4;";
    let rollback = ops.replace(
        clear,
        &format!("{clear}\n        (*self).generations.data[removed_key.slot] = 0;"),
    );
    assert_ne!(rollback, ops);
    for (caller, implementation, affected) in [
        (
            source.replace(", saved != key.slot", ""),
            ops,
            "pkg::main::insert",
        ),
        (source.to_owned(), rollback.as_str(), "pkg::main::remove"),
    ] {
        f.write("main.hue", source);
        f.write("ops.hue", ops);
        let good = f.verify(STRICT);
        assert_eq!(good["status"], "VERIFIED", "{}", good["diagnostics"]);
        let warm = f.verify(STRICT);
        equivalent(&good, &warm);
        assert_eq!(cache_decision(&warm, affected), "persistent_hit");
        f.write("main.hue", &caller);
        f.write("ops.hue", implementation);
        let bad = f.verify(STRICT);
        equivalent(&bad, &f.verify(STRICT_CLEAN));
        assert_eq!(bad["status"], "REJECTED");
        assert_ne!(cache_decision(&bad, affected), "persistent_hit");
        assert!(bad["diagnostics"].as_array().unwrap().iter().any(|d| {
            d["code"] == "HUE-M009"
                && d["location"]["source_line"]
                    .as_str()
                    .is_some_and(|line| line.contains("CopiedFrom((*p).generations.data[saved]"))
        }));
    }
}
