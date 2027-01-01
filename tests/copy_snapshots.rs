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

const MOVE_LAST: &str = r#"
fn move_last<T: Copy>(items: &mut [T], index: usize)
    -> T
    req: [index < items.len()]
    ens: [
        CopiedFrom(result, old(items[index])),
        CopiedFrom(items[index], old(items[items.len() - 1]))
    ]
{
    let removed = items[index];
    items[index] = items[items.len() - 1];
    removed
}
"#;

#[test]
fn generic_copy_snapshot_proves_return_and_replacement() {
    let source = format!(
        r#"
        {MOVE_LAST}

        fn exact() -> i32 {{
            let mut rows = [7, 12, 25, 0];
            let removed = move_last(rows[0..3], 1);
            #[assert(removed == 12)];
            #[assert(rows[1] == 25)];
            0
        }}

        fn offset() -> i32 {{
            let mut rows = [3, 7, 11, 0];
            let removed = move_last(rows[1..4], 1);
            #[assert(removed == 11)];
            #[assert(rows[2] == 0)];
            0
        }}

        fn fixed() -> i32 {{
            let mut rows = [1, 2, 3, 4];
            let removed = move_last(rows[0..4], 2);
            #[assert(removed == 3 && rows[2] == 4)];
            0
        }}

        fn main() -> i32 {{
            if exact() != 0 || offset() != 0 || fixed() != 0 {{ return 1; }}
            0
        }}
        "#
    );
    let checked = accept(&source);
    let artifact = native::emit(&checked).expect("emit checked copy contracts");
    let c = artifact.units.join("\n");
    for unexpected in ["CopiedFrom", "abort(", "malloc(", "assert("] {
        assert!(!c.contains(unexpected), "{unexpected} in {c}");
    }
}

#[test]
fn scalar_old_element_snapshot_is_available_without_a_generic_helper() {
    accept(
        r#"
        fn read_at(items: &[i32], index: usize) -> i32
            req: [index < items.len()]
            ens: [result == old(items[index])]
        {
            items[index]
        }
        "#,
    );
}

#[test]
fn current_scalar_cell_never_reuses_an_overwritten_entry_value() {
    let source = r#"
        fn read<T: Copy>(items: &[T], i: usize) -> T
            req: [i < items.len()]
            ens: [CopiedFrom(result, old(items[i]))]
        { items[i] }

        fn update(items: &mut [i32]) -> i32
            req: [items.len() > 0]
            ens: [result == old(items[0])]
        {
            let previous = items[0];
            items[0] = 1;
            #[assert(items[0] == 1)];
            previous
        }
    "#;
    accept(source);
    for value in ["items[0]", "read(items, 0)"] {
        reject(
            &source.replace("            previous\n", &format!("            {value}\n")),
            "HUE-M009",
        );
    }
}

#[test]
fn a_wrong_return_does_not_satisfy_the_element_snapshot() {
    reject(
        &MOVE_LAST.replace("    removed\n", "    items[items.len() - 1]\n"),
        "HUE-M009",
    );
}

#[test]
fn a_wrong_replacement_does_not_satisfy_the_element_snapshot() {
    reject(
        &MOVE_LAST.replace(
            "    items[index] = items[items.len() - 1];",
            "    items[index] = removed;",
        ),
        "HUE-M009",
    );
}

#[test]
fn helper_mutation_breaks_the_saved_element_relation() {
    let source = r#"
        fn touch<T: Copy>(items: &mut [T], index: usize)
            req: [index < items.len()]
        {
            items[items.len() - 1] = items[index];
        }

        fn move_last<T: Copy>(items: &mut [T], index: usize) -> T
            req: [index < items.len()]
            ens: [
                CopiedFrom(result, old(items[index])),
                CopiedFrom(items[index], old(items[items.len() - 1]))
            ]
        {
            let removed = items[index];
            touch(items, index);
            items[index] = items[items.len() - 1];
            removed
        }
        "#;
    reject(source, "HUE-M009");
}

#[test]
fn aliases_cannot_hide_a_write_between_snapshot_and_publication() {
    let source = r#"
        fn move_last<T: Copy>(items: &mut [T], index: usize) -> T
            req: [index < items.len()]
            ens: [
                CopiedFrom(result, old(items[index])),
                CopiedFrom(items[index], old(items[items.len() - 1]))
            ]
        {
            let removed = items[index];
            let alias = items;
            alias[alias.len() - 1] = alias[index];
            items[index] = items[items.len() - 1];
            removed
        }
        "#;
    reject(source, "HUE-M009");
}

#[test]
fn pre_state_element_index_must_be_proven_by_the_same_requirement() {
    let bad_index = MOVE_LAST.replace("old(items[index]))", "old(items[index + 1]))");
    reject(&bad_index, "HUE-T012");

    let bad_last = MOVE_LAST.replace("old(items[items.len() - 1]))", "old(items[items.len()]))");
    reject(&bad_last, "HUE-T012");
    reject(
        "fn read(items:&[i32])->i32 ens:[result==old(items[1])]{0}",
        "HUE-M001",
    );
    reject(
        "fn read(items:&[i32])->i32 ens:[result==old(items[items.len()-1])]{0}",
        "HUE-M007",
    );
}

#[test]
fn changed_postconditions_reject_contradictory_callers() {
    let source = format!(
        r#"
        {MOVE_LAST}
        fn caller() -> i32 {{
            let mut rows = [7, 12, 25, 0];
            let removed = move_last(rows[0..3], 1);
            #[assert(removed == 99)];
            0
        }}
        "#
    );
    reject(&source, "HUE-M009");
    reject(
        &source.replace("removed == 99", "rows[1] == 12"),
        "HUE-M009",
    );
}

#[test]
fn std_wrong_row_and_wrong_return_fail_before_emission() {
    let stock = include_str!("../std/src/collections/buffer.hue").replace("\r\n", "\n");
    accept(&stock);
    for (before, after, required) in [
        (
            "live[index] = live[live.len() - 1];",
            "live[index] = removed;",
            "CopiedFrom(live[index]",
        ),
        ("    removed\n}", "    live[index]\n}", "CopiedFrom(result"),
    ] {
        let broken = stock.replacen(before, after, 1);
        assert_ne!(broken, stock);
        let checked = check(&broken);
        assert!(
            checked.diagnostics.iter().any(|d| d.code == "HUE-M009"
                && d.status.as_deref() == Some("UNPROVEN")
                && !d.contradiction
                && d.required.iter().any(|s| s.contains(required))),
            "{:#?}",
            checked.diagnostics
        );
        assert!(native::emit(&checked).is_err());
    }
}

#[test]
fn direct_guarantees_compose_across_generic_calls_and_disjoint_storage() {
    accept(&format!(
        r#"
        {MOVE_LAST}

        fn pop<T: Copy>(rows: &mut [T], slot: usize) -> T
            req: [slot < rows.len()]
            ens: [CopiedFrom(result, old(rows[slot])),
                  CopiedFrom(rows[slot], old(rows[rows.len() - 1]))]
        {{ move_last(rows, slot) }}

        fn move_to<T: Copy>(src: &[T], dst: &mut [T], i: usize, j: usize)
            req: [i < src.len(), j < dst.len(), Disjoint(src, src.len(), dst, dst.len())]
            ens: [CopiedFrom(dst[j], old(src[i]))]
        {{ dst[j] = src[i]; }}

        struct Row {{ tag: u8, value: usize }}
        fn use_copies() {{
            let mut a = [Row {{tag: 1, value: 10}}, Row {{tag: 2, value: 20}}];
            let v = pop(&mut a, 0);
            #[assert(v.tag == 1)];
            #[assert(a[0].value == 20)];
            let src = [41, 42, 43];
            let mut dst = [0, 0, 0];
            move_to(&src, &mut dst, 1, 2);
            #[assert(dst[2] == 42)];
        }}
    "#
    ));
}

#[test]
fn no_guarantee_from_a_disjunction_or_different_snapshot_tokens() {
    reject(
        r#"
        fn choose<T: Copy>(a: &[T], i: usize) -> T
            req: [i < a.len()]
            ens: [true || CopiedFrom(result, old(a[i]))]
        { a[i] }
        fn f() {
            let x = [1, 2];
            let y = choose(&x, 0);
            #[assert(y == 1)];
        }
    "#,
        "HUE-M009",
    );
    for negation in ["", "!"] {
        reject(
            &format!(
                r#"
            fn choose<T: Copy>(a: &[T], i: usize, j: usize) -> T
                req: [i < a.len(), j < a.len()]
                ens: [{negation}CopiedFrom(result, old(a[j]))]
            {{ a[i] }}
        "#
            ),
            "HUE-M009",
        );
    }
}

#[test]
fn early_return_and_later_overwrite_cannot_reuse_a_postcondition() {
    reject(
        &MOVE_LAST.replace(
            "    items[index] =",
            "    if index == 0 { return removed; } items[index] =",
        ),
        "HUE-M009",
    );
    reject(
        &format!(
            r#"
        {MOVE_LAST}
        fn f() {{
            let mut rows = [1, 2, 3, 4];
            let v = move_last(&mut rows, 1);
            rows[1] = 9;
            #[assert(rows[1] == 4)];
        }}
    "#
        ),
        "HUE-M009",
    );
}

#[test]
fn snapshot_operands_require_initialized_matching_accessible_values() {
    reject("contract CopiedFrom(x: i32, y: i32) { true }", "HUE-R009");
    reject(
        "fn f(a:&[i32])->i32 ens:[true || result==old(a[0])]{0}",
        "HUE-M001",
    );
    reject(
        "fn f(a:&[i32])->bool req:[a.len()>0] ens:[CopiedFrom(result,old(a[0]))]{false}",
        "HUE-T004",
    );
    reject(
        "fn f(a:&[i32])->i32 req:[a.len()>0] ens:[CopiedFrom(result,a[0])]{a[0]}",
        "HUE-T012",
    );
    reject(
        r#"
        use std::proof::{FreshOutput, ReadablePrefix};
        fn wrong<T: Copy>(a: &mut [T], i: usize, item: T) -> usize
            req: [i < a.len(), FreshOutput(a)]
            ens: [result == a.len(), ReadablePrefix(a, result), CopiedFrom(a[i], old(a[i]))]
        {
            for j in 0..a.len() { a[j] = item; }
            a.len()
        }
    "#,
        "HUE-M090",
    );
}

#[test]
fn swap_proofs_match_a_model_of_every_pair_of_rhs_choices() {
    // Read either a saved entry value or a current cell at each store.
    // The second RHS sees the first store, including when indices coincide.
    let candidates = ["left", "right", "third", "items[a]", "items[b]", "items[c]"];
    let before = [17, 29, 43];
    let mut valid = 0;
    for (first, left) in candidates.iter().enumerate() {
        for (second, right) in candidates.iter().enumerate() {
            let mut correct = true;
            for a in 0..3 {
                for b in 0..3 {
                    for c in 0..3 {
                        let read = |at: usize, current: [i32; 3]| {
                            let i = [a, b, c][at % 3];
                            if at < 3 { before[i] } else { current[i] }
                        };
                        let mut after = before;
                        after[a] = read(first, after);
                        after[b] = read(second, after);
                        correct &= after[a] == before[b] && after[b] == before[a];
                    }
                }
            }
            let source = format!(
                r#"
                fn pair<T: Copy>(items: &mut [T], a: usize, b: usize, c: usize)
                    req: [a < items.len(), b < items.len(), c < items.len()]
                    ens: [CopiedFrom(items[a], old(items[b])),
                          CopiedFrom(items[b], old(items[a]))]
                {{
                    let left = items[a];
                    let right = items[b];
                    let third = items[c];
                    items[a] = {left};
                    items[b] = {right};
                }}
            "#
            );
            if correct {
                accept(&source);
                valid += 1;
            } else {
                reject(&source, "HUE-M009");
            }
        }
    }
    assert_eq!(valid, 2);
}

#[test]
fn reciprocal_copies_use_the_same_backing_and_survive_compaction() {
    let source = r#"
        fn swap<T: Copy>(a: &mut [T], b: &[T], i: usize, j: usize)
            req: [i < a.len(), j < a.len(), i < b.len(), Disjoint(a, a.len(), b, b.len())]
            ens: [CopiedFrom(a[i], old(a[j])), CopiedFrom(a[j], old(a[i]))]
        {
            let left = a[i];
            a[i] = a[j];
            if i == 0 { a[j] = left; return; }
            a[j] = left;
        }
    "#;
    accept(source);
    reject(
        &source.replace("let left = a[i]", "let left = b[i]"),
        "HUE-M009",
    );
}

#[test]
fn std_transfers_concrete_copies_without_a_runtime_equality_operator() {
    accept(
        r#"
        use std::array::get;
        use std::memory::swap_at;
        use std::clone::copy_at;
        fn f() {
            let mut a = [false, true];
            swap_at(&mut a, 0, 1);
            #[assert(a[0] && !a[1])];
            let alphabet = ['a', 'b'];
            let c = get(&alphabet, 0);
            #[assert(c == 'a')];
            let mut values = [1, 2, 3, 4];
            copy_at(values[1..4], 1, 0);
            #[assert(values[1] == 3 && values[2] == 3)];
            swap_at(values[1..3], 0, 0);
            #[assert(values[1] == 3)];
        }
    "#,
    );
}

#[test]
fn direct_generic_copy_return_preserves_dynamic_read_identity() {
    accept(r#"
        fn read<T: Copy>(items: &[T], i: usize) -> T
            req: [i < items.len()]
            ens: [CopiedFrom(result, old(items[i]))]
        { items[i] }
        fn scalar(items: &[i32], i: usize) -> i32
            req: [i < items.len()]
            ens: [result == items[i]]
        { read(items, i) }
        fn repeat(items: &[u32], i: usize)
            req: [i < items.len()]
        {
            let first = read(items, i);
            let second = read(items, i);
            #[assert(first == second)];
        }
    "#);
}

#[test]
fn standard_array_get_preserves_dynamic_copy_identity_and_bounds() {
    let source = r#"
        use std::array::get;
        fn selected(items: &[i32], index: usize) -> i32
            req: [index < items.len()]
            ens: [result == items[index]]
        { get(items, index) }
        fn repeat(items: &[u32], index: usize)
            req: [index < items.len()]
        {
            let first = get(items, index);
            let second = get(items, index);
            #[assert(first == second)];
        }
        fn main() -> i32 {
            let items = [4, 9, 17];
            let value = selected(&items, 1);
            #[assert(value == 9)];
            0
        }
    "#;
    accept(source);
    reject(
        &source.replace("selected(&items, 1)", "selected(&items, 3)"),
        "HUE-M009",
    );
    reject(
        r#"
        use std::array::get;
        fn wrong(items: &[i32], index: usize, other: usize) -> i32
            req: [index < items.len(), other < items.len()]
            ens: [result == items[other]]
        { get(items, index) }
        "#,
        "HUE-M009",
    );
}

#[test]
fn stable_scalar_copy_never_confuses_storage_or_index_identity() {
    let helper = r#"
        fn read<T: Copy>(items: &[T], i: usize) -> T
            req: [i < items.len()]
            ens: [CopiedFrom(result, old(items[i]))]
        { items[i] }
    "#;
    for body in [
        "fn bad(a:&[i32],b:&[i32],i:usize)->i32 req:[i<a.len(),i<b.len()] ens:[result==b[i]] {read(a,i)}",
        "fn bad(a:&[i32],i:usize,j:usize)->i32 req:[i<a.len(),j<a.len(),i!=j] ens:[result==a[j]] {read(a,i)}",
        "fn bad(a:&[i32],i:usize)->i32 {read(a,i)}",
        "fn bad(a:&mut [i32],i:usize) req:[i<a.len()] {let v=read(a,i); a[i]=77; #[assert(v==a[i])];}",
    ] {
        reject(&format!("{helper}\n{body}"), "HUE-M009");
    }
}
