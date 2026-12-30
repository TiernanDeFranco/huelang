use hue::{Check, Session, Settings, native};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "hue-invariants-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn check(&self, source: &str) -> Check {
        let path = self.0.join("main.hue");
        fs::write(&path, source).unwrap();
        Session::one_shot().check(&path, Settings::default())
    }

    fn accept(&self, source: &str) {
        let check = self.check(source);
        assert!(
            check.diagnostics.is_empty(),
            "{source}\n{:#?}",
            check.diagnostics
        );
    }

    fn reject(&self, source: &str, code: &str) {
        let check = self.check(source);
        assert!(
            check.diagnostics.iter().any(|d| d.code == code),
            "{source}\nexpected {code}: {:#?}",
            check.diagnostics
        );
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        for file in ["main.hue", "model.hue", "ops.hue"] {
            let _ = fs::remove_file(self.0.join(file));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

const RANGE: &str = "#[invariant(lo <= hi)] struct Range { lo: usize, hi: usize }";

#[test]
fn copy_record_arguments_preserve_identity_layout_and_invariants() {
    let f = Fixture::new();
    let model = "struct R<T> { x: T }";
    f.accept(&format!(
        "{model}
        fn wrap<T: Copy>(x: T) -> R<T> {{ R {{ x: x }} }}
        fn nested(y: u8) -> u8 {{
            let z: R<R<u8>> = R {{ x: wrap(y) }};
            #[assert(size_of::<R<u8>>() == 1)];
            #[assert(size_of::<R<i32>>() == 4)];
            z.x.x
        }}"
    ));
    f.accept(&format!("{model} fn f() -> i32 {{let r=R{{x:1}};let typed:R<i32>=r;typed.x}}"));
    for (bad, code) in [
        ("fn f(r: R) {}", "HUE-T015"),
        ("fn f(r: R<i32,u8>) {}", "HUE-T015"),
        ("fn f(r: R<i32>) -> R<u8> {r}", "HUE-T004"),
        ("fn f(r: R<^i32>) {}", "HUE-T016"),
        ("fn f() { let r = R {x: true}; let wrong:R<i32>=r; }", "HUE-T004"),
    ] {
        f.reject(&format!("{model} {bad}"), code);
    }
    for bad in [
        "#[abi(C)] struct R<T> { x:T }",
        "#[align(16)] struct R<T> { x:T }",
        "struct R<T> { x:^T }",
        "struct R<i32> { x:i32 }",
    ] {
        f.reject(bad, "HUE-T016");
    }
    f.reject("#[invariant(x <= 4)] struct R<T> { x:T }", "HUE-T049");
    let deep = format!("{}i32{}", "Pair<".repeat(8), ">".repeat(8));
    f.reject(
        &format!("struct Pair<T> {{a:T,b:T}} fn f(x:{deep}) {{}}"),
        "HUE-T016",
    );
    let model = include_str!("../examples/generic_buffer/model.hue");
    for bad in [
        "fn f(b: &mut Buffer<u8>) { (*b).len = 5; }",
        "fn f<T: Copy>(b: &mut Buffer<T>) { (*b).capacity = 0; }",
        "fn f(data:[i32;4]) -> Buffer<i32> { Buffer {data:data, len:4, capacity:3} }",
        "fn f(data:[i32;4]) { let b=Buffer {data:data, len:4, capacity:3}; }",
        "fn f<T: Copy>(data:[T;4]) -> Buffer<T> { Buffer {data:data, len:0, capacity:5} }",
    ] {
        f.reject(&format!("{model} {bad}"), "HUE-M024");
    }
    f.accept(&format!(
        "{model}
        #[invariant(b.len == count)] struct Group<T> {{ b:Buffer<T>, count:usize }}
        fn use_group(g:Group<u8>) {{ #[assert(g.count <= 4)]; }}"
    ));
}

#[test]
fn separate_generic_buffer_methods_specialize_and_erase_bounds() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/generic_buffer");
    let f = Fixture::new();
    for file in ["model.hue", "ops.hue"] {
        fs::copy(path.join(file), f.0.join(file)).unwrap();
    }
    let main = include_str!("../examples/generic_buffer/main.hue");
    for (from, to) in [
        ("a.write(1, 42)", "a.write(2, 42)"),
        ("b.read(1)", "b.read(2)"),
        ("from_array(words, 4)", "from_array(words, 5)"),
    ] {
        let invalid = main.replace(from, to);
        assert_ne!(main, invalid);
        f.reject(&invalid, "HUE-M009");
    }
    let check = Session::one_shot().check(&path, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(
        check
            .reports
            .iter()
            .all(|r| r.trusted_c.is_empty() && r.allocation_assumptions.is_empty())
    );
    let c = native::emit(&check).unwrap();
    assert!(c.foreign_units.is_empty() && c.c_sources.is_empty());
    let code = c.units.join("\n");
    for unwanted in ["abort(", "malloc(", "assert(", "HUE-M024", "Fits("] {
        assert!(!code.contains(unwanted), "{unwanted} in {code}");
    }
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    for release in [false, true] {
        let ir = native::emit_cranelift(&check, release, true)
            .unwrap()
            .code
            .ir
            .unwrap();
        let readers = ir
            .split("\n; ")
            .filter(|body| {
                body.lines()
                    .next()
                    .is_some_and(|line| line.contains("::read ("))
            })
            .collect::<Vec<_>>();
        assert_eq!(readers.len(), 2, "{ir}");
        for load in ["load.i8", "load.i32"] {
            assert!(readers.iter().any(|body| body.contains(load)), "{ir}");
        }
        for reader in readers {
            for unwanted in ["brif ", "trap", " call ", "icmp "] {
                assert!(!reader.contains(unwanted), "{unwanted} in {reader}");
            }
        }
    }
}

#[test]
fn scalar_contract_control_and_independent_finite_model() {
    let f = Fixture::new();
    f.accept("struct Range { lo: usize, hi: usize }
        fn make(a: usize, b: usize) -> Range req: [a <= b] ens: [result.lo <= result.hi] { Range { hi: b, lo: a } }
        fn use_range(r: Range) req: [r.lo <= r.hi] { #[assert(r.lo <= r.hi)]; }");
    f.accept(&format!(
        "{RANGE}
        fn make(a: usize, b: usize) -> Range req: [a <= b] {{ Range {{ hi: b, lo: a }} }}
        fn use_range(r: Range) {{ #[assert(r.lo <= r.hi)]; }}
        fn round_trip(a: usize, b: usize) req: [a <= b] {{
            let r = make(a,b);
            #[assert(r.lo <= r.hi)];
            use_range(r);
        }}"
    ));
    for a in 0..4 {
        for b in 0..4 {
            for body in [
                format!("let r = Range {{ hi: {b}, lo: {a} }};"),
                format!("let mut r = Range {{ lo: 0, hi: 1 }}; r.lo = {a}; r.hi = {b};"),
            ] {
                let check = f.check(&format!("{RANGE} fn main() {{ {body} }}"));
                assert_eq!(
                    check.diagnostics.is_empty(),
                    a <= b,
                    "{body}\n{:?}",
                    check.diagnostics
                );
                if a > b {
                    let d = &check.diagnostics[0];
                    assert_eq!(d.code, "HUE-M024");
                    assert_eq!(d.status.as_deref(), Some("VIOLATION"));
                    assert!(d.message.contains("Range") && d.required[0].contains("lo <= hi"));
                    assert!(!d.related.is_empty());
                    assert!(native::emit(&check).is_err());
                }
            }
        }
    }
}

#[test]
fn unknown_is_not_a_counterexample_and_ill_typed_predicates_never_supply_facts() {
    let f = Fixture::new();
    let check = f.check(&format!(
        "{RANGE} fn bad(a: usize,b: usize) -> Range {{ Range {{lo:a,hi:b}} }}"
    ));
    let d = &check.diagnostics[0];
    assert_eq!(d.code, "HUE-M024");
    assert_eq!(d.status.as_deref(), Some("UNPROVEN"));
    assert!(!d.contradiction);
    for source in [
        "#[invariant(x < x)] struct Bad { x: i32 }",
        "#[invariant(x <= missing)] struct Bad { x: i32 }",
        "#[invariant(x <= y)] struct Bad { x: u8, y: i8 }",
        "#[invariant(x <= 256)] struct Bad { x: u8 }",
        "#[invariant(x)] struct Bad { x: bool }",
        "#[invariant(true)] struct Bad { x: usize }",
        "#[abi(C)] #[invariant(x <= 1)] struct Bad { x: u8 }",
        "fn fake(n: usize) -> bool { true } #[invariant(fake(x))] struct Bad { x: usize }",
        "contract fake(n: usize) { true } #[invariant(fake(x))] struct Bad { x: usize }",
        "contract fake(n: usize) { fake(n) } #[invariant(fake(x))] struct Bad { x: usize }",
        "contract fake(n: usize) ens: [n == 0] { } #[invariant(fake(x))] struct Bad { x: usize }",
    ] {
        f.reject(source, "HUE-T049");
    }
    f.reject(
        "contract Fits(n: usize, cap: usize) { n > cap }
        #[invariant(Fits(n, cap))] struct B { n: usize, cap: usize }
        fn bad() { let b = B {n:1,cap:2}; }",
        "HUE-M024",
    );
}

#[test]
fn restoration_is_required_before_observation_on_every_exit() {
    let f = Fixture::new();
    let prelude = format!(
        "{RANGE}
        fn observe(r: &Range) {{ #[assert((*r).lo <= (*r).hi)]; }}
        fn take_copy(r: Range) {{ #[assert(r.lo <= r.hi)]; }}
        fn get(r: &Range) -> usize {{ (*r).lo }}
        fn change(r: &mut Range, flag: bool) {{"
    );
    for body in [
        "(*r).lo = 9; observe(&*r); (*r).hi = 10;",
        "(*r).lo = 9; take_copy(*r); (*r).hi = 10;",
        "(*r).lo = 9; let copy = *r; (*r).hi = 10;",
        "(*r).lo = 9; (*r).hi = get(&*r);",
        "(*r).lo = 9; if flag { return; }; (*r).hi = 10;",
        "if flag { (*r).lo = 9; return; };",
        "let alias = &mut *r; (*alias).lo = 9; observe(&*r); (*r).hi = 10;",
        "(*r).lo = 9;",
    ] {
        f.reject(&format!("{prelude} {body} }}"), "HUE-M024");
    }
    f.accept(&format!(
        "{prelude} let other = &mut *r; (*other).lo = 9; (*r).hi = 10; observe(&*other); }}"
    ));
    f.reject(
        &format!("{prelude} let alias = &mut (*r).lo; *alias = 9; }}"),
        "HUE-M090",
    );
    f.reject(
        &format!("{prelude} let alias = ^mut (*r).lo; *alias = 9; }}"),
        "HUE-M090",
    );
    f.reject(
        &format!("{prelude} let old = (*r).lo; (*r).lo = 9; (*r).hi = old; }}"),
        "HUE-M024",
    );
}

#[test]
fn nested_mutations_recheck_all_enclosing_relationships() {
    let f = Fixture::new();
    let header = format!(
        "{RANGE}
        #[invariant(left.hi == right.lo)] struct Pair {{left:Range,right:Range}}"
    );
    f.accept(&format!(
        "{header} fn join(p: &Pair) {{
        #[assert((*p).left.lo <= (*p).left.hi)];
        #[assert((*p).left.hi == (*p).right.lo)];
        #[assert((*p).right.lo <= (*p).right.hi)];
    }}"
    ));
    for body in [
        "(*p).left.hi = 42;",
        "(*p).left = Range {lo:0,hi:8};",
        "(*p).right.lo = 0;",
    ] {
        f.reject(
            &format!("{header} fn bad(p: &mut Pair) {{ {body} }}"),
            "HUE-M024",
        );
    }
    f.reject(
        &format!("{header} fn bad(p: &mut Pair) {{ let escape = &mut (*p).right; }}"),
        "HUE-M090",
    );
}

#[test]
fn cross_file_generic_read_and_trait_mutator_erase_all_proof_work() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/record_invariants");
    let check = Session::one_shot().check(&path, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(
        check
            .reports
            .iter()
            .any(|r| r.proven_sites.iter().any(|site| site.code == "HUE-M024"))
    );
    assert!(
        check
            .reports
            .iter()
            .all(|r| r.trusted_c.is_empty() && r.allocation_assumptions.is_empty())
    );
    let c = native::emit(&check).unwrap();
    assert!(c.foreign_units.is_empty() && c.c_sources.is_empty());
    let code = c.units.join("\n");
    for unexpected in ["abort(", "malloc(", "assert(", "HUE-M024", "Fits("] {
        assert!(!code.contains(unexpected), "{unexpected} in {code}");
    }
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    for release in [false, true] {
        let ir = native::emit_cranelift(&check, release, true)
            .unwrap()
            .code
            .ir
            .unwrap();
        let reader = ir
            .split_once("; read (")
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap();
        assert!(reader.contains("load.i32"), "{reader}");
        for unexpected in ["brif ", "trap", " call ", "icmp "] {
            assert!(!reader.contains(unexpected), "{unexpected} in {reader}");
        }
    }
}

#[test]
fn optional_fallback_preserves_only_the_common_record_invariant() {
    let f = Fixture::new();
    let body = format!(
        "{RANGE} fn pick(found: Option<Range>, old: Range) -> Range {{
        let chosen = found ?? old;
        #[assert(chosen.lo <= chosen.hi)];
        chosen
    }}"
    );
    f.accept(&body);
    f.reject(
        &body.replace("chosen.lo <= chosen.hi", "chosen.lo == old.lo"),
        "HUE-M009",
    );
    f.reject(
        &body.replace("found ?? old", "found ?? Range { lo: 5, hi: 1 }"),
        "HUE-M024",
    );
    f.reject(
        &body.replace("found ?? old", "found ?? found.inner()"),
        "HUE-M006",
    );
}

#[test]
fn optional_record_promises_hold_only_after_presence() {
    let f = Fixture::new();
    let model = format!(
        "{RANGE} fn find(flag: bool) -> Option<Range> {{
        if flag {{ return None; }}
        Range {{ lo: 1, hi: 3 }}
    }}"
    );
    f.accept(&format!(
        "{model} fn read(flag: bool) {{
        let found = find(flag);
        if found == None {{ return; }}
        let r = found.inner();
        #[assert(r.lo <= r.hi)];
    }}"
    ));
    f.reject(
        &format!(
            "{model} fn bad(flag: bool) {{
        let found = find(flag); let r = found.inner();
    }}"
        ),
        "HUE-M006",
    );
}

#[test]
fn dense_remove_preserves_sparse_lookup_and_rejects_wrong_rows() {
    let f = Fixture::new();
    let source = include_str!("../examples/component_store/main.hue");
    f.accept(source);
    for (from, to) in [
        ("player: 1,", "player: 2,"),
        ("Components { len: 2,", "Components { len: 1,"),
        ("(*s).player = 0;", "(*s).player = 1;"),
        ("(*s).components.len = 1;", "(*s).components.len = 2;"),
    ] {
        let bad = source.replace(from, to);
        assert_ne!(source, bad);
        f.reject(&bad, "HUE-M024");
    }
    f.reject(
        &source.replace("data: [11, 7]", "data: [7, 11]"),
        "HUE-M009",
    );
}

#[test]
fn type_facts_do_not_certify_uninitialized_raw_or_foreign_storage() {
    let f = Fixture::new();
    f.reject(
        &format!("{RANGE} fn bad() {{ let mut r: Range; let copy = r; }}"),
        "HUE-M002",
    );
    f.reject(
        &format!(
            "{RANGE} fn bad() {{ let mut r = Range {{lo:1,hi:2}};
        let alias = &mut r; *alias = Range {{lo:9,hi:0}}; }}"
        ),
        "HUE-M024",
    );
    f.reject(
        &format!(
            "{RANGE} fn bad() {{ let mut r: Range;
        init(^mut r, Range {{lo:9,hi:0}}); }}"
        ),
        "HUE-M024",
    );
    f.reject(
        &format!("{RANGE} ffi {{ #[trust(scalar_noalloc)] fn from_c() -> Range; }}"),
        "HUE-F002",
    );
    f.accept(&format!(
        "{RANGE} fn reset(r: &mut Range, a: usize, b: usize) req: [a <= b] {{
        (*r).lo = a; (*r).hi = b;
        #[assert((*r).lo <= (*r).hi)];
    }}"
    ));
}

#[test]
fn separate_impl_does_not_bypass_field_visibility() {
    let f = Fixture::new();
    fs::write(
        f.0.join("model.hue"),
        "#[invariant(lo <= hi)] pub struct Range { lo: usize, pub hi: usize }",
    )
    .unwrap();
    let check = f.check(
        "use model::Range;
        trait Peek { fn read(self: &Self) -> usize; }
        impl Peek for Range { fn read(self: &Range) -> usize { (*self).lo } }",
    );
    assert!(
        check
            .diagnostics
            .iter()
            .any(|d| d.message.contains("private")),
        "{:?}",
        check.diagnostics
    );
}

#[test]
fn signed_invariants_accept_exact_minimums_and_reject_out_of_range_literals() {
    let f = Fixture::new();
    f.accept(r#"#[invariant(x>=-128 && x<=-1)] struct R {x:i8}
        fn read(r:&R)->i8 { #[assert(r.x<0)]; r.x }
        fn main()->i32{let r=R{x:-128}; if read(&r)==-128{0}else{1}}"#);
    f.accept(r#"#[invariant(x>=-9223372036854775808 && x<=-1)] struct R {x:i64}
        fn main()->i32{let r=R{x:-9223372036854775808};if r.x<0{0}else{1}}"#);
    f.reject("#[invariant(x>=-129)] struct R{x:i8}", "HUE-T049");
    f.reject("#[invariant(x>=-1)] struct R{x:u8}", "HUE-T049");
    f.reject("#[invariant(x<=-9223372036854775809)] struct R{x:i64}", "HUE-T049");
    f.reject("#[invariant(x<=-1)] struct R{x:i8} fn main()->i32{let r=R{x:0};0}", "HUE-M024");
    f.reject("#[invariant(x<=-1)] struct R{x:i8} fn set(r:&mut R){(*r).x=0;}", "HUE-M024");
}

