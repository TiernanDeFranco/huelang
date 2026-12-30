use hue::{Check, Session, Settings, native};
use std::path::Path;

const ENTRY: &str = "examples/paired_store/main.hue";
const MAIN: &str = include_str!("../examples/paired_store/main.hue");

const PAIR: &str = r#"
#[invariant(Initialized(data, len))]
struct Column<T> {
    len: usize,
    data: [T; 4],
}

#[invariant(left.len == right.len)]
struct Pair<T> {
    left: Column<T>,
    right: Column<T>,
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
            .all(|summary| summary.independently_verified())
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

fn valid_pair_body() -> &'static str {
    r#"
fn main() -> i32 {
    let mut pair: Pair<i32>;
    pair.left.len = 0;
    pair.right.len = 0;

    pair.left.data[pair.left.len] = 11;
    pair.left.len += 1;
    pair.right.data[pair.right.len] = 101;
    pair.right.len += 1;

    pair.left.data[pair.left.len] = 12;
    pair.left.len += 1;
    pair.right.data[pair.right.len] = 102;
    pair.right.len += 1;

    #[assert(pair.left.len == 2 && pair.right.len == 2)];
    #[assert(pair.left.data[0] == 11 && pair.right.data[0] == 101)];
    let left: &[i32] = pair.left.data[0..pair.left.len];
    let right: &[i32] = pair.right.data[0..pair.right.len];

    pair.left.len = 1;
    pair.right.len = 1;
    pair.left.data[pair.left.len] = 13;
    pair.left.len += 1;
    pair.right.data[pair.right.len] = 103;
    pair.right.len += 1;

    #[assert(left[1] == 13 && right[1] == 103)];
    #[assert(pair.left.data[1] == 13 && pair.right.data[1] == 103)];

    pair.left.len = 1;
    pair.right.len = 1;
    #[assert(pair.left.len == pair.right.len)];
    0
}
"#
}

#[test]
fn paired_updates_without_a_scalar_postcondition_reuse_equal_checked_successors() {
    let src = format!(
        r#"{PAIR}
        fn try_push(p:&mut Pair<i32>, x:i32, y:i32) -> bool {{
            if (*p).left.len >= 4 {{return false;}};
            (*p).left.data[(*p).left.len]=x;
            (*p).left.len+=1;
            (*p).right.data[(*p).right.len]=y;
            (*p).right.len+=1;
            true
        }}"#
    );
    accept(&src);
    reject(&src.replace("left.len >= 4", "left.len > 4"), "HUE-M001");
    reject(
        &src.replace("(*p).right.len+=1;", "(*p).left.len+=1;"),
        "HUE-M024",
    );
}

#[test]
fn checked_decrements_substitute_equal_column_lengths_only_in_the_base() {
    let src = format!(
        r#"{PAIR}
        fn try_pop(p:&mut Pair<i32>) -> Option<i32>
            ens:[result == None || ((*p).left.len == old((*p).left.len) - 1 &&
                                    (*p).right.len == old((*p).right.len) - 1)]
        {{
            if (*p).left.len == 0 {{return None;}};
            let next=(*p).left.len-1;
            let value=(*p).right.data[next];
            (*p).left.len=next;
            (*p).right.len=next;
            value
        }}"#
    );
    accept(&src);
    for wrong in ["old((*p).right.len) + 1", "4 - old((*p).right.len)"] {
        reject(&src.replace("old((*p).right.len) - 1", wrong), "HUE-M009");
    }
    reject(
        &src.replace("old((*p).right.len) - 1", "old((*p).right.len) - 2"),
        "HUE-M007",
    );
}

#[test]
fn checked_shrink_preserves_strict_live_bounds_after_the_old_length_dies() {
    let source = format!(
        r#"{PAIR}
        fn pop(p:&mut Pair<i32>)
            req:[(*p).left.len>0]
            ens:[(*p).left.len==old((*p).left.len)-1]
        {{
            let next=(*p).left.len-1;
            (*p).left.len=next;
            (*p).right.len=next;
        }}
        fn keep(p:&mut Pair<i32>, i:usize, split:bool)
            req:[(*p).left.len>0, i<(*p).left.len-1]
        {{
            pop(p);
            if split {{ let scratch=1; }};
            #[assert(i<(*p).left.len)];
            #[assert(i<(*p).right.len)];
        }}"#
    );
    accept(&source);
    accept(&source.replace(
        "(*p).left.len==old((*p).left.len)-1",
        "old((*p).left.len)-1==(*p).left.len",
    ));
    for guard in ["i<=(*p).left.len-1", "i<(*p).left.len"] {
        reject(&source.replace("i<(*p).left.len-1", guard), "HUE-M009");
    }
    reject(
        &source.replace("pop(p);", "pop(p); (*p).left.len=0; (*p).right.len=0;"),
        "HUE-M009",
    );
}

#[test]
fn paired_inline_children_construct_append_shrink_and_reuse_independently() {
    let checked = accept(&format!("{PAIR}{}", valid_pair_body()));
    let artifact = native::emit(&checked).expect("nested prefix source should emit");
    assert!(artifact.foreign_units.is_empty());
    let code = artifact.units.join("\n");
    for unwanted in ["malloc(", "abort(", "Initialized(", "HUE-M024"] {
        assert!(!code.contains(unwanted), "{unwanted} in {code}");
    }
}

#[test]
fn nested_prefixes_need_both_lengths_repaired_before_observation() {
    let source = format!(
        r#"
        {PAIR}
        fn observe(pair: &Pair<i32>) {{
            #[assert((*pair).left.len == (*pair).right.len)];
        }}
        fn update(stop: bool) {{
            let mut pair: Pair<i32>;
            pair.left.len = 0;
            pair.right.len = 0;
            pair.left.data[0] = 11;
            pair.left.len += 1;
            // boundary
            pair.right.data[0] = 101;
            pair.right.len += 1;
        }}
        "#
    );
    accept(&source);
    for boundary in [
        "observe(&pair);",
        "if stop { return; }",
        "#[assert(pair.left.len == 1)];",
        "let snapshot = pair.left.len;",
        "let view = &pair.right;",
    ] {
        reject(&source.replace("// boundary", boundary), "HUE-M024");
    }
    reject(
        &source.replace(
            "pair.right.data[0] = 101;",
            "pair.right.data[0] = pair.left.data[0];",
        ),
        "HUE-M024",
    );
    reject(
        &source.replace(
            "pair.right.data[0] = 101;\n            pair.right.len += 1;",
            "",
        ),
        "HUE-M024",
    );
}

#[test]
fn nested_prefix_construction_requires_zero_lengths_and_adjacent_metadata() {
    let body = valid_pair_body();
    for bad in [
        "pair.left.len = 1;\n    pair.right.len = 0;",
        "pair.left.len = 0;\n    pair.left.len = 0;\n    pair.right.len = 0;",
        "pair.left.len = 0;\n    if true { pair.right.len = 0; }",
        "pair.left.len = 0;\n    observe(&pair);\n    pair.right.len = 0;",
    ] {
        let source = format!(
            "{PAIR}\nfn observe(pair: &Pair<i32>) {{}}\n{}",
            body.replace("pair.left.len = 0;\n    pair.right.len = 0;", bad)
        );
        reject(&source, "HUE-M002");
    }
}

#[test]
fn invalid_nested_mutations_fail_before_an_observer_can_use_the_pair() {
    let source = format!(
        r#"
        {PAIR}
        fn observe(pair: &Pair<i32>) {{ #[assert((*pair).left.len == (*pair).right.len)]; }}
        fn bad(pair: &mut Pair<i32>, left: i32) req:[(*pair).left.len < 4] {{
            (*pair).left.data[(*pair).left.len] = left;
            (*pair).left.len += 1;
            observe(&*pair);
            (*pair).right.data[(*pair).right.len] = left;
            (*pair).right.len += 1;
        }}
        "#
    );
    reject(&source, "HUE-M024");
}

#[test]
fn nested_prefix_whole_values_aliases_and_deeper_nesting_remain_out_of_scope() {
    let valid = format!("{PAIR} fn by_value(pair: Pair<i32>) {{}}");
    reject(&valid, "HUE-M090");

    for body in [
        "let alias = &mut pair.left;",
        "let alias = ^mut pair.left;",
        "let alias = &pair.left.data;",
        "let tail = pair.left.data;",
    ] {
        let source = format!(
            "{PAIR}
            fn bad() {{
                let mut pair: Pair<i32>;
                pair.left.len = 0;
                pair.right.len = 0;
                {body}
            }}"
        );
        reject(&source, "HUE-M090");
    }

    reject(
        &format!("{PAIR} struct Outer {{ middle: Pair<i32> }}"),
        "HUE-T049",
    );
}

#[test]
fn equal_snapshots_refine_both_bounds_and_inequality_tracks_values_only() {
    accept(
        "fn refine(a:usize,b:usize) -> usize req:[a==b,a<4,a>0] ens:[result<=4] {
        let prev=b-1; b+1
    }",
    );
    reject(
        "fn one_way(a:usize,b:usize) req:[a<=b,a<4] {let x=b+1;}",
        "HUE-M007",
    );
    accept(
        "fn distinct(a:usize,b:usize) {
        if a==b { return; }
        #[assert(b!=a)];
    }",
    );
    for false_claim in ["x != b", "a != c", "a < b", "a > b"] {
        reject(
            &format!(
                "fn bad(a:usize,b:usize,c:usize) {{
            let mut x=a; if x==b {{return;}} x=b; #[assert({false_claim})];
        }}"
            ),
            "HUE-M009",
        );
    }
}

#[test]
fn column_identity_survives_borrows_and_write_limits() {
    let source = format!(
        r#"{PAIR}
        fn read(c:&Column<i32>, i:usize) -> i32
            req:[i<(*c).len] ens:[CopiedFrom(result,old((*c).data[i]))] {{
            (*c).data[i]
        }}
        fn edit(p:&mut Pair<i32>, i:usize, value:i32)
            req:[i<(*p).left.len]
            ens:[WritesOnly((*p).left.data, i), WritesOnly((*p).right.data, i),
                 CopiedFrom((*p).left.data[i],old(value)),
                 CopiedFrom((*p).right.data[i],old((*p).right.data[i]))] {{
            (*p).left.data[i] = value;
        }}
        fn main() -> i32 {{
            let mut p: Pair<i32>; p.left.len=0; p.right.len=0;
            p.right.data[0]=77; p.right.len+=1;
            p.left.data[0]=12; p.left.len+=1;
            let a:&[i32]=p.left.data[0..1]; let b:&[i32]=p.right.data[0..1];
            edit(&mut p,0,9);
            let kept=read(&p.right,0);
            #[assert(a[0]==9 && b[0]==77 && kept==77)];
            0
        }}"#
    );
    accept(&source);
    for (before, after) in [
        ("old((*p).right.data[i])", "old((*p).left.data[i])"),
        (
            "(*p).left.data[i] = value;",
            "(*p).left.data[i] = value; (*p).right.data[i] = value;",
        ),
        ("b[0]==77", "b[0]==9"),
        ("kept==77", "kept==9"),
    ] {
        assert!(source.contains(before));
        reject(&source.replace(before, after), "HUE-M009");
    }
    let limit = format!(
        "{PAIR} fn f(p:&mut Pair<i32>) req:[(*p).left.len==2]
        ens:[WritesOnly((*p).left.data,0),WritesOnly((*p).right.data,1)] {{
        (*p).left.data[0]=5; (*p).right.data[1]=6; }}"
    );
    accept(&limit);
    reject(&limit.replace("data[1]=6", "data[0]=6"), "HUE-M009");
    reject(&limit.replace("data[0]=5", "data[1]=5"), "HUE-M009");
}

#[test]
fn neither_the_sibling_nor_the_parent_certifies_missing_slots() {
    let fresh = format!("{PAIR} fn f() {{let mut p:Pair<i32>; p.left.len=0; p.right.len=0;");
    for (body, code) in [
        ("p.left.data[0]=1; p.right.len+=1;", "HUE-M002"),
        (
            "p.left.data[0]=1; p.left.len+=1; p.right.len=1;",
            "HUE-M002",
        ),
        (
            "p.left.data[0]=1; p.left.len+=1; p.right.data[1]=1; p.right.len+=1;",
            "HUE-M002",
        ),
        ("let v=p.right.data[0];", "HUE-M002"),
        ("#[assert(Initialized(&p,1))];", "HUE-M009"),
        ("#[assert(Readable(&p.left,1))];", "HUE-M009"),
        ("let a=^mut p;", "HUE-M090"),
        ("let a=&mut p.right.len;", "HUE-M090"),
    ] {
        reject(&format!("{fresh}{body}}}"), code);
    }
    let mismatched = format!(
        "{PAIR} fn f(p:&mut Pair<i32>,v:i32) req:[(*p).left.len<4]
        ens:[WritesOnly((*p).right.data,old((*p).left.len))] {{}}"
    );
    reject(&mismatched, "HUE-T012");
}

#[test]
fn an_independent_child_can_be_updated_via_its_own_mutator() {
    let source = r#"
        #[invariant(Initialized(data,len))]
        struct Col<T> { len:usize, data:[T;4] }
        #[invariant(Initialized(values,used))]
        struct Other { values:[u32;2], used:usize }
        struct Free { a:Col<i32>, b:Other }
        fn write(c:&mut Col<i32>, v:i32)
            req:[(*c).len<4]
            ens:[(*c).len==old((*c).len)+1, WritesOnly((*c).data,old((*c).len)),
                 CopiedFrom((*c).data[old((*c).len)],old(v))]
        {
            (*c).data[(*c).len]=v;
            (*c).len+=1;
        }
        fn main()->i32 {
            let mut f:Free;
            f.a.len=0; f.b.used=0;
            f.b.values[0]=5; f.b.used+=1;
            write(&mut f.a,9);
            #[assert(f.a.data[0]==9 && f.b.values[0]==5 && f.b.used==1)];
            0
        }"#;
    accept(source);
    reject(&source.replace("data[0]==9", "data[0]==5"), "HUE-M009");
    reject(&source.replace("values[0]==5", "values[0]==9"), "HUE-M009");
    reject(
        &source.replace("struct Free", "#[invariant(a.len <= b.used)] struct Free"),
        "HUE-M090",
    );
}

#[test]
fn paired_store_methods_reject_wrong_rows_and_emit_direct_loads() {
    let c = accept(MAIN);
    for (from, to, code) in [
        ("store.selected = 3", "store.selected = 4", "HUE-M024"),
        ("store.remove(0)", "store.remove(3)", "HUE-M009"),
        ("store.read(2)", "store.read(3)", "HUE-M009"),
        ("entity == 33", "entity == 11", "HUE-M009"),
        ("stayed == 220", "stayed == 330", "HUE-M009"),
    ] {
        assert!(MAIN.contains(from));
        reject(&MAIN.replace(from, to), code);
    }
    let model = include_str!("../examples/paired_store/model.hue");
    let ops =
        include_str!("../examples/paired_store/ops.hue").replace("use pkg::model::Store;", "");
    let main = MAIN
        .replace("use model::Store;", "")
        .replace("use ops;", "");
    let source = format!("{model}\n{ops}\n{main}");
    accept(&source);
    for (from, to) in [
        ("{ victim } else { 0 }", "{ 0 } else { 0 }"),
        ("(*self).selected == victim", "(*self).selected == 0"),
        (
            "(*self).components.len], index);",
            "(*self).components.len], 0);",
        ),
    ] {
        assert!(source.contains(from));
        reject(&source.replace(from, to), "HUE-M009");
    }
    let artifact = native::emit(&c).unwrap();
    assert!(artifact.foreign_units.is_empty() && artifact.c_sources.is_empty());
    let code = artifact.units.join("\n");
    for unwanted in [
        "abort(",
        "malloc(",
        "memset(",
        "calloc(",
        "assert(",
        "Remapped(",
        "CopiedFrom(",
    ] {
        assert!(!code.contains(unwanted), "{unwanted} in {code}");
    }
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    for release in [false, true] {
        let ir = native::emit_cranelift(&c, release, true)
            .unwrap()
            .code
            .ir
            .unwrap();
        for name in ["::read (", "::push ("] {
            let body = ir
                .split("\n; ")
                .find(|f| f.lines().next().is_some_and(|s| s.contains(name)))
                .expect("reachable method");
            assert!(body.contains("load."), "{body}");
            for unwanted in ["brif ", "trap", " call ", "icmp "] {
                assert!(!body.contains(unwanted), "{unwanted} in {body}");
            }
        }
    }
}
