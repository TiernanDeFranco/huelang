use hue::{Check, Session, Settings};
use std::{
    fmt::Write,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("hue-model-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn check(&self, source: &str, settings: Settings) -> Check {
        let path = self.0.join("main.hue");
        fs::write(&path, source).unwrap();
        let check = Session::default().check(&path, settings);
        assert_eq!(
            check.reports.len(),
            check.functions.len(),
            "{:#?}",
            check.diagnostics
        );
        check
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Read,
    Write,
    Grow,
    Destroy,
    Move,
}

#[derive(Debug, PartialEq, Eq)]
enum Fault {
    StalePointer,
    MissingOwner,
}

fn heap_case(actions: &[Action]) -> (String, Result<(), Fault>) {
    // Concrete oracle. Both pointers address index zero of the original
    // generation. The current owner can move to another binding.
    let mut cells = vec![7];
    let mut owner: Option<String> = Some("items".into());
    let mut original_live = true;
    let mut result = Ok(());
    let mut body = String::from("let mut items = @[7]; let p = &mut items[0]; let q = p;\n");
    for (step, action) in actions.iter().enumerate() {
        let binding = owner.as_deref().unwrap_or("items");
        let effect = match action {
            Action::Read => {
                writeln!(body, "let observed_{step} = *p;").unwrap();
                if original_live {
                    writeln!(body, "[#assert: {{ observed_{step} == {} }}]", cells[0]).unwrap();
                    Ok(())
                } else {
                    Err(Fault::StalePointer)
                }
            }
            Action::Write => {
                writeln!(body, "*q = 23;").unwrap();
                if original_live {
                    cells[0] = 23;
                    Ok(())
                } else {
                    Err(Fault::StalePointer)
                }
            }
            Action::Grow => {
                writeln!(body, "{binding}.push@(19);").unwrap();
                if owner.is_some() {
                    original_live = false;
                    cells.push(19);
                    Ok(())
                } else {
                    Err(Fault::MissingOwner)
                }
            }
            Action::Destroy => {
                writeln!(body, "~{binding};").unwrap();
                if owner.take().is_some() {
                    original_live = false;
                    Ok(())
                } else {
                    Err(Fault::MissingOwner)
                }
            }
            Action::Move => {
                let next = format!("moved_{step}");
                writeln!(body, "let mut {next} = {binding};").unwrap();
                if owner.is_some() {
                    owner = Some(next);
                    Ok(())
                } else {
                    Err(Fault::MissingOwner)
                }
            }
        };
        if effect.is_err() {
            result = effect;
            break;
        }
    }
    if let Some(binding) = owner {
        writeln!(body, "[#assert: {{ {binding}.len() == {} }}]", cells.len()).unwrap();
    }
    (body, result)
}

#[test]
fn exhaustive_small_heap_traces_match_a_concrete_model() {
    let actions = [
        Action::Read,
        Action::Write,
        Action::Grow,
        Action::Destroy,
        Action::Move,
    ];
    let mut program = String::new();
    let mut outcomes = Vec::new();
    for a in actions {
        for b in actions {
            for c in actions {
                let trace = [a, b, c];
                let (body, outcome) = heap_case(&trace);
                writeln!(program, "@fn case_{}() {{\n{body}}}", outcomes.len()).unwrap();
                outcomes.push((trace, outcome));
            }
        }
    }
    let result = Fixture::new().check(
        &program,
        Settings {
            assume_allocation_success: true,
        },
    );
    assert_eq!(result.reports.len(), 125, "{:#?}", result.diagnostics);
    for ((trace, expected), report) in outcomes.iter().zip(&result.reports) {
        assert!(
            report
                .proven_sites
                .iter()
                .all(|site| site.code != "HUE-M010")
        );
        assert!(!report.allocation_assumptions.is_empty());
        assert_eq!(
            report.diagnostics.is_empty(),
            expected.is_ok(),
            "{trace:?}: {:#?}",
            report.diagnostics
        );
        if expected.is_err() {
            assert_eq!(
                report.diagnostics[0].status.as_deref(),
                Some("VIOLATION"),
                "{trace:?}: {:#?}",
                report.diagnostics
            );
        }
    }
}

#[test]
fn concrete_inputs_cover_bounds_initialization_and_checked_arithmetic() {
    let mut program = String::new();
    let mut expected = Vec::new();
    // Left-hand value is initialized only on the in-bounds path. The read
    // either runs on that path alone or also runs when initialization failed.
    for index in -2_i8..=4 {
        for guarded_read in [false, true] {
            let id = expected.len();
            let read = "return value;";
            let inside = if guarded_read { read } else { "" };
            let outside = if guarded_read { "0" } else { "value" };
            writeln!(
                program,
                "fn init_{id}() -> i8 {{
                let items: [i8; 3] = [1, 2, 3];
                let i: i8 = {index};
                let mut value: i8;
                if 0 <= i && i < 3 {{ value = items[i]; {inside} }}
                {outside}
            }}"
            )
            .unwrap();
            expected.push(if guarded_read || (0..3).contains(&index) {
                None
            } else {
                Some("HUE-M002")
            });
        }
    }
    for a in [i8::MIN, -2, -1, 0, 1, 2, i8::MAX] {
        for b in [i8::MIN, -2, -1, 0, 1, 2, i8::MAX] {
            for (op, output) in [
                ("+", a.checked_add(b)),
                ("-", a.checked_sub(b)),
                ("*", a.checked_mul(b)),
                ("/", a.checked_div(b)),
                ("%", a.checked_rem(b)),
            ] {
                let id = expected.len();
                let proof = output.map_or_else(
                    || "value".into(),
                    |value| format!("[#assert: {{ value == {value} }}] value"),
                );
                writeln!(
                    program,
                    "fn math_{id}() -> i8 {{
                    let a: i8 = {a}; let b: i8 = {b};
                    let value = a {op} b; {proof}
                }}"
                )
                .unwrap();
                expected.push(output.is_none().then_some("HUE-M007"));
            }
        }
    }
    let result = Fixture::new().check(&program, Settings::default());
    assert_eq!(
        result.reports.len(),
        expected.len(),
        "{:#?}",
        result.diagnostics
    );
    for (id, (expected, report)) in expected.iter().zip(&result.reports).enumerate() {
        assert_eq!(
            report.diagnostics.first().map(|error| error.code.as_str()),
            *expected,
            "{}: {:#?}",
            result.functions[id].signature.name,
            report.diagnostics
        );
    }
}

#[test]
fn symbolic_paths_agree_with_bounded_concrete_cases() {
    // For a slice of length three, all usize values fall into one of these
    // loop behavior classes. Exercise both break and continue before cleanup.
    let source = r#"
        fn search(n: usize) -> i32 {
            let items = [4, 9, 16];
            let mut i: usize = 0;
            [#invariant: { i <= items.len() }]
            while i < n && i < items.len() {
                let value = items[i];
                i += 1;
                if value == 4 { continue; }
                if value == 9 { return value; }
                break;
            }
            0
        }
        fn checked_path(leave: bool) -> i32 {
            let outer = 1;
            let mut p = &outer;
            if leave {
                let inner = 2;
                p = &inner;
                return *p;
            }
            return *p;
        }
        fn expired_path(leave: bool) -> i32 {
            let outer = 1;
            let mut p = &outer;
            if leave {
                let inner = 2;
                p = &inner;
            }
            return *p;
        }
    "#;
    let mut program = source.to_owned();
    let search = source.split("fn checked_path").next().unwrap();
    for (case, n) in [0, 1, 2, 3, 4, u64::MAX].into_iter().enumerate() {
        let expected = [4, 9, 16]
            .iter()
            .take(n.min(3) as usize)
            .copied()
            .find(|v| *v == 9)
            .unwrap_or(0);
        writeln!(program, "[#ensures: {{ result == {expected} }}]").unwrap();
        program.push_str(
            &search
                .replace("search(n: usize)", &format!("search_{case}()"))
                .replace("let items = ", &format!("let n: usize = {n}; let items = ")),
        );
    }
    let checked = Fixture::new().check(&program, Settings::default());
    assert_eq!(checked.reports.len(), 9, "{:#?}", checked.diagnostics);
    assert!(
        checked.reports[0].diagnostics.is_empty(),
        "{:#?}",
        checked.reports[0].diagnostics
    );
    for report in &checked.reports[3..] {
        assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
    }
    for leave in [false, true] {
        let replay = source
            .replace("leave: bool", "")
            .replace("if leave", if leave { "if true" } else { "if false" });
        let checked = Fixture::new().check(&replay, Settings::default());
        assert!(checked.reports[1].diagnostics.is_empty());
        assert_eq!(checked.reports[2].diagnostics.is_empty(), !leave);
    }
    assert!(checked.reports[1].diagnostics.is_empty());
    assert_eq!(checked.reports[2].diagnostics[0].code, "HUE-M003");
}

#[test]
fn allocation_assumptions_are_transitive_and_never_counted_as_proofs() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    let text = r#"
        @fn left(n: usize) { if n > 0 { right@(n - 1); } }
        @fn right(n: usize) {
            let value = @1;
            if n > 0 { left@(n - 1); }
        }
        @fn entry() { left@(1); }
        fn unused() { if false { right@(1); } }
    "#;
    fs::write(&path, text).unwrap();
    let mut session = Session::default();
    let strict = session.check(&path, Settings::default());
    assert!(
        strict
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M010")
    );

    let settings = Settings {
        assume_allocation_success: true,
    };
    let conditional = session.check(&path, settings);
    assert!(
        conditional.diagnostics.is_empty(),
        "{:#?}",
        conditional.diagnostics
    );
    for (id, name) in ["left", "right", "entry", "unused"].into_iter().enumerate() {
        assert_eq!(conditional.functions[id].signature.name, name);
        assert_eq!(
            conditional.summaries[id].assumes_allocation_success,
            name != "unused"
        );
        let report = &conditional.reports[id];
        assert_eq!(
            report.allocation_assumptions.len(),
            usize::from(name == "right")
        );
        assert!(
            report
                .proven_sites
                .iter()
                .all(|site| site.code != "HUE-M010")
        );
    }
    let inventory = session.cache_inventory();
    assert_eq!(inventory.parsed_files, 1);
    assert_eq!(inventory.parsed_source_bytes, text.len());
    assert_eq!(inventory.function_reports, 4);
    let warm = session.check(&path, settings);
    assert_eq!(warm.cache.hits, 4);
    assert_eq!(warm.summaries, conditional.summaries);
    assert!(std::sync::Arc::ptr_eq(
        &warm.sources.files[0].text,
        &conditional.sources.files[0].text
    ));
    session.clear_cache();
    assert_eq!(session.cache_inventory(), hue::CacheInventory::default());
    let clean = session.check(&path, settings);
    assert_eq!(clean.cache.misses, 4);
    assert_eq!(clean.summaries, warm.summaries);
    assert_eq!(
        conditional.reports[1].allocation_assumptions,
        clean.reports[1].allocation_assumptions
    );
}

#[test]
fn owning_option_tag_reads_preserve_places_and_destroy_temporaries() {
    let fixture = Fixture::new();
    let settings = Settings {
        assume_allocation_success: true,
    };
    let pass = include_str!("../examples/assumed-allocation/owning_options.hue");
    let verified = fixture.check(pass, settings);
    assert!(
        verified.diagnostics.is_empty(),
        "{:#?}",
        verified.diagnostics
    );

    let stale = r#"
        @fn stale() -> i32 {
            let heap = @7;
            let pointer = &*heap;
            let opt: Option<@i32> = heap;
            let outer: Option<Option<@i32>> = opt;
            let present = outer.inner() != None;
            return *pointer;
        }
    "#;
    let rejected = fixture.check(stale, settings);
    let error = &rejected.diagnostics[0];
    assert_eq!(error.code, "HUE-M003");
    assert_eq!(error.status.as_deref(), Some("VIOLATION"));
    assert!(
        error
            .related
            .iter()
            .any(|event| event.message == "Allocation destroyed here")
    );
}

#[test]
fn small_record_projection_traces_match_concrete_cells() {
    let mut program = String::from(
        "struct Pair { x: i32, y: i32 }
",
    );
    let fields = ["x", "y"];
    let mut outcomes = Vec::new();
    for first in 0..2 {
        for second in 0..2 {
            for write in [1, 3] {
                for selected in 0..2 {
                    let before = [0, 2];
                    let mut after = before;
                    after[first] = write;
                    after[second] += 1;
                    let id = outcomes.len();
                    let (left, right, read) = (fields[first], fields[second], fields[selected]);
                    writeln!(
                        program,
                        r#"
                        fn case_{id}() -> i32 {{
                            let mut p = Pair {{ x: 0, y: 2 }};
                            let initial = p;
                            let a = &mut p.{left};
                            let b = &mut p.{right};
                            *a = {write};
                            *b += 1;
                            [#assert: {{ initial.{read} == {} && p.{read} == {} }}]
                            let values = [5, 7, 11];
                            values[p.{read}]
                        }}
                    "#,
                        before[selected], after[selected]
                    )
                    .unwrap();
                    outcomes.push(after[selected] < 3);
                }
            }
        }
    }
    let check = Fixture::new().check(&program, Settings::default());
    assert_eq!(
        check.reports.len(),
        outcomes.len(),
        "{:#?}",
        check.diagnostics
    );
    for (report, expected) in check.reports.iter().zip(outcomes) {
        if expected {
            assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
        } else {
            assert_eq!(
                report.diagnostics[0].code, "HUE-M001",
                "{:#?}",
                report.diagnostics
            );
            assert_eq!(report.diagnostics[0].status.as_deref(), Some("VIOLATION"));
        }
    }
}

#[test]
fn range_loops_check_header_edges_and_end_each_binder_lifetime() {
    let program = r#"
        fn sum_with_continue() -> usize ens: [result == 5] {
            let mut end: usize = 4;
            let mut total: usize = 0;
            for i in 0..end inv: [i <= 4, total <= 5] {
                end = 6;
                if i == 1 { continue; }
                total += i;
            }
            total
        }
        fn max_exclusive() -> usize ens: [result == 1] {
            let mut count: usize = 0;
            for i in 18446744073709551614..18446744073709551615 {
                count += 1;
            }
            count
        }
        fn bounded_symbolic(n: usize) -> usize req: [n <= 4] ens: [result == n] {
            let mut count: usize = 0;
            for i in 0..n inv: [count == i] {
                count += 1;
            }
            count
        }
        fn bad_entry() {
            for i in 0..0 inv: [i != 0] {}
        }
        fn bad_back_edge() {
            for i in 0..2 inv: [i == 0] { continue; }
        }
        fn expired_on_break() -> usize {
            let outer: usize = 7;
            let mut p = &outer;
            for i in 0..1 {
                p = &i;
                break;
            }
            return *p;
        }
        fn expired_on_continue() -> usize {
            let outer: usize = 7;
            let mut p = &outer;
            for i in 0..2 {
                if i == 0 {
                    p = &i;
                    continue;
                }
                return *p;
            }
            outer
        }
    "#;
    let checked = Fixture::new().check(program, Settings::default());
    assert_eq!(checked.reports.len(), 7, "{:#?}", checked.diagnostics);
    for report in &checked.reports[..3] {
        assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
    }
    for report in &checked.reports[3..5] {
        let [error] = report.diagnostics.as_slice() else {
            panic!("expected one invariant error: {:#?}", report.diagnostics);
        };
        assert_eq!(error.code, "HUE-M009");
        assert_eq!(error.status.as_deref(), Some("VIOLATION"));
        assert_eq!(error.message, "Loop invariant cannot be proven");
    }
    for report in &checked.reports[5..] {
        let [error] = report.diagnostics.as_slice() else {
            panic!("expected one lifetime error: {:#?}", report.diagnostics);
        };
        assert_eq!(error.code, "HUE-M003");
        assert_eq!(error.status.as_deref(), Some("VIOLATION"));
    }
}
