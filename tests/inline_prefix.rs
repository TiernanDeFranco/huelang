use hue::{Check, Session, Settings, native};
use std::path::{Path, PathBuf};

const BUFFER: &str = "#[invariant(Initialized(data, len))] struct B { data: [i32; 4], len: usize }";
const MAIN: &str = include_str!("../examples/inline_buffer/main.hue");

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

#[test]
fn a_checked_successor_uses_strict_order_of_the_evaluated_values_only() {
    for sum in ["a+1", "1+a"] {
        for ty in ["usize", "i32"] {
            accept(&format!(
                "fn next(a:{ty}, b:{ty}) -> {ty} req:[a<b] ens:[result<=b] {{ {sum} }}"
            ));
        }
    }
    for (guard, expr) in [("a<b", "a+2"), ("a<=b", "a+1")] {
        reject(
            &format!("fn f(a:usize, b:usize) req:[{guard}, a<=100] {{#[assert({expr}<=b)];}}"),
            "HUE-M009",
        );
    }
    reject(
        "fn f(a:usize,b:usize) req:[a<b] {let mut lim=b;let v=a+1;lim=a;#[assert(v<=lim)];}",
        "HUE-M009",
    );
    reject("fn f(a:usize,b:usize) req:[a<=b] {let v=a+1;}", "HUE-M007");
}

#[test]
fn only_a_direct_inline_array_and_unsigned_length_define_a_prefix() {
    for bad in [
        "Initialized(data)",
        "Initialized(data,len,len)",
        "Initialized(data, len+0)",
        "Initialized(data, missing)",
        "Initialized(len, len)",
        "Initialized(data, data)",
        "Initialized(data, len) && len <= 4",
        "Initialized(data, len)] #invariant[Initialized(data, len)",
    ] {
        reject(&BUFFER.replace("Initialized(data, len)", bad), "HUE-T049");
    }
    for bad in [
        BUFFER.replace("usize", "i32"),
        BUFFER.replace("[i32; 4]", "i32"),
        BUFFER.replace("len: usize", "len: usize, tag: bool"),
        format!("#[abi(C)] {BUFFER}"),
        format!("{BUFFER} struct Outer {{ b:B }} struct Deeper {{ outer: Outer }}"),
        format!("{BUFFER} struct Outer {{ b:[B;2] }}"),
    ] {
        reject(&bad, "HUE-T049");
    }
    accept(&format!(
        "{BUFFER} struct Outer {{ b:B }} fn init() {{ let mut outer:Outer; outer.b.len=0; }}"
    ));
    accept(
        "#[invariant(Initialized(items, used))] struct Stack<T> { used:usize, items:[T;9] }
        fn read(s:&Stack<u8>, i:usize) -> u8 req:[i<(*s).used] {
            #[assert((*s).items.len()==9)]; #[assert((*s).used<=9)]; (*s).items[i]
        }",
    );
}

#[test]
fn construction_requires_an_empty_prefix_and_uninterrupted_metadata() {
    reject(
        &format!("{BUFFER} fn f() {{#{{let mut b:B; b.len=0;}}}}"),
        "HUE-T049",
    );
    let model = include_str!("../examples/inline_buffer/model.hue");
    for (body, code) in [
        ("", "HUE-M002"),
        ("return;", "HUE-M002"),
        ("b.len=1; b.capacity=4;", "HUE-M002"),
        ("b.len=0; b.len=0; b.capacity=4;", "HUE-M002"),
        ("b.len=0; observe(&b); b.capacity=4;", "HUE-M002"),
        ("b.len=0; if flag {return;} b.capacity=4;", "HUE-M002"),
        ("b.len=0; b.capacity=5;", "HUE-M024"),
        ("b.len=0; b.capacity=0; b.data[0]=1; b.len+=1;", "HUE-M024"),
    ] {
        reject(
            &format!(
                "{model} fn observe(b:&Buffer<i32>){{}} fn f(flag:bool){{let mut b: Buffer<i32>; {body} }}"
            ),
            code,
        );
    }
    reject(
        &format!("{BUFFER} fn f() {{let x = B {{data:[1,2,3,4], len:0}};}}"),
        "HUE-T049",
    );
    accept(&format!(
        "{model} fn f(n:usize) req:[n<=4] {{let mut b:Buffer<i32>; b.capacity=n; b.len=0; #[assert(b.len<=b.capacity)];}}"
    ));
}

#[test]
fn definite_growth_and_an_unknown_frontier_have_distinct_diagnostics() {
    for (body, status) in [
        ("fn f(){let mut b:B; b.len=1;}", "VIOLATION"),
        ("fn f(n:usize){let mut b:B; b.len=n;}", "UNPROVEN"),
        ("fn f() {let mut b:B; b.len=0; b.len+=1;}", "VIOLATION"),
        ("fn f(b:&mut B, next:usize) {(*b).len=next;}", "UNPROVEN"),
        (
            "fn f() {let mut b:B; b.len=0; let p=^mut b.data[0];}",
            "VIOLATION",
        ),
    ] {
        let c = check(&format!("{BUFFER} {body}"));
        let d = c.diagnostics.iter().find(|d| d.code == "HUE-M002").unwrap();
        assert_eq!(d.status.as_deref(), Some(status), "{d:#?}");
        assert!(
            d.related
                .iter()
                .any(|site| site.message.contains("prefix declared")),
            "{d:#?}"
        );
    }
}

#[test]
fn appending_requires_the_next_complete_slot_on_the_same_live_root() {
    for (body, code) in [
        ("b.len=1;", "HUE-M002"),
        ("b.len+=1;", "HUE-M002"),
        ("b.data[0]=1; b.len+=2;", "HUE-M002"),
        ("b.data[1]=1; b.len+=1;", "HUE-M002"),
        ("b.data[0]=1; c.len+=1;", "HUE-M002"),
        ("b.data[0]=b.data[0]; b.len+=1;", "HUE-M002"),
        ("b.data[0]=1; observe(&b); b.len+=1;", "HUE-M002"),
        ("b.data[0]=1; if flag {return;} b.len+=1;", "HUE-M002"),
        ("b.data[0]=side(&mut c); b.len+=1;", "HUE-M002"),
        ("b.data[0]=1; b.len+=1; b.data[0]=2; b.len+=1;", "HUE-M002"),
        ("let p=&mut b; (*p).len=2;", "HUE-M002"),
        (
            "b.data[0]=1; b.len+=1; b.len=0; let x=b.data[0];",
            "HUE-M002",
        ),
        ("let x=b.data[0];", "HUE-M002"),
        ("let v:&[i32]=b.data[0..4];", "HUE-M001"),
        ("let v:&mut [i32]=b.data[0..1];", "HUE-M001"),
    ] {
        reject(
            &format!(
                "{BUFFER} fn observe(b:&B){{}} fn side(b:&mut B)->i32{{0}}
            fn run(flag:bool){{let mut b:B; b.len=0; let mut c:B; c.len=0; {body} }}"
            ),
            code,
        );
    }
    reject(
        &format!("{BUFFER} fn f(b:&mut B){{(*b).data[(*b).len]=1; (*b).len+=1;}}"),
        "HUE-M001",
    );
    accept(&format!(
        "{BUFFER} fn f(b:&mut B) req:[(*b).len<4] {{
        let i=(*b).len; (*b).data[i]=1; (*b).len+=1; let x=(*b).data[i];
    }}"
    ));
    accept(&format!(
        "{BUFFER} fn f() -> i32 {{
        let mut b:B; b.len=0;
        let alias=&mut b; (*alias).data[0]=9; b.len+=1;
        b.data[0]=4;
        let live:&mut [i32]=b.data[0..1]; (*alias).len=0;
        live[0]=3; live[0]
    }}"
    ));
}

#[test]
fn finite_model_checks_publication_aliases_and_every_next_slot() {
    // Judge the generated programs from integer lengths and backing
    // identities alone. Even a physically valid store can publish a gap.
    for length in 0..=4 {
        let mut source = format!("{BUFFER} fn run(){{ let mut a:B; a.len=0; let mut b:B; b.len=0;");
        for n in 0..length {
            source.push_str(&format!("a.data[{n}]=7; a.len+=1;"));
        }
        source.push_str("let alias=&mut a;");
        for index in 0..=4 {
            for (target, same) in [("a", true), ("(*alias)", true), ("b", false)] {
                let body = format!("{source} a.data[{index}]=9; {target}.len+=1; }}");
                let c = check(&body);
                let valid = same && index == length && length < 4;
                assert_eq!(
                    c.diagnostics.is_empty(),
                    valid,
                    "{body}\n{:#?}",
                    c.diagnostics
                );
                if !valid {
                    assert!(
                        c.diagnostics
                            .iter()
                            .any(|d| matches!(d.code.as_str(), "HUE-M001" | "HUE-M002")),
                        "{body}\n{:#?}",
                        c.diagnostics
                    );
                }
            }
        }
        for index in 0..=4 {
            let body = format!("{source} let item=(*alias).data[{index}]; }}");
            if index < length {
                accept(&body);
            } else {
                reject(&body, "HUE-M002");
            }
        }
    }
}

#[test]
fn whole_values_opaque_aliases_and_generic_erasure_do_not_certify_the_tail() {
    reject(
        &format!(
            r#"{BUFFER} fn read(i:usize) {{
        let mut b:B; b.len=0;
        #[unchecked(bounds, reason="External lane")] let lane=b.data[i];
    }}"#
        ),
        "HUE-T012",
    );
    for (body, code) in [
        ("let c=b;", "HUE-T049"),
        ("let arr=b.data;", "HUE-M090"),
        ("let ptr=&b.data;", "HUE-M090"),
        ("let raw=^mut b;", "HUE-M090"),
        ("let raw=^b.data;", "HUE-M090"),
        ("let r=&mut b.len; *r=4;", "HUE-M090"),
        ("let p=^mut b.len;", "HUE-M090"),
        ("#[assert(Initialized(&b,1))];", "HUE-M009"),
        ("#[assert(Readable(&b,1))];", "HUE-M009"),
        (
            "b.data[0]=1; b.len+=1; let p=&b.data[0]; #[assert(Initialized(p,2))];",
            "HUE-M009",
        ),
        ("let copy=identity(b);", "HUE-T015"),
        ("b.data=[1,2,3,4];", "HUE-M090"),
    ] {
        reject(
            &format!(
                "{BUFFER} fn identity<T: Copy>(x:T)->T{{x}} fn f(){{let mut b:B; b.len=0; {body} }}"
            ),
            code,
        );
    }
    for bad in ["fn f(b:B){}", "fn f(b:^B){}", "fn f(b:&B)->B{*b}"] {
        reject(&format!("{BUFFER} {bad}"), "HUE-M090");
    }
    reject(&format!("{BUFFER} fn wrap(pair:(B, i32)){{}}"), "HUE-T016");
    for ty in ["B", "&B", "^B"] {
        reject(
            &format!("{BUFFER} ffi export fn inspect(b:{ty})->i32{{0}}"),
            "HUE-F002",
        );
    }
}

#[test]
fn dense_removal_requires_a_live_element_even_with_spare_capacity() {
    let model = "#[target(freestanding)]
        use std::collections::buffer::swap_remove;
        #[invariant(Initialized(data, n))] struct Rows { data:[u8;4], n:usize }";
    for (range, index, code) in [("r.n", "1", "HUE-M009"), ("4", "0", "HUE-M001")] {
        reject(
            &format!(
                "{model} fn f() {{let mut r:Rows; r.n=0;
            r.data[0]=7; r.n+=1; swap_remove(r.data[0..{range}],{index}); }}"
            ),
            code,
        );
    }
    reject(
        &format!(
            "{model} fn f() {{let mut r:Rows; r.n=0;
        swap_remove(r.data[0..r.n],0); }}"
        ),
        "HUE-M009",
    );
    accept(&format!(
        "{model} fn f(r:&mut Rows, i:usize) -> u8 req:[i<(*r).n] {{
        let out=swap_remove((*r).data[0..(*r).n],i); (*r).n-=1; out }}"
    ));
}

#[test]
fn separate_buffer_impl_has_no_guard_or_tail_clear() {
    let c = accept(MAIN);
    for (from, to) in [
        ("words.read(1)", "words.read(2)"),
        ("words.truncate(1)", "words.truncate(3)"),
        ("words.remove(0)", "words.remove(2)"),
        ("rows.capacity = 3", "rows.capacity = 0"),
    ] {
        assert!(MAIN.contains(from));
        reject(&MAIN.replace(from, to), "HUE-M009");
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
        "Initialized(",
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
        let before_first_call = ir.split_once("iconst.i32 17").expect("first push input in fixture").0;
        // The first push may be inlined in release. Count constructor stores
        // before its argument is evaluated, not before an unrelated later call.
        assert!(
            before_first_call
                .lines()
                .filter(|l| l.contains("store"))
                .count()
                <= 2,
            "{before_first_call}"
        );
        for unused in ["; try_push (", "; take (", "; get (", "; replace ("] {
            assert!(
                !ir.contains(unused),
                "unused buffer operation {unused} in {ir}"
            );
        }
        for (method, count) in [("::read (", 2), ("::push (", 2), ("swap_remove (", 1)] {
            let bodies: Vec<_> = ir
                .split("\n; ")
                .filter(|f| f.lines().next().is_some_and(|line| line.contains(method)))
                .collect();
            assert_eq!(bodies.len(), count, "{ir}");
            for body in bodies {
                assert!(body.contains("load."), "{body}");
                for unwanted in ["brif ", "trap", " call ", "icmp "] {
                    assert!(!body.contains(unwanted), "{unwanted} in {body}");
                }
            }
        }
    }
}
