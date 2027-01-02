use hue::{Session, Settings, VerificationStatus, native};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "hue-proof-contract-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, source: &str) {
        fs::write(self.0.join(name), source).unwrap();
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        for name in ["main.hue", "facts.hue"] {
            let _ = fs::remove_file(self.0.join(name));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

#[test]
fn composed_contracts_check_generic_views_and_resolve_in_the_defining_module() {
    let project = Project::new();
    project.write(
        "facts.hue",
        r"
fn below(a: usize, b: usize) -> bool { a < b }
spec fn Length<T>(a: &[T]) -> usize = a.len();
pub contract InBounds<T>(a: &[T], i: usize) { below(i, Length(a)) }
pub contract Good<T>(a: &[T], i: usize) { InBounds(a, i) && Readable(a, i) }
",
    );
    project.write(
        "main.hue",
        r"
use facts::Good;
fn below(a: usize, b: usize) -> bool { false }
fn checked<T: Copy>(a: &[T], i: usize) -> T
    req: [Good(a, i), Initialized(a, i)]
{
    a[i]
}
fn run() -> i32 {
    let a = [12, 23];
    inspect(true, &a);
    checked(&a, 1)
}
fn inspect<T: Copy>(value: T, a: &[i32; 2])
    req: [Good(&*a, 1)]
{}
",
    );
    let check = Session::default().check(&project.0.join("main.hue"), Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(
        check
            .summaries
            .iter()
            .all(|summary| summary.status == VerificationStatus::Verified)
    );
}

#[test]
fn block_predicates_compose_over_an_inventory() {
    let project = Project::new();
    let source = include_str!("../examples/valid/inventory_contracts.hue");
    let entry = project.0.join("main.hue");
    let settings = Settings::default();
    let mut session = Session::default();
    project.write("main.hue", source);
    let checked = session.check(&entry, settings);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);

    for invalid in [
        source.replace("count: 99", "count: 100"),
        source.replace("limit: 2", "limit: 1"),
    ] {
        project.write("main.hue", &invalid);
        let checked = session.check(&entry, settings);
        assert_eq!(checked.diagnostics.len(), 1, "{:#?}", checked.diagnostics);
        assert_eq!(checked.diagnostics[0].code, "HUE-M009");
        assert_eq!(checked.diagnostics[0].status.as_deref(), Some("VIOLATION"));
    }
}

#[test]
fn old_checks_pre_state_and_range_invariants_are_rechecked() {
    let project = Project::new();
    let source = r"
contract IsSix(x: i32) { x == 6 }
fn bump(x: &mut i32)
    req: [*x == 5]
    ens: [*x == old(*x) + 1, IsSix(*x)]
{
    *x = 6;
}
fn copy_entry(mut x: i32) -> i32
    ens: [result == old(x)]
{
    let entry = x;
    x = 15;
    entry
}
fn count() -> usize
    ens: [result == 3]
{
    let mut sum: usize = 0;
    for i in 0..3 inv: [sum == i, i <= 3] {
        sum += 1;
    }
    sum
}
";
    let entry = project.0.join("main.hue");
    let settings = Settings::default();
    let mut session = Session::default();
    project.write("main.hue", source);
    let result = session.check(&entry, settings);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    for (changed, failed) in [
        (source.replace("old(*x) + 1", "old(*x)"), "*x == old(*x)"),
        (source.replace("sum == i", "sum == 0"), "sum == 0"),
    ] {
        project.write("main.hue", &changed);
        let result = session.check(&entry, settings);
        assert_eq!(result.diagnostics.len(), 1, "{:#?}", result.diagnostics);
        let error = &result.diagnostics[0];
        assert_eq!(error.code, "HUE-M009");
        assert_eq!(&changed[error.span.start..error.span.end], failed);
    }
}

#[test]
fn named_contracts_never_create_memory_permissions_or_hide_bad_definitions() {
    let project = Project::new();
    let entry = project.0.join("main.hue");
    let mut session = Session::default();
    for (source, code) in [
        (
            "contract Pretend(p: ^i32) { true } fn bad(p: ^i32) -> i32 req: [Pretend(p)] { *p }",
            "HUE-M021",
        ),
        (
            "fn bad(p: ^mut i32) req: [Writable(p, 1)] { *p = 2; }",
            "HUE-M021",
        ),
        ("contract Hidden() { missing }", "HUE-T002"),
        ("contract Loop() { Loop() }", "HUE-T020"),
        ("contract Bad(p: &mut i32) { *p = 1; true }", "HUE-T012"),
        ("fn bad(p: i32) req: [p == old(p)] {}", "HUE-T012"),
        (
            "contract OnlyProof() { true } fn runtime() -> bool { OnlyProof() }",
            "HUE-T002",
        ),
    ] {
        project.write("main.hue", source);
        let result = session.check(&entry, Settings::default());
        assert!(
            result.diagnostics.iter().any(|error| error.code == code),
            "{source}: {:#?}",
            result.diagnostics
        );
    }
}

#[test]
fn changing_an_imported_predicate_rechecks_only_affected_proofs() {
    let project = Project::new();
    project.write(
        "main.hue",
        r"
use facts::Positive;
fn user() { #[assert(Positive(1))] }
fn unchanged() -> i32 { 7 }
",
    );
    let entry = project.0.join("main.hue");
    let settings = Settings::default();
    let mut session = Session::default();
    project.write("facts.hue", "pub contract Positive(n: i32) { n > 0 }\n");
    assert!(session.check(&entry, settings).diagnostics.is_empty());
    assert_eq!(session.check(&entry, settings).cache.misses, 0);
    project.write("facts.hue", "pub contract Positive(n: i32) { n > 2 }\n");
    let edited = session.check(&entry, settings);
    let clean = Session::default().check(&entry, settings);
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert_eq!(edited.summaries, clean.summaries);
    assert_eq!((edited.cache.hits, edited.cache.misses), (1, 1));
    let error = &edited.diagnostics[0];
    assert_eq!(error.code, "HUE-M009");
    assert_eq!(
        edited.sources.location(error.span)["source_line"],
        "fn user() { #[assert(Positive(1))] }"
    );
}

#[test]
fn verified_contracts_compose_symbolic_order_and_erase_from_native_code() {
    let project = Project::new();
    project.write(
        "main.hue",
        r#"
spec fn Observe(n: i32) -> i32 = n;
contract Ordered(a: i32, b: i32) { Observe(a) <= Observe(b) }
contract Bridge(a: i32, b: i32, c: i32)
    req: [Ordered(a, b), Ordered(b, c)]
    ens: [Ordered(a, c)]
{
    #[assert(a <= c)];
}
contract Forward(a: i32, b: i32, c: i32)
    req: [Ordered(a, b), Ordered(b, c)]
    ens: [Ordered(a, c)]
{
    Bridge(a, b, c);
}
fn ordered(a: i32, b: i32, c: i32, d: i32) -> bool
    req: [Ordered(a, b), Ordered(b, c), Ordered(c, d)]
{
    #[assert(Forward(a, b, c))];
    #[assert(a <= d)];
    if a <= d { true } else { false }
}
fn main() -> i32 {
    let scale = #{ 1 + 2 };
    if ordered(1, 2, 3, 4) && scale == 3 { 0 } else { 1 }
}
"#,
    );
    let entry = project.0.join("main.hue");
    let checked = Session::one_shot().check(&entry, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let report = &checked.reports[2];
    assert!(
        report
            .proven_sites
            .iter()
            .any(|proof| proof.code == "HUE-M098")
    );
    assert!(checked.proven_branches(2).iter().any(|branch| branch.taken));
    let emitted = native::emit(&checked).unwrap();
    assert_eq!(emitted.functions, 2);
    assert!(!emitted.header.contains("hue_f0("));
    assert!(!emitted.header.contains("hue_f1("));
    let source = fs::read_to_string(&entry).unwrap();
    project.write("main.hue", &source.replace("#[assert(Forward(a, b, c))];", ""));
    let unproven = Session::one_shot().check(&entry, Settings::default());
    assert!(
        unproven
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M009")
    );
}

#[test]
fn proofs_require_verified_guarantees_and_live_caller_facts() {
    let project = Project::new();
    let entry = project.0.join("main.hue");
    for (source, code) in [
        (
            "contract Incorrect(n: i32) req: [n == 1] ens: [n == 2] {}",
            "HUE-M009",
        ),
        (
            "contract Cyclic(n: i32) ens: [n == 0] { Cyclic(n); }",
            "HUE-M098",
        ),
        (
            "contract A(n: i32) ens: [n > 0] { B(n); } contract B(n: i32) ens: [n > 0] { A(n); }",
            "HUE-M098",
        ),
        (
            "contract No(n: i32) req: [n > 0] ens: [n > 0] {} fn f() { #[assert(No(0))]; }",
            "HUE-M009",
        ),
        (
            "contract Impure(p: &i32) ens: [*p == 0] { let n = @1; }",
            "HUE-T012",
        ),
        (
            "spec fn SideEffect(p: &mut i32) -> i32 = { *p = 1; *p };",
            "HUE-T012",
        ),
        (
            "spec fn Model(n: i32) -> i32 = n; fn bad() -> i32 { #Model(1) }",
            "HUE-T002",
        ),
        (
            "spec fn Divide(n: i32) -> i32 = 8 / n; fn bad() { #[assert(Divide(0) == 0)]; }",
            "HUE-M007",
        ),
        (
            "contract Positive(n: i32) req: [n > 0] ens: [n > 0] {} fn runtime(n: i32) -> i32 req: [n > 0] { #[assert(Positive(n))]; n } fn staged() -> i32 { #runtime(1) }",
            "HUE-C002",
        ),
        (
            r#"trait RuntimeMeasure { fn len(&mut self) -> i32; }
            struct Counter { value: i32 }
            impl RuntimeMeasure for Counter {
                fn len(&mut self) -> i32 { (*self).value = 1; 1 }
            }
            contract Keep(n: i32) ens: [n == n] {}
            fn bad() -> i32 {
                let mut count = Counter { value: 0 };
                #[assert(Keep((&mut count).len()))];
                count.value
            }"#,
            "HUE-T012",
        ),
        (
            r#"contract Small(x: &i32) req: [*x <= 9] ens: [*x <= 9] { #[assert(*x <= 9)]; }
           fn f() { let mut a = 1; let out = &mut a; let input = &a;
                    #[assert(Small(input))]; *out = 10; #[assert(*input <= 9)]; }"#,
            "HUE-M009",
        ),
    ] {
        project.write("main.hue", source);
        let check = Session::one_shot().check(&entry, Settings::default());
        assert!(
            check.diagnostics.iter().any(|error| error.code == code),
            "{source}\n{:#?}",
            check.diagnostics
        );
    }
}

#[test]
fn repeated_arithmetic_uses_value_identity_and_never_the_storage_address() {
    let project = Project::new();
    let entry = project.0.join("main.hue");
    let check_source = |source: &str| {
        project.write("main.hue", source);
        Session::one_shot().check(&entry, Settings::default())
    };
    let exact = check_source(include_str!("../examples/valid/trait_models.hue"));
    assert!(exact.diagnostics.is_empty(), "{:#?}", exact.diagnostics);
    let changed = check_source(
        r#"
struct Counter { value: u32 }
fn old_remaining(count: &mut Counter, new: u32) -> u32
    req: [(*count).value <= 99, new <= 99]
    ens: [result == 99 - (*count).value]
{
    let remaining = 99 - (*count).value;
    let alias = &mut (*count).value;
    *alias = new;
    remaining
}
"#,
    );
    assert_eq!(changed.diagnostics.len(), 1, "{:#?}", changed.diagnostics);
    assert_eq!(changed.diagnostics[0].code, "HUE-M009");
    assert!(changed.diagnostics[0].message.contains("Postcondition"));
}

#[test]
fn guarded_arithmetic_reuses_only_checked_value_identities() {
    let project = Project::new();
    let entry = project.0.join("main.hue");
    let source = r#"
fn issue(x: u32) -> Option<u32>
    ens: [result == None || (x < 4294967295 && result.inner() == x + 1)]
{
    if x == 4294967295 { return None; }
    x + 1
}
"#;
    let mut session = Session::default();
    for good in [
        source.to_owned(),
        source.replace("result.inner() == x + 1", "x + 1 == result.inner()"),
    ] {
        project.write("main.hue", &good);
        let checked = session.check(&entry, Settings::default());
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        assert_eq!(session.check(&entry, Settings::default()).cache.misses, 0);
    }
    for (fault, code) in [
        (source.replace("    x + 1\n", "    x + 0\n"), "HUE-M009"),
        (
            source.replace("if x == 4294967295 { return None; }", ""),
            "HUE-M007",
        ),
        (source.replace("return None;", "return 0;"), "HUE-M009"),
        (
            r#"
struct Counter { count: u32 }
fn stale(p: &mut Counter, replacement: u32) -> Option<u32>
    req: [(*p).count < 100, replacement < 100]
    ens: [result == None || result.inner() == (*p).count + 1]
{
    let saved = (*p).count + 1;
    let alias = &mut (*p).count;
    *alias = replacement;
    saved
}
"#
            .to_owned(),
            "HUE-M009",
        ),
    ] {
        project.write("main.hue", &fault);
        let edited = session.check(&entry, Settings::default());
        let clean = Session::one_shot().check(&entry, Settings::default());
        assert_eq!(edited.diagnostics, clean.diagnostics);
        assert!(
            edited.diagnostics.iter().any(|d| d.code == code),
            "{fault}\n{:#?}",
            edited.diagnostics
        );
    }
}

#[test]
fn present_arithmetic_follows_the_original_value_and_option_only() {
    let project = Project::new();
    let entry = project.0.join("main.hue");
    let check = |source: &str| {
        project.write("main.hue", source);
        Session::one_shot().check(&entry, Settings::default())
    };
    let direct = r#"use std::collections::sparse::next_generation;

fn exercise(last: u32) -> bool {
    let next = next_generation(last);
    if next == None { return false; }
    let issued = next.inner();
    #[assert(issued == last + 1)];
    true
}
fn main() -> i32 { 0 }
"#;
    let snapshot = r#"use std::collections::sparse::next_generation;
struct Counter { x: u32 }
fn saved(p: &mut Counter, replacement: u32) -> bool
    req: [replacement < 100]
{
    let old_value = (*p).x;
    let issued = next_generation(old_value);
    let alias = &mut (*p).x;
    *alias = replacement;
    let copy = issued;
    if copy == None { return false; }
    let current = copy.inner();
    #[assert(current == old_value + 1)];
    true
}
fn main() -> i32 { 0 }"#;
    let arithmetic = r#"fn previous(x: u32) -> Option<u32>
    ens: [result == None || x - 2 == result.inner()]
{
    if x < 2 { return None; }
    x - 2
}

fn plus(a: u32, b: u32) -> Option<u32>
    req: [a < 100, b < 100]
    ens: [result == None || result.inner() == a + b]
{
    if a == 0 { return None; }
    a + b
}

fn caller(x: u32, y: u32) -> bool
    req: [y < 100]
{
    let issued = previous(x);
    let saved = issued;
    if saved == None { return false; }
    let n = saved.inner();
    #[assert(x >= 2)];
    #[assert(n == x - 2)];
    if n >= 100 { return false; }
    let sum = plus(n, y);
    if sum == None { return false; }
    #[assert(sum.inner() == n + y)];
    true
}
fn main() -> i32 { 0 }
"#;
    for source in [direct, snapshot, arithmetic] {
        let report = check(source);
        assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
        assert!(report.summaries.iter().all(|s| s.independently_verified()));
    }
    for (fault, code) in [
        (
            direct.replace(
                "if next == None",
                "#[assert(last < 4294967295)]; if next == None",
            ),
            "HUE-M009",
        ),
        (
            direct.replace("return false;", "#[assert(last < 4294967295)]; return false;"),
            "HUE-M009",
        ),
        (
            direct.replace(
                "if next == None { return false; }",
                "let overflow = last + 1; if next == None { return false; }",
            ),
            "HUE-M007",
        ),
        (snapshot.replace("old_value + 1", "(*p).x + 1"), "HUE-M009"),
        (
            snapshot.replace(
                "let copy = issued;",
                "let copy = next_generation(replacement);",
            ),
            "HUE-M007",
        ),
        (arithmetic.replace("x >= 2", "x >= 3"), "HUE-M009"),
        (
            arithmetic.replace("sum.inner() == n + y", "sum.inner() == n + n"),
            "HUE-M009",
        ),
    ] {
        let bad = check(&fault);
        assert!(
            bad.diagnostics.iter().any(|d| d.code == code),
            "{fault}\\n{:#?}",
            bad.diagnostics
        );
    }
}

#[test]
fn present_arithmetic_rechecks_the_guard_and_exact_offset_across_modules() {
    let project = Project::new();
    let entry = project.0.join("main.hue");
    let source = r#"pub fn issue(last: u32) -> Option<u32>
    ens: [result == None || result.inner() == last + 1]
{
    if last > 100 { return None; }
    last + 1
}
"#;
    let caller = r#"use facts::issue;

fn exercise(last: u32) -> bool
    req: [last <= 100]
{
    let issued = issue(last);
    let copy = issued;
    if copy == None { return false; }
    #[assert(copy.inner() == last + 1)];
    true
}

fn main() -> i32 { 0 }
"#;
    project.write("main.hue", caller);
    let mut session = Session::default();
    let check = |session: &mut Session, facts: &str| {
        project.write("facts.hue", facts);
        session.check(&entry, Settings::default())
    };
    for fault in [
        source.replace("last + 1", "last + 2"),
        source.replace("result.inner() == last + 1", "result.inner() > last"),
        source
            .replace(
                "result.inner() == last + 1",
                "last == 0 || result.inner() == last + 1",
            )
            .replace("if last > 100", "if last == 0 { return 0; } if last > 100"),
    ] {
        let good = check(&mut session, source);
        assert!(good.diagnostics.is_empty(), "{:#?}", good.diagnostics);
        assert_eq!(check(&mut session, source).cache.misses, 0);
        let changed = check(&mut session, &fault);
        let clean = Session::one_shot().check(&entry, Settings::default());
        assert_eq!(changed.diagnostics, clean.diagnostics);
        assert_eq!(changed.diagnostics.len(), 1, "{:#?}", changed.diagnostics);
        assert_eq!(changed.diagnostics[0].code, "HUE-M009");
        assert!(changed.diagnostics[0].message.contains("assertion"));
        assert!(changed.cache.misses >= 2);
    }
}

#[test]
fn changed_named_guarantee_invalidates_a_cross_module_application() {
    let project = Project::new();
    project.write(
        "main.hue",
        r#"
use facts::Bridge;
fn f(a: i32, b: i32, c: i32, d: i32) req: [a <= b, b <= c, c <= d] {
    #[assert(Bridge(a, b, c))];
    #[assert(a <= d)];
}
fn unrelated() -> i32 { 7 }
"#,
    );
    let source =
        "pub contract Bridge(a: i32, b: i32, c: i32) req: [a <= b, b <= c] ens: [a <= c] {}";
    project.write("facts.hue", source);
    let entry = project.0.join("main.hue");
    let settings = Settings::default();
    let mut session = Session::default();
    let initial = session.check(&entry, settings);
    assert!(initial.diagnostics.is_empty(), "{:#?}", initial.diagnostics);
    assert_eq!(session.check(&entry, settings).cache.misses, 0);
    project.write(
        "facts.hue",
        &source.replace("ens: [a <= c]", "ens: [b <= c]"),
    );
    let edited = session.check(&entry, settings);
    let clean = Session::one_shot().check(&entry, settings);
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert_eq!((edited.cache.hits, edited.cache.misses), (1, 2));
    assert_eq!(edited.diagnostics[0].code, "HUE-M009");
}

#[test]
fn contract_obligations_on_calls_returns_and_continue_edges() {
    let source = r#"
        fn pick(items: &[i32], i: usize) -> i32
            req: [i < items.len()]
            ens: [result == items[i]]
        { items[i] }

        fn use_pick(items: &[i32], i: usize) -> i32 {
            if i < items.len() { return pick(items, i); }
            0
        }

        fn count() {
            let mut i: usize = 0;
            while i < 2 inv: [i <= 2] {
                i += 1;
                continue;
            }
            #[assert(i == 2)];
        }
    "#;
    let project = Project::new();
    for (input, expected) in [
        (source.to_owned(), None),
        (
            source.replace(
                "if i < items.len() { return pick(items, i); }",
                "return pick(items, i);",
            ),
            Some("precondition"),
        ),
        (
            source.replace("ens: [result == items[i]]", "ens: [result != items[i]]"),
            Some("postcondition"),
        ),
        (
            source.replace("inv: [i <= 2]", "inv: [i > 0]"),
            Some("invariant"),
        ),
        (
            source.replace("inv: [i <= 2]", "inv: [i < 2]"),
            Some("invariant"),
        ),
    ] {
        project.write("main.hue", &input);
        let check = Session::one_shot().check(&project.0.join("main.hue"), Settings::default());
        if let Some(expected) = expected {
            assert!(
                check
                    .diagnostics
                    .iter()
                    .any(|d| d.message.to_lowercase().contains(expected)),
                "{input}: {:#?}",
                check.diagnostics
            );
        } else {
            assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
        }
    }
}

const BOUNDED_SUM: &str = r#"
fn sum(a: i8, b: i8) -> i8
    req: [a >= -64, a <= 63, b >= -64, b <= 64]
    ens: [result == a + b]
{ a + b }
"#;

#[test]
fn integer_result_terms_cross_pure_calls_and_wrappers() {
    let project = Project::new();
    let entry = project.0.join("main.hue");
    let mut session = Session::default();
    for op in ["+", "-"] {
        let source = format!(
            r#"{BOUNDED_SUM}
fn relay(x: i8, y: i8) -> i8
    req: [x >= -64, x <= 63, y >= -64, y <= 64]
    ens: [x + y == result]
{{ sum(x, y) }}
fn check(i: i8, j: i8) req: [i >= -64, i <= 63, j >= -64, j <= 64] {{
    let direct = sum(i, j);
    #[assert(direct == i + j)];
    let via = relay(i, j);
    #[assert(via == i + j)];
    #[assert(via == direct)];
    let fixed = sum(i, 1);
    #[assert(fixed == i + 1)];
}}
"#
        )
        .replace(" + ", &format!(" {op} "));
        project.write("main.hue", &source);
        let check = session.check(&entry, Settings::default());
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
        assert_eq!(session.check(&entry, Settings::default()).cache.hits, 3);
        // Change both verified interfaces, leaving only the consumer unchanged.
        let other = if op == "+" { "-" } else { "+" };
        let (providers, caller) = source.split_once("fn check").unwrap();
        let changed =
            providers.replace(&format!(" {op} "), &format!(" {other} ")) + "fn check" + caller;
        project.write("main.hue", &changed);
        let fresh = Session::one_shot().check(&entry, Settings::default());
        let cached = session.check(&entry, Settings::default());
        assert_eq!(cached.diagnostics, fresh.diagnostics);
        assert!(
            fresh.diagnostics.iter().any(|d| d.code == "HUE-M009"
                && changed[d.span.start..d.span.end].starts_with("direct =="))
        );
    }
}

#[test]
fn integer_result_terms_use_evaluated_values_across_alias_writes() {
    let project = Project::new();
    let entry = project.0.join("main.hue");
    let source = format!(
        r#"{BOUNDED_SUM}
fn reset(p: &mut i8) -> i8 ens: [*p == 2, result == 1] {{ *p = 2; 1 }}
fn check(i: i8, j: i8) req: [i >= -64, i <= 63, j >= -64, j <= 64] {{
    let mut left = i;
    let mut right = j;
    let x = sum(left, right);
    let y = sum(left, reset(&mut left));
    reset(&mut right);
    #[assert(x == i + j)];
    #[assert(y == i + 1)];
}}
"#
    );
    project.write("main.hue", &source);
    let check = Session::one_shot().check(&entry, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    for (old, stale) in [
        ("x == i + j", "x == i + right"),
        ("y == i + 1", "y == left + 1"),
    ] {
        let edit = source.replace(old, stale);
        project.write("main.hue", &edit);
        let rejected = Session::one_shot().check(&entry, Settings::default());
        assert!(
            rejected
                .diagnostics
                .iter()
                .any(|d| d.code == "HUE-M009" && &edit[d.span.start..d.span.end] == stale),
            "{:#?}",
            rejected.diagnostics
        );
    }
}

#[test]
fn integer_result_terms_preserve_requirements_effects_and_checked_widths() {
    let project = Project::new();
    let entry = project.0.join("main.hue");
    let signed = format!(
        r#"{BOUNDED_SUM}
fn check(i: i8, j: i8) req: [i >= -64, i <= 63, j >= -64, j <= 64] {{
    let x = sum(i, j);
    #[assert(x == i + j)];
}}
"#
    );
    let unsigned = r#"
fn add(a: u8, b: u8) -> u8 req: [a <= 200, b <= 55] ens: [result == a + b] { a + b }
fn sub(a: u8, b: u8) -> u8 req: [b <= a] ens: [result == a - b] { a - b }
fn check(i: u8, j: u8) req: [i <= 200, j <= 55, j <= i] {
    let x = add(i, j);
    let y = sub(i, j);
    #[assert(x == i + j)];
    #[assert(y == i - j)];
}
"#;
    let index = r#"
fn index(a: usize, b: usize) -> usize req: [a <= 2, b <= 1] ens: [result == a + b] { a + b }
fn read(i: usize, j: usize) -> i32 req: [i <= 2, j <= 1] {
    let k = index(i, j);
    #[assert(k == i + j)];
    let values = [10, 20, 30, 40];
    values[k]
}
"#;
    // Reusing an imported identity must still check the operands' current signs.
    let positive = signed
        .replace("j >= -64", "j >= 1")
        .replace("x == i + j", "i + j > i");
    for valid in [&signed[..], unsigned, index, &positive] {
        project.write("main.hue", valid);
        let checked = Session::one_shot().check(&entry, Settings::default());
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    }
    for (edit, code, site) in [
        (
            signed.replace("x == i + j", "x == i - j"),
            "HUE-M009",
            "x == i - j",
        ),
        (signed.replace("x == i + j", "x > i"), "HUE-M009", "x > i"),
        (signed.replace(", j <= 64", ""), "HUE-M009", "sum(i, j)"),
        (signed.replace("a <= 63", "a <= 64"), "HUE-M007", "a + b"),
        (index.replace(", 40]", "]"), "HUE-M001", "values[k]"),
        (unsigned.replace("b <= 55", "b <= 56"), "HUE-M007", "a + b"),
        (
            unsigned.replace("req: [b <= a]", "req: [a <= b]"),
            "HUE-M007",
            "a - b",
        ),
        (
            format!(
                "static mut flag: i8 = 0;\n{}",
                signed.replace("{ a + b }", "{ flag = a; a + b }")
            ),
            "HUE-M009",
            "x == i + j",
        ),
    ] {
        project.write("main.hue", &edit);
        let check = Session::one_shot().check(&entry, Settings::default());
        assert!(
            check
                .diagnostics
                .iter()
                .any(|d| d.code == code && &edit[d.span.start..d.span.end] == site),
            "{edit}\n{:#?}",
            check.diagnostics
        );
    }
}

#[test]
fn integer_result_terms_keep_foreign_dependencies_conditional() {
    let project = Project::new();
    let entry = project.0.join("main.hue");
    let source = r#"
trusted ffi fn identity(n: i32) -> i32 ens: [result == n] effects: [];
fn add(a: i32, b: i32) -> i32 req: [a >= 0, a <= 10, b >= 0, b <= 10]
    ens: [result == a + b] { identity(a + b) }
fn relay(x: i32, y: i32) -> i32 req: [x >= 0, x <= 10, y >= 0, y <= 10]
    ens: [result == x + y] { add(x, y) }
fn check(i: i32, j: i32) req: [i >= 0, i <= 10, j >= 0, j <= 10] {
    let x = relay(i, j);
    #[assert(x == i + j)];
}
"#;
    project.write("main.hue", source);
    let mut session = Session::default();
    for _ in 0..2 {
        let checked = session.check(&entry, Settings::default());
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        assert!(checked.assumes_foreign_contracts());
        for name in ["add", "relay", "check"] {
            let f = checked
                .functions
                .iter()
                .find(|f| f.signature.name == name)
                .unwrap();
            assert!(checked.summaries[f.id].assumes_foreign_contracts, "{name}");
        }
    }
}

const CURSOR: &str = include_str!("../examples/cursor_contracts/main.hue");

#[test]
fn checked_cursor_terms_keep_bounds_through_branches_and_helper_calls() {
    let project = Project::new();
    let entry = project.0.join("main.hue");
    let mut session = Session::default();
    project.write("main.hue", CURSOR);
    let check = session.check(&entry, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert_eq!(session.check(&entry, Settings::default()).cache.hits, 5);
    assert!(native::emit(&check).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&check, false, false).is_ok());

    let (advance, relay) = CURSOR.split_once("fn relay").unwrap();
    let weaker =
        advance.to_owned() + "fn relay" + &relay.replacen("ens: [result == cursor + count]", "", 1);
    project.write("main.hue", &weaker);
    let cold = Session::one_shot().check(&entry, Settings::default());
    let warm = session.check(&entry, Settings::default());
    assert_eq!(warm.diagnostics, cold.diagnostics);
    assert!(warm.diagnostics.iter().any(|d| d.code == "HUE-M001"));

    project.write("main.hue", CURSOR);
    assert!(
        session
            .check(&entry, Settings::default())
            .diagnostics
            .is_empty()
    );
}

#[test]
fn cursor_guards_do_not_survive_wider_bounds_or_changed_inputs() {
    let project = Project::new();
    let entry = project.0.join("main.hue");
    let cursor = CURSOR.replace("\r\n", "\n");
    for source in [
        cursor.replacen("cursor + count < data.len()", "cursor + count <= data.len()", 1),
        cursor.replacen("checked < data.len()", "checked <= data.len()", 1),
        cursor.replacen("let next = relay(cursor, count);", "let next = relay(cursor, 4096);", 1),
        cursor.replacen(
            "if cursor + count < data.len() {\n        let next = relay(cursor, count);",
            "let mut seen = count;\n    if cursor + seen < data.len() {\n        seen = 4096;\n        let next = relay(cursor, seen);",
            1,
        ),
        cursor.replacen("return data[next];", "return data[next + 1];", 1),
    ] {
        assert_ne!(source, cursor);
        project.write("main.hue", &source);
        let check = Session::one_shot().check(&entry, Settings::default());
        assert!(check.diagnostics.iter().any(|d| d.code == "HUE-M001"), "{:#?}", check.diagnostics);
        assert!(native::emit(&check).is_err());
    }
}

#[test]
fn cursor_bounds_use_the_exported_wrapper_guarantee() {
    let project = Project::new();
    let entry = project.0.join("main.hue");
    let (helpers, caller) = CURSOR.split_once("fn next_byte(").unwrap();
    let helpers = helpers
        .replace("fn relay", "pub fn relay")
        .replace("fn advance", "pub fn advance");
    project.write("facts.hue", &helpers);
    project.write(
        "main.hue",
        &format!("use facts::advance; use facts::relay;\nfn next_byte({caller}"),
    );
    let mut session = Session::default();
    assert!(
        session
            .check(&entry, Settings::default())
            .diagnostics
            .is_empty()
    );
    let (advance, relay) = helpers.split_once("pub fn relay").unwrap();
    project.write(
        "facts.hue",
        &(advance.to_owned()
            + "pub fn relay"
            + &relay.replacen("ens: [result == cursor + count]", "", 1)),
    );
    let warm = session.check(&entry, Settings::default());
    let cold = Session::one_shot().check(&entry, Settings::default());
    assert_eq!(warm.diagnostics, cold.diagnostics);
    assert!(
        warm.diagnostics.iter().any(|d| d.code == "HUE-M001"),
        "{:#?}",
        warm.diagnostics
    );
}
