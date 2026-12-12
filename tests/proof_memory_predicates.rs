use hue::{Check, Session, Settings};
use std::{
    fmt::Write,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

const HOSTED: Settings = Settings {
    assume_allocation_success: true,
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!("hue-mem-proof-{}-{id}.hue", std::process::id())))
    }

    fn check(&self, session: &mut Session, source: &str) -> Check {
        fs::write(&self.0, source).unwrap();
        session.check(&self.0, HOSTED)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn check(source: &str) -> Check {
    Fixture::new().check(&mut Session::default(), source)
}

#[test]
fn memory_predicates_follow_bounds_permissions_and_lifetime() {
    let verified = check(
        r#"
        fn inspect() {
            let mut values = [1, 2, 3, 4];
            let write = ^mut values;
            let read = ^values;
            let separate = 7;
            let other = ^separate;
            [#assert: { Allocated(write) && Aligned(write) }]
            [#assert: { Readable(read, 4) && Initialized(read, 4) }]
            [#assert: { Writable(write, 4) && !Writable(read, 1) }]
            [#assert: { !Readable(read, 5) }]
            [#assert: { Disjoint(write, 4, other, 1) }]
            [#assert: { Disjoint(write, 0, 2, read, 2, 2) }]
            [#assert: { !Disjoint(write, 0, 3, read, 2, 2) }]
            [#assert: { Disjoint(write, 0, read, 4) }]
            [#assert: { !Disjoint(write, 4, 1, read, 0, 0) }]

            let mut scalar: i32;
            let pointer = ^mut scalar;
            #assert Allocated(pointer) && Aligned(pointer);
            #assert Writable(pointer, 1) && Uninitialized(pointer, 1);
            #assert !Readable(pointer, 1) && !Initialized(pointer, 1);
            #assert !Writable(pointer, 2) && !Uninitialized(pointer, 2);
            scalar = 5;
            #assert Initialized(pointer, 1) && Writable(pointer, 1);
            #assert !Uninitialized(pointer, 1);
        }

        @fn release() {
            let mut item = @17;
            let pointer = ^mut *item;
            [#assert: { Readable(pointer, 1) }]
            ~item;
            [#assert: { !Allocated(pointer) && !Readable(pointer, 1) }]
        }
    "#,
    );
    assert!(
        verified.diagnostics.is_empty(),
        "{:#?}",
        verified.diagnostics
    );
}

#[test]
fn memory_queries_report_contradictions_and_unknown_provenance() {
    for (source, code, status, required) in [
        (
            "fn f() { let value = 1; let p = ^value; [#assert: { Writable(p, 1) }] }",
            "HUE-M009",
            "VIOLATION",
            "Writable(p, 1)",
        ),
        (
            "fn f(a: &i32, b: &i32) { [#assert: { Disjoint(a, 1, b, 1) }] }",
            "HUE-M009",
            "UNPROVEN",
            "Disjoint(a, 1, b, 1)",
        ),
        (
            "fn f(p: ^mut i32) req: [Writable(p, 1)] { *p = 5; }",
            "HUE-M021",
            "UNPROVEN",
            "a live, initialized, aligned object",
        ),
    ] {
        let result = check(source);
        assert_eq!(
            result.diagnostics.len(),
            1,
            "{source}: {:#?}",
            result.diagnostics
        );
        let diagnostic = &result.diagnostics[0];
        assert_eq!(diagnostic.code, code, "{source}");
        assert_eq!(diagnostic.status.as_deref(), Some(status), "{source}");
        assert!(
            diagnostic
                .required
                .iter()
                .any(|fact| fact.contains(required)),
            "{diagnostic:#?}"
        );
    }
}

#[test]
fn tracked_range_requirements_can_establish_an_existing_slice_bound() {
    let verified = check(
        r#"
        fn first(values: &[i32]) -> i32
            req: [Readable(values, 1)]
        {
            values[0]
        }
        fn call() -> i32 {
            let values = [9, 12];
            first(&values)
        }
    "#,
    );
    assert!(
        verified.diagnostics.is_empty(),
        "{:#?}",
        verified.diagnostics
    );
}

#[test]
fn proof_call_reports_the_invalidation_of_raw_pointer_arguments() {
    let source = r#"
        fn inspect(p: ^i32) req: [Readable(p, 1)] {}
        @fn relocate() {
            let mut values = @[1, 2];
            let stale = ^values[0];
            inspect(stale);
            values.push@(3);
            inspect(stale);
        }
    "#;
    let result = check(source);
    assert_eq!(result.diagnostics.len(), 1, "{:#?}", result.diagnostics);
    let error = &result.diagnostics[0];
    assert_eq!(error.code, "HUE-M009");
    assert_eq!(error.status.as_deref(), Some("VIOLATION"));
    assert_eq!(&source[error.span.start..error.span.end], "inspect(stale)");
    assert!(error.required.iter().any(|fact| fact == "Readable(p, 1)"));
    for history in ["relocated", "created", "originated", "declared"] {
        assert!(
            error
                .related
                .iter()
                .any(|label| label.message.contains(history)),
            "missing {history}: {error:#?}"
        );
    }
}

#[test]
fn disjoint_matches_an_exhaustive_small_range_model() {
    const LENGTH: usize = 3;
    let mut source = "fn f() { let array = [1, 2, 3]; let p = ^array;\n".to_owned();
    let valid = |start, count| start <= LENGTH && (start..start + count).all(|i| i < LENGTH);
    for left in 0..=4 {
        for left_count in 0..=4 {
            for right in 0..=4 {
                for right_count in 0..=4 {
                    let left_elements = left..left + left_count;
                    let right_elements = right..right + right_count;
                    let expected = valid(left, left_count)
                        && valid(right, right_count)
                        && left_elements
                            .into_iter()
                            .all(|i| !right_elements.contains(&i));
                    let negate = if expected { "" } else { "!" };
                    writeln!(
                        source,
                        "[#assert: {{ {negate}Disjoint(p, {left}, {left_count}, p, {right}, {right_count}) }}]"
                    )
                    .unwrap();
                }
            }
        }
    }
    source.push('}');
    let result = check(&source);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
}

#[test]
fn old_reads_entry_values_and_rechecks_changed_postconditions() {
    let fixture = Fixture::new();
    let mut session = Session::default();
    let source = r#"
        fn increase(target: &mut i32)
            req: [*target < 1000]
            ens: [*target > old(*target)]
        {
            *target += 1;
        }
        fn identity(value: i32) -> i32
            ens: [result == old(value)]
        {
            value
        }
        fn use_identity() {
            [#assert: { true }]
            let value = identity(9);
            [#assert: { value == 9 }]
        }
    "#;
    let initial = fixture.check(&mut session, source);
    assert!(initial.diagnostics.is_empty(), "{:#?}", initial.diagnostics);
    let warm = fixture.check(&mut session, source);
    assert_eq!(warm.cache.misses, 0);
    let changed = source.replace("*target > old(*target)", "*target == old(*target)");
    let cached = fixture.check(&mut session, &changed);
    let clean = fixture.check(&mut Session::default(), &changed);
    assert_eq!(cached.diagnostics, clean.diagnostics);
    assert!(
        cached
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M009")
    );
}
