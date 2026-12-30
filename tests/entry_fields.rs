//! Entry fields must name an original, live row and its exact backing.
use hue::{Check, Session, Settings, native};
use std::path::Path;

// Same field types and deliberately different values catch swapped projections.
const KEY: &str = "struct Key { generation: usize, slot: usize }";

#[test]
fn an_unrelated_live_row_keeps_its_key_value_and_inverse_entry_across_removal() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/sparse_store/main.hue");
    let check = |source: String| {
        Session::one_shot().check_edited_entry(
            &path,
            Settings::default(),
            &Default::default(),
            source,
        )
    };
    let source = include_str!("fixtures/std_stress_sparse_survival.hue");
    let ok = check(source.to_owned());
    assert!(ok.diagnostics.is_empty(), "{:#?}", ok.diagnostics);
    assert!(ok.summaries.iter().all(|s| s.independently_verified()));
    for (from, to, failure) in [
        (
            "if row == index { return false; }",
            "",
            "entities.data[row] == keep",
        ),
        (
            "if keep.slot == victim.slot { return false; }",
            "",
            "data[keep.slot] == row",
        ),
        (
            "if keep.slot == moved.slot { return false; }",
            "",
            "data[keep.slot] == row",
        ),
        ("if row >= last", "if row > last", "row < (*p).entities.len"),
        (
            "moved.slot] == index",
            "moved.slot] == last",
            "moved.slot] == last",
        ),
        ("== previous", "== picked", "data[row] == picked"),
        ("== tail", "== picked", "data[index] == picked"),
        ("== 4];", "== 3];", "victim.slot] == 3"),
        (
            "#[assert(removed == picked)];",
            "#[assert((*p).sparse.data[moved.slot] == index)];",
            "moved.slot] == index",
        ),
    ] {
        let changed = source.replace(from, to);
        assert_ne!(changed, source);
        let bad = check(changed.clone());
        assert!(
            bad.diagnostics.iter().any(|d| d.code == "HUE-M009"
                && d.span.file == 0
                && changed[d.span.start..d.span.end].contains(failure)),
            "{from}: {:#?}",
            bad.diagnostics
        );
        assert!(native::emit(&bad).is_err());
    }
}

const REPLACE: &str = r#"
fn replace(rows: &mut [Key], i: usize, next: Key) -> usize
    req: [i < rows.len()]
    ens: [CopiedFrom(result, old(rows[i].slot))]
{
    let previous = rows[i];
    rows[i] = next;
    previous.slot
}
"#;

const TABLE: &str = r#"
#[invariant(Initialized(data, len))]
struct Column<T> { len: usize, data: [T; 4] }
struct Table { entities: Column<Key>, other: Column<Key>, sparse: Column<usize> }
"#;

const CLEAR: &str = r#"
fn clear(p: &mut Table, index: usize, next: Key, split: bool)
    req: [index < (*p).entities.len, (*p).entities.data[index].slot < (*p).sparse.len,
          next.slot < (*p).sparse.len]
    ens: [WritesOnly((*p).sparse.data, old((*p).entities.data[index].slot))]
{
    let saved = (*p).entities.data[index].slot;
    (*p).entities.data[index] = next;
    if split { let scratch = 1; };
    (*p).sparse.data[saved] = 4;
}
"#;

fn check(source: &str) -> Check {
    Session::one_shot().check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/inline_buffer/main.hue"),
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

fn accept(source: &str) -> Check {
    let c = check(source);
    assert!(c.diagnostics.is_empty(), "{source}\n{:#?}", c.diagnostics);
    assert!(c.summaries.iter().all(|s| s.independently_verified()));
    c
}

fn reject(source: &str, code: &str, required: &str) {
    let c = check(source);
    assert!(
        c.diagnostics.iter().any(|d| d.code == code
            && (required.is_empty() || d.required.iter().any(|s| s.contains(required)))
            && (!required.starts_with("WritesOnly") || !d.related.is_empty())),
        "{source}\nexpected {code} {required}\n{:#?}",
        c.diagnostics
    );
    assert!(native::emit(&c).is_err());
}

#[test]
fn a_postcondition_result_is_never_the_last_input_to_the_call() {
    let src = format!(
        r#"{KEY}{TABLE}
        fn set(p: &mut Table, i: usize, other: usize) -> usize
            req: [i < (*p).entities.len, (*p).entities.data[i].slot < (*p).sparse.len]
            ens: [WritesOnly((*p).sparse.data, old((*p).entities.data[i].slot)),
                  (*p).sparse.data[old((*p).entities.data[i].slot)] == 4]
        {{
            let slot = (*p).entities.data[i].slot;
            (*p).sparse.data[slot] = 4;
            4
        }}
        fn observe(p: &mut Table, i: usize, other: usize)
            req: [i < (*p).entities.len, (*p).entities.data[i].slot < (*p).sparse.len]
        {{
            let slot = (*p).entities.data[i].slot;
            let ret = set(p, i, other);
            #[assert((*p).sparse.data[slot] == 4)];
        }}"#
    );
    accept(&src);
    let result = src.replace("slot)] == 4", "slot)] == result");
    accept(&result.replace("#[assert((*p).sparse.data[slot] == 4)];", ""));
    reject(
        &result.replace("slot] == 4", "slot] == other"),
        "HUE-M009",
        "",
    );
}

#[test]
fn generic_return_and_interval_arguments_keep_their_write_limits() {
    let src = r#"
    fn edit<T:Copy>(items:&mut [T],i:usize,v:T)->T
    req:[i<items.len()] ens:[WritesOnly(items,i)]
    {let prior=items[i]; items[i]=v; prior}
    fn forward<T:Copy>(items:&mut [T],i:usize,v:T)->T
    req:[i<items.len()] ens:[WritesOnly(items,i)] {edit(items,i,v)}
    fn trial(n:usize) {
        let mut rows=[1,2,3,4];
        let item=edit(&mut rows,n%2,9);
        #[assert(rows[3]==4)];
    }
    "#;
    accept(src);
    reject(&src.replace("n%2", "n%4"), "HUE-M009", "");
    reject(
        &src.replace(
            "i<items.len()] ens:[WritesOnly(items,i)] {edit(items,i,v)",
            "i<items.len(), items.len()>0] ens:[WritesOnly(items,i)] {edit(items,0,v)",
        ),
        "HUE-M009",
        "WritesOnly",
    );
}

#[test]
fn projected_result_uses_the_original_field_and_absolute_row_of_an_offset_view() {
    let src = format!(
        r#"{KEY}{REPLACE}
        fn main() -> i32 {{
            let mut rows = [
                Key {{ generation: 30, slot: 11 }},
                Key {{ generation: 31, slot: 15 }},
                Key {{ generation: 32, slot: 17 }},
            ];
            let slot = replace(rows[1..3], 1, Key {{ generation: 33, slot: 19 }});
            #[assert(slot == 17)];
            0
        }}"#
    );
    let emitted = native::emit(&accept(&src)).unwrap().units.join("\n");
    for unexpected in ["CopiedFrom", "abort(", "assert(", "malloc("] {
        assert!(!emitted.contains(unexpected), "{unexpected} in {emitted}");
    }
    for wrong in ["15", "19", "32"] {
        reject(
            &src.replace("== 17", &format!("== {wrong}")),
            "HUE-M009",
            "",
        );
    }
    for wrong in ["previous.generation", "rows[i].slot"] {
        reject(
            &src.replace("previous.slot", wrong),
            "HUE-M009",
            "CopiedFrom(result, old(rows[i].slot))",
        );
    }
}

#[test]
fn entry_field_requires_a_checked_direct_row_before_the_first_write() {
    let src = format!("{KEY}{REPLACE}");
    accept(&src.replace(
        "CopiedFrom(result, old(rows[i].slot))",
        "result == old(rows[i].slot)",
    ));
    reject(
        &src.replace("req: [i < rows.len()]", ""),
        "HUE-M001",
        "i < rows.len()",
    );
    for index in ["result", "i+0"] {
        reject(
            &src.replace("old(rows[i]", &format!("old(rows[{index}]")),
            "HUE-T012",
            "",
        );
    }
    reject(
        &src.replace("generation: usize", "generation: bool"),
        "HUE-T012",
        "",
    );

    let tail = format!(
        r#"{KEY}
        fn tail(rows: &[Key]) -> usize
            req: [rows.len() > 0]
            ens: [CopiedFrom(result, old(rows[rows.len()-1].slot))]
        {{ rows[rows.len()-1].slot }}"#
    );
    accept(&tail);
    reject(&tail.replace("req: [rows.len() > 0]", ""), "HUE-M007", "");
}

#[test]
fn a_write_limit_keeps_the_saved_slot_across_replacement_and_branch_compaction() {
    let src = format!("{KEY}{TABLE}{CLEAR}");
    accept(&src);
    reject(
        &src.replace("data[saved]", "data[(*p).entities.data[index].slot]"),
        "HUE-M009",
        "WritesOnly((*p).sparse.data, old((*p).entities.data[index].slot))",
    );

    let sibling = src
        .replace(
            "next.slot < (*p).sparse.len",
            "index < (*p).other.len, (*p).other.data[index].slot < (*p).sparse.len",
        )
        .replace("old((*p).entities", "old((*p).other");
    accept(&sibling.replace("saved = (*p).entities", "saved = (*p).other"));
    reject(
        &sibling,
        "HUE-M009",
        "WritesOnly((*p).sparse.data, old((*p).other.data[index].slot))",
    );
}

#[test]
fn old_row_and_target_slot_need_independent_entry_bounds_even_without_stores() {
    let src = format!(
        r#"{KEY}{TABLE}
        fn limit(p: &mut Table, index: usize)
            req: [index < (*p).entities.len, (*p).entities.data[index].slot < (*p).sparse.len]
            ens: [WritesOnly((*p).sparse.data, old((*p).entities.data[index].slot))]
        {{}}"#
    );
    accept(&src);
    reject(
        &src.replace(
            "req: [index < (*p).entities.len, (*p).entities.data[index].slot < (*p).sparse.len]",
            "",
        ),
        "HUE-M002",
        "index < initialized count",
    );
    reject(
        &src.replace("slot < (*p).sparse.len", "slot < 4"),
        "HUE-M002",
        "old((*p).entities.data[index].slot) < (*p).sparse.len",
    );
    let input = "old((*p).entities.data[index].slot)";
    for bad in [
        src.replace(input, "(*p).entities.data[index].slot"),
        src.replace(input, "old((*p).entities.data[index+0].slot)"),
        src.replace("p: &mut Table", "p: &mut Table, q: &Table")
            .replace("old((*p)", "old((*q)"),
    ] {
        reject(&bad, "HUE-T012", "");
    }
}

#[test]
fn caller_preserves_the_replacement_slot_but_forgets_the_original_slot() {
    let src = format!(
        r#"{KEY}{TABLE}{CLEAR}
        fn main() -> i32 {{
            let mut p: Table;
            p.entities.len = 0; p.other.len = 0; p.sparse.len = 0;
            p.entities.data[0] = Key {{ generation: 0, slot: 1 }}; p.entities.len += 1;
            p.sparse.data[0] = 11; p.sparse.len += 1;
            p.sparse.data[1] = 12; p.sparse.len += 1;
            clear(&mut p, 0, Key {{ generation: 1, slot: 0 }}, true);
            #[assert(p.sparse.data[0] == 11)];
            0
        }}"#
    );
    accept(&src);
    reject(
        &src.replace("data[0] == 11", "data[1] == 12"),
        "HUE-M009",
        "",
    );
}

#[test]
fn an_inverse_copy_uses_the_checked_exit_coordinate_only() {
    let src = format!(
        r#"{KEY}{TABLE}
        fn redirect(p: &mut Table, key: Key, i: usize)
            req: [key.slot < (*p).sparse.len, i < (*p).entities.len, (*p).entities.len > 1]
            ens: [CopiedFrom((*p).entities.data[(*p).sparse.data[key.slot]], old((*p).entities.data[i]))]
        {{
            let value = (*p).entities.data[i];
            (*p).entities.data[1] = value;
            (*p).sparse.data[key.slot] = 1;
        }}"#
    );
    accept(&src);
    reject(
        &src.replace("slot] = 1", "slot] = 0"),
        "HUE-M009",
        "CopiedFrom",
    );
    reject(
        &src.replace("slot] = 1", "slot] = 3"),
        "HUE-M002",
        "initialized count",
    );
    reject(
        &src.replace("p: &mut Table,", "p: &mut Table, q: &Table,")
            .replace("[(*p).sparse.data", "[(*q).sparse.data"),
        "HUE-T012",
        "",
    );

    // On entry key.slot maps to row 0. Only row 1 receives row 2's
    // value. Importing the copy through the entry map would prove a lie.
    let caller = format!(
        r#"{src}
        fn main() -> i32 {{
            let mut p: Table;
            p.entities.len = 0; p.other.len = 0; p.sparse.len = 0;
            p.entities.data[0] = Key {{ generation: 0, slot: 0 }}; p.entities.len += 1;
            p.entities.data[1] = Key {{ generation: 1, slot: 1 }}; p.entities.len += 1;
            p.entities.data[2] = Key {{ generation: 2, slot: 2 }}; p.entities.len += 1;
            p.sparse.data[0] = 0; p.sparse.len += 1;
            redirect(&mut p, Key {{ generation: 2, slot: 0 }}, 2);
            if p.entities.len > 0 {{ #[assert(p.entities.data[0].generation == 2)]; }}
            0
        }}"#
    );
    accept(&caller.replace("#[assert(p.entities.data[0].generation == 2)];", ""));
    reject(&caller, "HUE-M009", "declared condition");
}

#[test]
fn checked_predecessor_includes_the_last_row_until_inequality_excludes_it() {
    let src = r#"
        fn bound(i: usize, n: usize)
            req: [n >= 2, i < n]
        {
            let last = n - 1;
            #[assert(i <= last)];
        }"#;
    accept(src);
    accept(&src.replace("n >= 2, ", ""));
    // Keep subtraction representable in each near miss.
    for wrong in [
        src.replace("i <= last", "i < last"),
        src.replace("n - 1", "n - 2"),
        src.replace("i < n", "i <= n"),
    ] {
        reject(&wrong, "HUE-M009", "");
    }
    let strict = r#"
        fn strict(i: usize, n: usize, bound: usize)
            req: [n >= 2, i < n, bound == n - 1, i != bound]
        {
            let last = n - 1;
            #[assert(i < last)];
        }"#;
    accept(strict);
    for one_way in ["bound <= n", "bound >= n"] {
        reject(&strict.replace("bound == n", one_way), "HUE-M009", "");
    }
}

const INTEGER_VIEWS: &str = r#"
#[invariant(Initialized(data, len))]
struct Column<T> { len: usize, data: [T; 4] }
struct Pair { x: Column<usize>, y: Column<usize> }
fn clear(a: &mut [usize], j: usize)
    req: [j < a.len()]
    ens: [WritesOnly(a, j)]
{ a[j] = 0; }
"#;

#[test]
fn unequal_current_cells_protect_a_row_across_a_limited_write() {
    let src = format!(
        r#"{INTEGER_VIEWS}
        fn test(p: &mut Pair, i: usize, j: usize)
            req: [i < (*p).x.len, j < (*p).x.len, j < (*p).y.len]
        {{
            let first = (*p).x.data[i];
            let second = (*p).x.data[j];
            if first == second {{ return; }}
            clear((*p).x.data[0..(*p).x.len], j);
            #[assert(i != j)];
            #[assert((*p).x.data[i] == first)];
        }}"#
    );
    accept(&src);
    accept(&src.replace("first == second", "first >= second"));
    // Isolate the coordinate proof from any later failed value proof.
    let src = src.replace("#[assert((*p).x.data[i] == first)];", "");
    // A caller can establish separation even if the callee publishes
    // no guaranteed effects and no row value survives the call.
    let precondition_only = src
        .replace(
            "a: &mut [usize], j: usize",
            "a: &mut [usize], j: usize, other: usize",
        )
        .replace("j < a.len()]", "j < a.len(), j != other]")
        .replace("ens: [WritesOnly(a, j)]", "")
        .replace("(*p).x.len], j);", "(*p).x.len], j, i);");
    assert!(precondition_only.contains("j != other"));
    accept(&precondition_only);
    reject(
        &precondition_only.replace("second = (*p).x", "second = (*p).y"),
        "HUE-M009",
        "j != other for the supplied arguments",
    );
    for wrong in [
        src.replace("second = (*p).x", "second = (*p).y"),
        src.replace("first == second", "first > second"),
        src.replace("let second", "(*p).x.data[j] = 0; let second"),
    ] {
        reject(&wrong, "HUE-M009", "");
    }
}

#[test]
fn equal_coordinates_retain_both_original_observations() {
    let src = format!(
        r#"{INTEGER_VIEWS}
        fn observe(p: &Pair, i: usize, j: usize)
            req: [i < (*p).x.len, j < (*p).x.len]
        {{
            let first = (*p).x.data[i];
            let second = (*p).x.data[j];
            if i != j {{ return; }}
            #[assert((*p).x.data[i] == first)];
            #[assert((*p).x.data[j] == second)];
        }}"#
    );
    accept(&src);
    let unrelated = src
        .replace("if i != j { return; }", "")
        .replace("data[i] == first", "data[i] == second");
    reject(&unrelated, "HUE-M009", "");
}

#[test]
fn pending_and_absent_lookup_cells_cannot_separate_write_positions() {
    let src = format!(
        r#"{INTEGER_VIEWS}
        fn find(rows: &[usize], slot: usize) -> Option<usize>
            req: [slot < rows.len()]
            ens: [result == None || result.inner() == 3,
                  result == None || rows[slot] == result.inner()]
        {{
            if rows[slot] != 3 {{ return None; }}
            3
        }}
        fn test(p: &mut Pair, i: usize, j: usize)
            req: [i < (*p).x.len, j < (*p).x.len]
        {{
            let first = (*p).x.data[i];
            if first != 2 {{ return; }}
            let found = find((*p).x.data[0..(*p).x.len], j);
            if found == None {{ return; }}
            clear((*p).x.data[0..(*p).x.len], j);
            #[assert(i != j)];
            #[assert((*p).x.data[i] == first)];
        }}"#
    );
    accept(&src);
    // A pending match promises 3 only on the present path. If absent,
    // the original value 2 at position i could also occupy position j.
    let src = src.replace("#[assert((*p).x.data[i] == first)];", "");
    for wrong in [
        src.replace("if found == None { return; }", ""),
        src.replace("found == None", "found != None"),
        src.replace("first != 2", "first != 3"),
    ] {
        reject(&wrong, "HUE-M009", "");
    }
}

#[test]
fn distinct_keys_identify_distinct_rows_only_within_one_dense_column() {
    let src = r#"
        use std::collections::sparse::{Key, lookup};
        #[invariant(Initialized(data, len))]
        struct Column<T> { len: usize, data: [T; 4] }
        struct Map { left: Column<Key>, right: Column<Key>, sparse: Column<usize> }
        fn test(p: &Map, a: Key, b: Key) req: [a.slot != b.slot] {
            let rows: &[usize] = (*p).sparse.data[0..(*p).sparse.len];
            let one = lookup(rows, (*p).left.data[0..(*p).left.len], a);
            let two = lookup(rows, (*p).left.data[0..(*p).left.len], b);
            if one == None { return; }
            if two == None { return; }
            #[assert(one.inner() != two.inner())];
        }"#;
    accept(src);
    reject(&src.replace("req: [a.slot != b.slot]", ""), "HUE-M009", "");
    let sibling = src.replace(
        "left.data[0..(*p).left.len], b",
        "right.data[0..(*p).right.len], b",
    );
    reject(&sibling, "HUE-M009", "");
}
