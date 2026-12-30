use hue::{Check, Session, Settings, native};
use std::path::{Path, PathBuf};

fn entry() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/inline_buffer/main.hue")
}

fn check(source: &str) -> Check {
    Session::one_shot().check_edited_entry(
        &entry(),
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

fn accept(source: &str) -> Check {
    let checked = check(source);
    assert!(
        checked.diagnostics.is_empty(),
        "{source}\n{:#?}",
        checked.diagnostics
    );
    assert!(
        checked
            .summaries
            .iter()
            .all(|summary| summary.independently_verified()),
        "{:#?}",
        checked.summaries
    );
    checked
}

fn reject(source: &str, code: &str) {
    let checked = check(source);
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == code),
        "{source}\nexpected {code}\n{:#?}",
        checked.diagnostics
    );
    assert!(native::emit(&checked).is_err());
}

#[test]
fn stored_generation_preserves_only_distinct_observed_counters() {
    let source = r#"
use std::collections::sparse::advance_generation;

fn issue(g: &mut [u32], i: usize, j: usize, x: u32) -> Option<u32>
    req: [i < g.len(), j < g.len(), i != j]
    ens: [WritesOnly(g, i), CopiedFrom(g[j], old(g[j]))]
{
    advance_generation(g, i, x)
}

fn main() -> i32 { 0 }
"#;
    accept(source);
    reject(&source.replace("i != j", "i == j"), "HUE-M009");
    reject(&source.replace("i < g.len()", "i <= g.len()"), "HUE-M001");
    reject(
        &source.replace(
            "advance_generation(g, i, x)",
            "let issued = advance_generation(g, i, x); g[j] = 0; issued",
        ),
        "HUE-M009",
    );
}

const GUARD: &str = r#"
fn guard<T: Copy>(items: &mut [T], i: usize, j: usize)
    req: [i < items.len(), j < items.len()]
    ens: [WritesOnly(items, i)]
"#;

const WRITE: &str = r#"
fn write_one<T: Copy>(items: &mut [T], i: usize, value: T)
    req: [i < items.len()]
    ens: [WritesOnly(items, i)]
{
    items[i] = value;
}
"#;

#[test]
fn direct_and_forwarded_contracts_use_entry_indices_and_backing_offsets() {
    let source = format!(
        r#"
        {WRITE}
        {GUARD} {{
            if i == j {{ items[j] = items[i]; return; }}
            let saved = i;
            write_one(items, saved, items[j]);
        }}
        fn first<T: Copy>(items: &mut [T])
            req: [items.len() > 1]
            ens: [WritesOnly(items, 0)]
        {{
            write_one(items, 0, items[1]);
        }}
        fn main() -> i32 {{
            let mut rows = [-9, 10, 20, 30, -8];
            guard(rows[1..4], 1, 0);
            #[assert(rows[1] == 10 && rows[3] == 30)];
            guard(rows[1..4], 1, 1);
            first(rows[1..4]);
            #[assert(rows[0] == -9 && rows[3] == 30 && rows[4] == -8)];
            0
        }}
        "#
    );
    let checked = accept(&source);
    let c = native::emit(&checked).unwrap().units.join("\n");
    assert!(!c.contains("WritesOnly"));
    reject(
        &source.replace("rows[1] == 10", "rows[2] == 20"),
        "HUE-M009",
    );
}

#[test]
fn symbolic_read_survives_only_if_the_store_provably_misses_it() {
    for body in ["write_one(items, i, value);", "items[i] = value;"] {
        let source = format!(
            r#"
        {WRITE}
        fn protect<T: Copy>(items: &mut [T], keep: usize, i: usize, value: T)
            req: [keep < i, i < items.len()]
            ens: [WritesOnly(items, i), CopiedFrom(items[keep], old(items[keep]))]
        {{
            {body}
        }}
        "#
        );
        accept(&source);
        reject(&source.replace("keep < i,", "keep <= i,"), "HUE-M009");
        reject(
            &source.replace("keep < i,", "keep < items.len(),"),
            "HUE-M009",
        );
    }
}

#[test]
fn two_indices_may_coincide_and_only_their_values_are_forgotten() {
    let source = r#"
        fn fill<T: Copy>(items: &mut [T], i: usize, j: usize, v: T)
            req: [i < items.len(), j < items.len()]
            ens: [WritesOnly(items, i, j)]
        {
            items[i] = v;
            items[j] = v;
        }
        fn main() -> i32 {
            let mut rows = [1, 2, 3, 4];
            fill(rows[1..4], 0, 2, 5);
            fill(rows[1..4], 0, 0, 6);
            #[assert(rows[0] == 1 && rows[2] == 3)];
            0
        }
    "#;
    accept(source);
    for false_claim in ["rows[1] == 2", "rows[3] == 4"] {
        reject(&source.replace("rows[2] == 3", false_claim), "HUE-M009");
    }
}

#[test]
fn caller_facts_match_every_pair_of_stores_in_every_four_cell_window() {
    // Every nonempty window, including offset and singleton slices. A
    // possible write must lose the old fact even when a second write
    // targets the very same slot. Count unchanged cells outside and inside.
    let mut observed = [0, 0];
    for start in 0..4 {
        for end in start + 1..=4 {
            for a in 0..end - start {
                for b in 0..end - start {
                    for cell in 0..4 {
                        let source = format!(
                            r#"
                            fn fill<T: Copy>(items: &mut [T], i: usize, j: usize, v: T)
                                req: [i < items.len(), j < items.len()]
                                ens: [WritesOnly(items, i, j)]
                            {{
                                items[i] = v;
                                items[j] = v;
                            }}
                            fn main() -> i32 {{
                                let mut rows = [0, 1, 2, 3];
                                fill(rows[{start}..{end}], {a}, {b}, 99);
                                #[assert(rows[{cell}] == {cell})];
                                0
                            }}
                        "#
                        );
                        let changed = [start + a, start + b].contains(&cell);
                        if changed {
                            reject(&source, "HUE-M009");
                        } else {
                            accept(&source);
                        }
                        observed[usize::from(changed)] += 1;
                    }
                }
            }
        }
    }
    assert_eq!(observed, [120, 80]);
}

#[test]
fn reject_restored_stores_aliases_loops_early_exits_and_changed_coordinates() {
    for body in [
        "let saved = items[j]; items[j] = items[i]; items[j] = saved;",
        "let alias = items; alias[j] = alias[i];",
        "if i == j { return; } items[j] = items[i];",
        "if i > 0 { items[0] = items[i]; return; }",
        "let mut k = i; k = j; items[k] = items[i];",
        "if items.len() > 1 { let tail = items[1..2]; tail[0] = items[i]; }",
        "for k in 0..items.len() { items[k] = items[i]; }",
    ] {
        reject_write(&format!("{GUARD} {{ {body} }}"));
    }
}

fn reject_write(source: &str) {
    let checked = check(source);
    assert!(
        checked.diagnostics.iter().any(|d| d.code == "HUE-M009"
            && d.required.iter().any(|s| s.contains("WritesOnly"))
            && !d.related.is_empty()),
        "{source}\n{:#?}",
        checked.diagnostics
    );
    assert!(native::emit(&checked).is_err());
}

#[test]
fn broad_or_wrongly_forwarded_helper_writes_cannot_be_hidden() {
    let source = format!("{WRITE} {GUARD} {{ write_one(items, i, items[j]); }}");
    accept(&source);
    reject_write(&source.replace("write_one(items, i,", "write_one(items, j,"));
    reject_write(&source.replacen("ens: [WritesOnly(items, i)]", "", 1));
    reject_write(
        &source
            .replacen("WritesOnly(items, i)", "WritesOnly(items, i, 0)", 1)
            .replacen(
                "req: [i < items.len()]",
                "req: [i < items.len(), items.len() > 0]",
                1,
            ),
    );
}

#[test]
fn bind_the_limit_before_parameter_mutation_and_dereferencing_aliases() {
    let mutable = GUARD.replace("i: usize", "mut i: usize");
    accept(&format!(
        "{mutable} {{ let saved = i; i = j; items[saved] = items[i]; }}"
    ));
    reject_write(&format!("{mutable} {{ i = j; items[i] = items[j]; }}"));
    let raw = r#"
        fn store(items: &mut [i32])
            req: [items.len() > 1]
            ens: [WritesOnly(items, 0)]
        { let p = ^mut items[0]; *p = 19; }
    "#;
    accept(raw);
    reject_write(&raw.replace("items[0]", "items[1]"));
    let globals = "static mut counter: i32 = 0; fn mutate() { counter = 1; }";
    reject_write(&format!("{globals} {GUARD} {{ counter = 1; }}"));
    reject_write(&format!("{globals} {GUARD} {{ mutate(); }}"));
}

#[test]
fn a_callee_can_only_forward_a_limit_in_the_callers_coordinates() {
    let source = format!(
        r#"
        {WRITE}
        fn restricted(items: &mut [i32])
            req: [items.len() > 2]
            ens: [WritesOnly(items, 1)]
        {{ write_one(items[1..3], 0, 5); }}
    "#
    );
    accept(&source);
    reject_write(&source.replace("1..3], 0", "1..3], 1"));
    reject_write(&source.replace("1..3]", "0..3]"));
}

#[test]
fn separately_bounded_writable_slices_need_disjoint_entry_ranges() {
    let source = r#"
        fn pair(a: &mut [i32], b: &mut [i32], i: usize)
            req: [Disjoint(a, a.len(), b, b.len()), i < a.len(), i < b.len()]
            ens: [WritesOnly(a, i), WritesOnly(b, i)]
        { a[i] = 0; b[i] = 7; }
        fn main() -> i32 {
            let mut x = [3, 4, 5, 6];
            pair(x[0..2], x[2..4], 1);
            #[assert(x[0] == 3 && x[2] == 5)];
            0
        }
    "#;
    accept(source);
    reject(
        &source.replace("Disjoint(a, a.len(), b, b.len()), ", ""),
        "HUE-M090",
    );
    reject(&source.replace("x[2..4]", "x[1..3]"), "HUE-M009");
    reject_write(
        &source
            .replace("b[i] = 7", "b[0] = 7")
            .replace("i < b.len()", "i < b.len(), b.len() > 0"),
    );
}

#[test]
fn trust_cannot_publish_an_independent_write_limit() {
    let premise = r#"{ #[trust(i == j, reason = "Matching hardware slot")]; items[j] = items[i]; }"#;
    let source = format!("{GUARD} {premise}");
    let checked = check(&source);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(checked.assumes_local_trust());
    assert!(!checked.summaries[0].independently_verified());
    reject(
        &format!(
            "{source} fn main() -> i32 {{
        let mut x = [3, 4]; guard(&mut x, 0, 1); #[assert(x[1] == 4)]; 0
    }}"
        ),
        "HUE-M009",
    );
}

#[test]
fn require_bounds_even_with_no_stores_and_reject_indirect_shapes() {
    let source = format!("{GUARD} {{}}");
    accept(&source);
    reject(&source.replace("i < items.len(), ", ""), "HUE-M001");
    reject(&source.replace("items, i)", "items, i, 7)"), "HUE-M001");
    reject(&source.replace("&mut [T]", "&[T]"), "HUE-T012");
    reject(
        &source
            .replace("ens: [WritesOnly(items, i)]", "")
            .replace("req: [", "req: [WritesOnly(items, i), "),
        "HUE-T012",
    );
    for clause in [
        "WritesOnly(items[i], i)",
        "WritesOnly(items, i + 0)",
        "!WritesOnly(items, i)",
        "true || WritesOnly(items, i)",
        "WritesOnly(items, items.len())",
        "WritesOnly(items, result)",
    ] {
        reject(&source.replace("WritesOnly(items, i)", clause), "HUE-T012");
    }
    for clause in ["WritesOnly(items)", "WritesOnly(items, i, j, 0)"] {
        reject(&source.replace("WritesOnly(items, i)", clause), "HUE-T008");
    }
}

#[test]
fn std_preserves_a_symbolic_row_through_three_generic_updates() {
    let source = r#"
        use std::clone::copy_at;
        use std::memory::swap_at;
        use std::collections::buffer::swap_remove;

        fn update<T: Copy>(items: &mut [T], keep: usize, i: usize, j: usize)
            req: [keep < i, keep < j, i < items.len(), j < items.len()]
            ens: [WritesOnly(items, i, j), CopiedFrom(items[keep], old(items[keep]))]
        {
            copy_at(items, i, j);
            swap_at(items, j, i);
            let removed = swap_remove(items, i);
        }
    "#;
    accept(source);
    reject(&source.replace("keep < j, ", ""), "HUE-M009");
    for (before, after) in [
        ("copy_at(items, i, j)", "copy_at(items, i, keep)"),
        ("swap_at(items, j, i)", "swap_at(items, keep, i)"),
        ("swap_remove(items, i)", "swap_remove(items, keep)"),
    ] {
        reject_write(&source.replace(before, after));
    }
}

#[test]
fn std_buffer_rejects_clobbering_an_unrelated_row() {
    let stock = include_str!("../std/src/collections/buffer.hue").replace("\r\n", "\n")
        + "\nfn main() -> i32 { let mut rows = [1, 2, 3]; swap_remove(&mut rows, 1) }\n";
    let checked = accept(&stock);
    assert!(native::emit(&checked).is_ok());
    let broken = stock.replacen(
        "live[index] = live[live.len() - 1];",
        "let last = live[live.len() - 1]; live[0] = last; live[index] = last;",
        1,
    );
    assert_ne!(broken, stock);
    reject_write(&broken);
}
