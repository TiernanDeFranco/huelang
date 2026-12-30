//! Contract checks over the live prefix of an in-place record.
//! Put the length first to distinguish the field selector from the element index.
use hue::{Check, Session, Settings, native};
use std::path::Path;

const ROWS: &str = r#"
#[invariant(Initialized(data, len))]
struct Rows<T> { len: usize, data: [T; 4] }
"#;

const WRITE: &str = r#"
fn write<T: Copy>(items: &mut [T], i: usize, value: T)
    req: [i < items.len()]
    ens: [WritesOnly(items, i)]
{ items[i] = value; }
"#;

const APPEND: &str = r#"
fn append<T: Copy>(r: &mut Rows<T>, value: T)
    req: [(*r).len < 4]
    ens: [(*r).len == old((*r).len) + 1,
          WritesOnly((*r).data, old((*r).len)),
          CopiedFrom((*r).data[old((*r).len)], old(value))]
{
    (*r).data[(*r).len] = value;
    (*r).len += 1;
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

fn reject(source: &str, code: &str) {
    let c = check(source);
    assert!(
        c.diagnostics.iter().any(|d| d.code == code),
        "{source}\nexpected {code}\n{:#?}",
        c.diagnostics
    );
    assert!(native::emit(&c).is_err());
}

fn reject_contract(source: &str, required: &str) {
    let c = check(source);
    assert!(
        c.diagnostics.iter().any(|d| d.code == "HUE-M009"
            && d.required.iter().any(|s| s.contains(required))
            && (!required.starts_with("WritesOnly") || !d.related.is_empty())),
        "{source}\nexpected failed {required}\n{:#?}",
        c.diagnostics
    );
    assert!(native::emit(&c).is_err());
}

#[test]
fn generic_removal_transfers_the_std_return_before_shrinking_the_live_range() {
    let source = format!(
        r#"
        use std::collections::buffer::swap_remove;
        {ROWS}
        impl<T> Rows<T> {{
            fn remove(&mut self, i: usize) -> T
                req: [i < (*self).len]
                ens: [WritesOnly((*self).data, i),
                      CopiedFrom(result, old((*self).data[i]))]
            {{
                let removed = swap_remove((*self).data[0..(*self).len], i);
                (*self).len -= 1;
                removed
            }}
        }}

        fn main() -> i32 {{
            let mut rows: Rows<i32>;
            rows.len = 0;
            rows.data[0] = 17;
            rows.len += 1;
            rows.data[1] = 29;
            rows.len += 1;
            rows.remove(1)
        }}
    "#
    );
    let c = accept(&source);
    let emitted = native::emit(&c)
        .expect("emit verified inline removal")
        .units
        .join("\n");
    for guard in ["WritesOnly", "CopiedFrom", "abort(", "assert(", "malloc("] {
        assert!(!emitted.contains(guard), "{guard} in {emitted}");
    }
    // This caller-side corruption satisfies the std helper's own contract.
    let clobber = source.replace(
        "(*self).len -= 1;",
        "(*self).data[0] = removed; (*self).len -= 1;",
    );
    reject_contract(&clobber, "WritesOnly((*self).data, i)");
    let wrong = source
        .replace(
            "(*self).len -= 1;",
            "let removed_again = (*self).data[i]; (*self).len -= 1;",
        )
        .replace(
            "\n                removed\n",
            "\n                removed_again\n",
        );
    reject_contract(&wrong, "CopiedFrom(result, old((*self).data[i]))");
}

#[test]
fn a_current_read_cannot_recover_a_stale_entry_sample_after_a_write() {
    for store in [
        "(*r).data[i] = value;",
        "let view: &mut [T] = (*r).data[0..(*r).len]; view[i] = value;",
        "write((*r).data[0..(*r).len], i, value);",
    ] {
        let source = format!(
            r#"
            {ROWS} {WRITE}
            fn replace<T: Copy>(r: &mut Rows<T>, i: usize, value: T, skip: bool) -> T
                req: [i < (*r).len]
                ens: [WritesOnly((*r).data, i), CopiedFrom(result, old((*r).data[i]))]
            {{
                let saved = (*r).data[i];
                if skip {{ return saved; }};
                {store}
                saved
            }}
        "#
        );
        accept(&source);
        reject_contract(
            &source.replace(
                "\n                saved\n",
                "\n                (*r).data[i]\n",
            ),
            "CopiedFrom(result, old((*r).data[i]))",
        );
    }
}

#[test]
fn projected_store_and_offset_call_use_the_absolute_element_coordinate() {
    for (good, bad) in [
        ("(*r).data[1] = v;", "(*r).data[0] = v;"),
        (
            "write((*r).data[1..3], 0, v);",
            "write((*r).data[1..3], 1, v);",
        ),
        (
            "write((*r).data[1..3], 0, v);",
            "write((*r).data[0..3], 0, v);",
        ),
    ] {
        let source = format!(
            r#"
            {ROWS} {WRITE}
            fn second<T: Copy>(r: &mut Rows<T>, v: T)
                req: [(*r).len >= 3]
                ens: [WritesOnly((*r).data, 1)]
            {{ {good} }}
        "#
        );
        accept(&source);
        reject_contract(&source.replace(good, bad), "WritesOnly((*r).data, 1)");
    }
}

#[test]
fn every_reached_write_counts_including_restores_and_retained_views() {
    let header = format!(
        r#"
        {ROWS}
        fn update(r: &mut Rows<i32>, i: usize, j: usize, stop: bool)
            req: [i < (*r).len, j < (*r).len]
            ens: [WritesOnly((*r).data, i)]
    "#
    );
    accept(&format!(
        "{header} {{ if stop {{ return; }}; (*r).data[i] = 9; }}"
    ));
    for body in [
        "let saved = (*r).data[j]; (*r).data[j] = 9; (*r).data[j] = saved;",
        "if stop { (*r).data[j] = 9; return; }",
        "let alias = r; (*alias).data[j] = 9;",
        "let view: &mut [i32] = (*r).data[0..(*r).len]; (*r).len = 0; view[j] = 9;",
    ] {
        reject_contract(
            &format!("{header} {{ {body} }}"),
            "WritesOnly((*r).data, i)",
        );
    }
}

#[test]
fn metadata_shrink_never_grants_a_new_read_of_a_removed_slot() {
    let source = format!(
        r#"
        {ROWS}
        fn clear(r: &mut Rows<i32>, i: usize) -> i32
            req: [i < (*r).len]
            ens: [WritesOnly((*r).data, i), CopiedFrom(result, old((*r).data[i]))]
        {{
            let saved = (*r).data[i];
            (*r).len = 0;
            saved
        }}
    "#
    );
    accept(&source);
    reject(
        &source.replace("\n            saved\n", "\n            (*r).data[i]\n"),
        "HUE-M002",
    );
}

#[test]
fn entry_obligations_use_the_live_length_even_without_a_store_or_body_read() {
    // Physical position 3 exists. Only a completely full entry has it initialized.
    for condition in [
        "WritesOnly((*r).data, 3)",
        "true || CopiedFrom(result, old((*r).data[3]))",
    ] {
        let source = format!(
            r#"
            {ROWS}
            fn observe(r: &mut Rows<i32>) -> i32
                req: [(*r).len == 4]
                ens: [{condition}]
            {{ 0 }}
        "#
        );
        accept(&source);
        reject(&source.replace("len == 4", "len == 3"), "HUE-M002");
        reject(&source.replace("len == 4", "len <= 4"), "HUE-M002");
    }
}

#[test]
fn publication_checks_both_the_write_limit_and_physical_capacity() {
    let source = format!(
        r#"
        {ROWS}
        fn append(r: &mut Rows<i32>, i: usize)
            req: [i < (*r).len, (*r).len < 4]
            ens: [WritesOnly((*r).data, i)]
        {{
            (*r).data[(*r).len] = 9;
            (*r).len += 1;
        }}
    "#
    );
    accept(&source.replace("ens: [WritesOnly((*r).data, i)]", ""));
    reject_contract(&source, "WritesOnly((*r).data, i)");
    reject(&source.replace("len < 4", "len == 4"), "HUE-M001");
}

#[test]
fn a_guard_on_the_result_cannot_borrow_the_final_arguments_value() {
    let source = format!(
        r#"
        {ROWS}
        fn change(r: &mut Rows<i32>, i: usize) -> usize
            req: [(*r).len == 1]
            ens: [result >= (*r).len || CopiedFrom((*r).data[0], old((*r).data[0]))]
        {{
            (*r).data[0] = 99;
            1
        }}
        fn main() -> i32 {{
            let mut r: Rows<i32>;
            r.len = 0;
            r.data[0] = 3; r.len += 1;
            let n = change(&mut r, 0);
            #[assert(r.data[0] == 3)];
            r.data[0]
        }}
    "#
    );
    accept(&source.replace("#[assert(r.data[0] == 3)];", ""));
    reject(&source, "HUE-M009");
}

#[test]
fn length_dependent_destinations_and_guards_use_exit_values() {
    let main = r#"
        fn main() -> i32 {
            let mut r: Rows<i32>;
            r.len = 0;
            r.data[0] = 1; r.len += 1;
            r.data[1] = 2; r.len += 1;
            r.data[2] = 3; r.len += 1;
            let retained: &[i32] = r.data[0..3];
            shrink(&mut r, 2);
            #[assert(retained[2] == 3)];
            0
        }
    "#;
    let metadata = format!(
        r#"
        {ROWS}
        fn shrink(r: &mut Rows<i32>, i: usize)
            req: [(*r).len == 3]
            ens: [(*r).len == 2, CopiedFrom((*r).data[(*r).len - 1], old((*r).data[1]))]
        {{ (*r).len = 2; }}
        {main}
    "#
    );
    accept(&metadata);
    reject(
        &metadata.replace("retained[2] == 3", "retained[2] == 2"),
        "HUE-M009",
    );
    let mutated = format!(
        r#"
        {ROWS}
        fn shrink(r: &mut Rows<i32>, i: usize)
            req: [(*r).len == 3, i == 2]
            ens: [WritesOnly((*r).data, i), (*r).len == 2,
                  i >= (*r).len || CopiedFrom((*r).data[i], old((*r).data[i]))]
        {{ (*r).data[i] = 99; (*r).len = 2; }}
        {main}
    "#
    );
    accept(&mutated.replace("#[assert(retained[2] == 3)];", ""));
    reject(&mutated, "HUE-M009");
}

#[test]
fn separate_impl_returns_the_removed_value_and_fills_only_a_surviving_hole() {
    let source = r#"
        use model::Buffer;
        use ops;
        fn main() -> i32 {
            let mut r: Buffer<i32>;
            r.len = 0;
            r.capacity = 4;
            r.data[0] = 17; r.len += 1;
            r.data[1] = 23; r.len += 1;
            r.data[2] = 42; r.len += 1;
            let previous = r.remove(1);
            #[assert(r.len == 2 && previous == 23)];
            #[assert(r.data[0] == 17 && r.data[1] == 42)];
            let last = r.remove(1);
            #[assert(r.len == 1 && last == 42)];
            let kept = r.read(0);
            #[assert(kept == 17)];
            0
        }
    "#;
    accept(source);
    for (before, after) in [
        ("previous == 23", "previous == 42"),
        ("r.data[1] == 42", "r.data[1] == 23"),
        ("last == 42", "last == 23"),
        ("kept == 17", "kept == 42"),
        ("r.len == 2", "r.len == 3"),
    ] {
        reject(&source.replace(before, after), "HUE-M009");
    }
}

#[test]
fn forwarding_an_append_preserves_a_symbolic_row_and_establishes_the_new_slot() {
    let source = format!(
        r#"
        {ROWS}
        {APPEND}
        fn forward<T: Copy>(r: &mut Rows<T>, value: T, keep: usize, stop: bool)
            req: [keep < (*r).len, (*r).len < 4]
            ens: [WritesOnly((*r).data, old((*r).len)),
                  CopiedFrom((*r).data[keep], old((*r).data[keep])),
                  CopiedFrom((*r).data[old((*r).len)], old(value))]
        {{
            if stop {{ append(r, value); return; }};
            append(r, value);
        }}
        "#
    );
    accept(&source);
    accept(&source.replace("old((*r).len) + 1", "1 + old((*r).len)"));
    accept(&source.replace(
        "(*r).len == old((*r).len) + 1",
        "old((*r).len) + 1 == (*r).len",
    ));
    reject_contract(
        &source.replace(
            "append(r, value); return;",
            "let prior = (*r).data[keep]; append(r, prior); return;",
        ),
        "CopiedFrom",
    );
    reject(
        &source.replace("append(r, value); return;", "return;"),
        "HUE-M002",
    );
    reject_contract(
        &source.replace(
            "append(r, value); return;",
            "append(r, value); (*r).data[keep] = value; return;",
        ),
        "WritesOnly",
    );
}

#[test]
fn cross_file_push_keeps_the_read_precondition_for_an_arbitrary_previous_row() {
    let source = r#"
        use model::Buffer;
        use ops;

        fn insert_and_read<T: Copy>(b: &mut Buffer<T>, item: T, keep: usize) -> T
            req: [keep < (*b).len, (*b).len < (*b).capacity]
            ens: [CopiedFrom(result, old((*b).data[keep])),
                  WritesOnly((*b).data, old((*b).len)),
                  CopiedFrom((*b).data[old((*b).len)], old(item))]
        {
            b.push(item);
            b.read(keep)
        }
    "#;
    accept(source);
    for wrong in ["b.read(0)", "b.read((*b).len - 1)"] {
        reject_contract(&source.replace("b.read(keep)", wrong), "CopiedFrom(result");
    }
    reject(
        &source.replace("b.read(keep)", "b.read((*b).len)"),
        "HUE-M009",
    );
}

#[test]
fn checked_offsets_relate_saved_values_only_on_the_matching_equality() {
    let source = r#"
        fn change(n: &mut usize)
            req: [*n > 2, *n < 20]
            ens: [*n == old(*n) - 2]
        { *n -= 2; }
        fn caller(n: &mut usize)
            req: [*n > 2, *n < 20]
        {
            let saved = *n;
            change(n);
            #[assert(*n < saved)];
        }
    "#;
    accept(source);
    for (clause, body) in [
        ("*n == old(*n) - 0", "*n -= 0;"),
        ("*n == old(*n) + 2", "*n += 2;"),
        ("*n != old(*n) - 2", "*n += 2;"),
        ("*n >= old(*n) - 2", "*n += 2;"),
    ] {
        let changed = source
            .replace("*n == old(*n) - 2", clause)
            .replace("*n -= 2;", body);
        accept(&changed.replace("#[assert(*n < saved)];", ""));
        reject(&changed, "HUE-M009");
    }
    reject(
        &source.replace("change(n);", "change(n); *n = saved;"),
        "HUE-M009",
    );
}

#[test]
fn an_append_limit_does_not_initialize_the_frontier_or_grant_access_to_it() {
    let source = format!("{ROWS}{APPEND}");
    accept(&source);
    reject(&source.replace("len < 4", "len <= 4"), "HUE-M001");
    reject(&source.replace("(*r).len += 1;", ""), "HUE-M002");
    reject(
        &source.replace("(*r).data[(*r).len] = value;", ""),
        "HUE-M002",
    );
    reject(
        &source.replace("= value;", "= (*r).data[(*r).len];"),
        "HUE-M002",
    );
    reject(
        &source.replace("old(value)", "old((*r).data[old((*r).len)])"),
        "HUE-T012",
    );
    for wrong in [
        "WritesOnly((*r).data, old((*other).len))",
        "WritesOnly((*r).data, (*r).len)",
    ] {
        reject(
            &source
                .replace("value: T", "value: T, other: &Rows<T>")
                .replace("WritesOnly((*r).data, old((*r).len))", wrong),
            "HUE-T012",
        );
    }
}

#[test]
fn neither_a_changed_length_nor_a_second_push_can_move_an_entry_limit() {
    let source = format!("{ROWS}{APPEND}");
    let store = "(*r).data[(*r).len] = value;";
    reject_contract(
        &source.replace(store, &format!("(*r).len = 0; {store}")),
        "WritesOnly",
    );
    reject_contract(
        &source
            .replace("len < 4", "len < 3")
            .replace(store, &format!("{store} (*r).len += 1; {store}")),
        "WritesOnly",
    );
    reject_contract(
        &source
            .replace("value: T", "value: T, other: T")
            .replace("= value;", "= other;"),
        "CopiedFrom",
    );
}

#[test]
fn concrete_method_callers_keep_only_the_published_value_at_each_position() {
    let source = include_str!("../examples/inline_buffer/main.hue");
    accept(source);
    for (valid, invalid) in [
        ("left == 17", "left == 29"),
        ("right == 29", "right == 17"),
        ("view[1] == 42", "view[1] == 29"),
        ("removed == 17", "removed == 42"),
        ("survivor == 42", "survivor == 17"),
        ("last == 42", "last == 29"),
        ("first.value == -11", "first.value == -10"),
    ] {
        assert_eq!(source.matches(valid).count(), 1);
        reject(&source.replace(valid, invalid), "HUE-M009");
    }
}

#[test]
fn dense_wrapper_cannot_clobber_a_different_cell_before_the_shrink() {
    let source = include_str!("fixtures/std_stress_dense.hue");
    accept(source);
    let broken = source.replacen(
        "(*self).len -= 1;",
        "(*self).data[0] = old_item; (*self).len -= 1;",
        1,
    );
    assert_ne!(source, broken);
    reject_contract(&broken, "WritesOnly");
}

#[test]
fn only_the_direct_writable_initialized_field_can_declare_a_limit() {
    let source = format!(
        r#"
        {ROWS}
        fn update(r: &mut Rows<i32>, i: usize)
            req: [i < (*r).len]
            ens: [WritesOnly((*r).data, i)]
        {{}}
    "#
    );
    accept(&source);
    reject(&source.replace("&mut Rows", "&Rows"), "HUE-T012");
    reject(
        &source.replace("#[invariant(Initialized(data, len))]", ""),
        "HUE-T012",
    );
    for malformed in [
        "WritesOnly((*r).len, i)",
        "WritesOnly((*r).data[i], i)",
        "WritesOnly((*r).data[0..(*r).len], i)",
        "WritesOnly((*r).data, i + 0)",
        "true || WritesOnly((*r).data, i)",
    ] {
        reject(
            &source.replace("WritesOnly((*r).data, i)", malformed),
            "HUE-T012",
        );
    }
}
