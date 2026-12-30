use hue::{Check, Session, Settings, native};
use std::path::Path;

const ENTRY: &str = "examples/paired_store/main.hue";

const LOOKUP: &str = r#"
pub struct Key {
    pub slot: usize,
    pub generation: u32,
}

fn lookup(dense: &[Key], wanted: Key, i: usize) -> Option<usize>
    ens: [result == None || result.inner() < dense.len(),
          result == None || dense[result.inner()] == wanted]
{
    if i >= dense.len() { return None; }
    let got = dense[i];
    if got.slot != wanted.slot { return None; }
    if got.generation != wanted.generation { return None; }
    i
}

fn observe(dense: &[Key], wanted: Key, i: usize) -> usize {
    let found = lookup(dense, wanted, i);
    if found == None { return 0; }
    let row = found.inner();
    let actual = dense[row];
    #[assert(actual.slot == wanted.slot && actual.generation == wanted.generation)];
    row
}

fn concrete() -> i32 {
    let dense: [Key; 3] = [
        Key { slot: 4, generation: 7 },
        Key { slot: 8, generation: 9 },
        Key { slot: 12, generation: 11 },
    ];
    let wanted = Key { slot: 8, generation: 9 };
    let found = lookup(&dense, wanted, 1);
    if found == None { return 1; }
    let row = found.inner();
    let actual = dense[row];
    #[assert(actual.slot == 8 && actual.generation == 9)];
    0
}

fn none_arm(dense: &[Key]) -> i32 {
    let missing = lookup(dense, Key { slot: 99, generation: 1 }, 0);
    if missing == None { return 0; }
    1
}
"#;

fn check(source: &str) -> Check {
    Session::one_shot().check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join(ENTRY),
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
fn direct_indexed_comparisons_and_reads_use_the_same_checked_coordinates() {
    let direct = LOOKUP
        .replace("let got = dense[i];", "")
        .replace("got.slot", "dense[i].slot")
        .replace("got.generation", "dense[i].generation")
        .replace("let actual = dense[row];", "")
        .replace("actual.", "dense[row].");
    accept(&direct);
    reject(
        &direct.replace("dense[i].slot !=", "dense[i].slot =="),
        "HUE-M009",
    );
    reject(
        &direct.replace("dense[row].generation == 9", "dense[row].generation == 10"),
        "HUE-M009",
    );
}

#[test]
fn lookup_witness_keeps_index_and_key_fields_on_the_success_path() {
    let checked = accept(&format!("{LOOKUP}\nfn main() -> i32 {{ concrete() }}"));
    let emitted = native::emit(&checked).expect("verified lookup should emit");
    let code = emitted.units.join("\n");
    for unwanted in ["#assert", "HUE-M001", "HUE-M009", "abort(", "malloc("] {
        assert!(!code.contains(unwanted), "{unwanted} in emitted code");
    }
}

#[test]
fn lookup_witness_handles_none_without_reading_a_missing_row() {
    accept(&format!(
        "{LOOKUP}\nfn main() -> i32 {{ let dense=[Key {{ slot: 1, generation: 1 }}]; none_arm(&dense) }}"
    ));
}

#[test]
fn wrong_key_or_generation_cannot_satisfy_the_lookup_postcondition() {
    let wrong_slot = LOOKUP.replace("if got.slot != wanted.slot", "if got.slot == wanted.slot");
    reject(&wrong_slot, "HUE-M009");
    let wrong_generation = LOOKUP.replace(
        "if got.generation != wanted.generation",
        "if got.generation == wanted.generation",
    );
    reject(&wrong_generation, "HUE-M009");
    let no_checks = LOOKUP
        .replace("    if got.slot != wanted.slot { return None; }\n", "")
        .replace(
            "    if got.generation != wanted.generation { return None; }\n",
            "",
        );
    reject(&no_checks, "HUE-M009");
}

#[test]
fn aliased_writes_kill_pending_and_consumed_matches_even_through_copies() {
    let source = format!(
        r#"{LOOKUP}
        fn mutate(dense:&mut [Key]) req:[dense.len() == 3] {{
            dense[1].slot = 99;
        }}
        fn stale(wanted: Key) {{
            let mut dense: [Key;3] = [
                Key {{slot:1,generation:2}},
                Key {{slot:3,generation:4}},
                Key {{slot:5,generation:6}},
            ];
            let alias: &mut [Key] = dense[0..3];
            let found = lookup(&dense,wanted,1);
            let saved = found;
            // pending
            if found == None {{ return; }}
            // present
            if saved == None {{ return; }}
            let row = saved.inner();
            let actual = dense[row];
            #[assert(actual.slot == wanted.slot && actual.generation == wanted.generation)];
        }}
    "#
    );
    accept(&source);
    for point in ["// pending", "// present"] {
        for mutation in [
            "dense[1].generation = 100;",
            "alias[1].slot = 99;",
            "mutate(alias);",
            "dense[1] = Key {slot:9,generation:12};",
        ] {
            let edited = source.replace(point, mutation);
            reject(&edited, "HUE-M009");
            accept(&edited.replace(
                "#[assert(actual.slot == wanted.slot && actual.generation == wanted.generation)];",
                "",
            ));
        }
    }
}

#[test]
fn changing_the_saved_wanted_key_invalidates_the_lookup_fact() {
    let source = format!(
        r#"
        {LOOKUP}
        fn changed(dense: &[Key], wanted: Key) -> usize {{
            let found = lookup(dense, wanted, 1);
            let mut changed = wanted;
            changed.slot = 77;
            if found == None {{ return 0; }}
            let row = found.inner();
            let actual = dense[row];
            #[assert(actual.slot == changed.slot)];
            row
        }}
        "#
    );
    reject(&source, "HUE-M009");
}

const STD: &str = "use std::collections::sparse::{Key,lookup};";

#[test]
fn implication_requires_the_result_tag_and_no_other_guard() {
    let src = r#"
        fn find(rows:&[usize], wanted:usize, skip:bool)->Option<usize>
            ens:[result!=None implies result.inner()<rows.len(),
                 result!=None implies rows[result.inner()]==wanted]
        {
            if rows.len()==0 { return None; }
            if rows[0]!=wanted { return None; }
            0
        }
        fn caller(rows:&[usize],x:usize, skip:bool) {
            let found=find(rows,x,skip);
            if found==None {return;}
            #[assert(rows[found.inner()]==x)];
        }
    "#;
    accept(src);
    let weaker = src.replace(
        "result!=None implies rows",
        "(!skip && result!=None) implies rows",
    );
    reject(&weaker, "HUE-M009");
    accept(&weaker.replace("#[assert(rows[found.inner()]==x)];", ""));
}

#[test]
fn a_relative_row_does_not_identify_the_same_absolute_cell() {
    let body = format!(
        r#"{STD}
        fn hit(s:&[usize],d:&[Key],k:Key) req:[d.len()==3] {{
            let view:&[Key]=d[1..3];
            let found=lookup(s,view,k);
            if found==None {{return;}}
            let row=found.inner();
            #[assert(row<2)];
            // wrong backing
        }}"#
    );
    accept(&body);
    reject(
        &body.replace("// wrong backing", "#[assert(d[row].slot==k.slot)];"),
        "HUE-M009",
    );
}

#[test]
fn a_saved_match_never_grants_access_to_a_truncated_or_replaced_prefix() {
    let body = format!(
        r#"{STD}
        #[invariant(Initialized(data, len))]
        struct Column {{ data: [Key; 3], len: usize }}
        fn test(d:&mut Column, k:Key) {{
            let s:[usize;3]=[0,1,2];
            let old_view:&[Key]=(*d).data[0..(*d).len];
            let found=lookup(&s,old_view,k);
            (*d).len=0;
            // refill
            if found==None {{return;}}
            let i=found.inner();
            #[assert(old_view[i]==k)];
        }}"#
    );
    accept(&body);
    reject(&body.replace("old_view[i]", "(*d).data[i]"), "HUE-M002");
    reject(
        &body.replace(
            "// refill",
            "(*d).data[(*d).len]=Key {slot:0,generation:0}; (*d).len+=1;",
        ),
        "HUE-M009",
    );
}

#[test]
fn a_successful_lookup_proves_both_projections_only_for_the_supplied_views() {
    let body = format!(
        r#"{STD}
        fn hit(s:&[usize], d:&[Key], other:&[Key], key:Key, unrelated:Key, split:bool) {{
            let found = lookup(s,d,key);
            let saved = found;
            if split {{ let scratch = 1; }}
            if saved == None {{return;}}
            let i=saved.inner();
            #[assert(key.slot < s.len())];
            #[assert(s[key.slot]==i)];
            #[assert(i < d.len())];
            #[assert(d[i].slot==key.slot && d[i].generation==key.generation)];
        }}"#
    );
    accept(&body);
    for (before, after, code) in [
        ("s[key.slot]==i", "s[key.slot]!=i", "HUE-M009"),
        (
            "d[i].generation==key.generation",
            "d[i].generation==unrelated.generation",
            "HUE-M009",
        ),
        ("i < d.len()", "i < other.len()", "HUE-M009"),
        ("s[key.slot]==i", "s[s.len()]==i", "HUE-M001"),
        ("if saved == None", "if saved != None", "HUE-M006"),
    ] {
        assert!(body.contains(before));
        reject(&body.replace(before, after), code);
    }
}

#[test]
fn pending_lookup_is_specific_to_one_call_and_to_the_record_at_call_time() {
    let body = format!(
        r#"{STD}
        fn hit(s:&[usize], d:&[Key], a:Key,b:Key) {{
            let first = lookup(s,d,a);
            let second = lookup(s,d,b);
            if first == None {{ return; }}
            let i=first.inner();
            #[assert(a.slot<s.len() && s[a.slot]==i)];
            #[assert(d[i].slot==a.slot)];
        }}"#
    );
    accept(&body);
    reject(
        &body.replace("d[i].slot==a.slot", "d[i].slot==b.slot"),
        "HUE-M009",
    );
    reject(
        &body.replace("a.slot<s.len()", "b.slot<s.len()"),
        "HUE-M009",
    );
    let stale = format!(
        r#"{STD}
        fn hit(d:&[Key], key:Key) {{
            let mut s:[usize;2]=[1,0];
            let found=lookup(&s,d,key);
            // mutation
            if found==None {{return;}}
            let i=found.inner();
            #[assert(d[i].slot==key.slot)];
            if key.slot>=2 {{ return; }}
            #[assert(s[key.slot]==i)];
        }}"#
    );
    accept(&stale);
    reject(&stale.replace("// mutation", "s[0]=99;"), "HUE-M009");
    accept(
        &stale
            .replace("// mutation", "s[0]=99;")
            .replace("#[assert(s[key.slot]==i)];", ""),
    );
}

#[test]
fn replay_uses_the_same_successful_result_and_current_slice_cell() {
    let s = include_str!("fixtures/sparse_replay.hue");
    accept(s);
    let offset = s
        .replace("i < g.len()", "g.len() == 6")
        .replace("g, i, x", "g[1..5], 2, x")
        .replace("g[i]", "g[3]");
    accept(&offset);
    reject(&offset.replace("g[3]", "g[2]"), "HUE-M009");
    reject(
        &offset.replace(
            "let replay = advance_generation(g[1..5]",
            "let replay = advance_generation(g[0..4]",
        ),
        "HUE-M009",
    );
    for (from, to) in [
        ("let copied = a;", "let copied = a; #[assert(g[i] > x)];"),
        (
            "let copied = a;",
            "let alias = g[0..g.len()]; alias[i] = x; let copied = a;",
        ),
        (
            "let copied = a;",
            "let other = advance_generation(g, i, x); let copied = a;",
        ),
        (
            "let copied = a;",
            "let copied = advance_generation(g, i, x); #[assert(a != None)];",
        ),
        ("let replay =", "g[i] = x; let replay ="),
        (
            "let replay = advance_generation(g, i, x)",
            "let replay = advance_generation(g, i, fresh)",
        ),
        (
            "#[assert(replay == None)];",
            "#[assert(replay == None)]; g[i] = x;",
        ),
    ] {
        assert!(s.contains(from));
        reject(&s.replace(from, to), "HUE-M009");
    }
}

#[test]
fn refusing_a_replay_does_not_imply_a_write_free_call() {
    let change = r#"fn change(g: &mut [u32], i: usize, x: u32) -> Option<u32>
    req: [i < g.len()]
    ens: [result == None || old(g[i]) == x, WritesOnly(g, i)]
{
    let last = g[i];
    g[i] = x;
    if last != x { return None; }
    x
}
"#;
    let s = include_str!("fixtures/sparse_replay.hue")
        .replace("\r\n", "\n")
        .replace("fn observe", &format!("{change}\nfn observe"))
        .replace("let replay = advance_generation", "let replay = change");
    let tag_only = s.replace("    #[assert(g[i] == fresh)];\n    true", "    true");
    accept(&tag_only);
    reject(&s, "HUE-M009");
    reject(
        &tag_only.replace(
            "result == None || old(g[i]) == x",
            "result == None || x == 0 || old(g[i]) == x",
        ),
        "HUE-M009",
    );
}

#[test]
fn replay_restores_the_entry_sample_only_on_matching_absence() {
    let s = r#"use std::collections::sparse::advance_generation;

fn delayed(g: &mut [u32], i: usize, x: u32, y: u32)
    req: [i < g.len()]
{
    let first = advance_generation(g, i, x);
    if first == None { return; }
    let saved = first.inner();
    let second = advance_generation(g, i, y);
    if second == None { #[assert(g[i] == saved)]; }
}
fn main() -> i32 { 0 }"#;
    accept(s);
    for branch in [
        "g[i] = x; if second == None",
        "if second != None",
        "let third = advance_generation(g, i, y); if third == None",
    ] {
        reject(&s.replace("if second == None", branch), "HUE-M009");
    }
}
