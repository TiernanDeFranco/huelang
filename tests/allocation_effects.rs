use hue::{Check, Session, Settings, syntax::AllocationEffect};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

const HOSTED: Settings = Settings {
    assume_allocation_success: true,
};

fn id(check: &Check, name: &str) -> usize {
    check
        .functions
        .iter()
        .position(|f| f.signature.name == name)
        .unwrap()
}

#[test]
fn prefix_allocation_call_markers_and_nested_ownership_are_distinct() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/assumed-allocation/allocation_effects.hue");
    let accepted = Session::default().check(&path, HOSTED);
    assert!(
        accepted.diagnostics.is_empty(),
        "{:#?}",
        accepted.diagnostics
    );
    let main = &accepted.functions[id(&accepted, "main")];
    for (name, ty) in [("a", "i32"), ("b", "@i32"), ("c", "@i32"), ("d", "@@i32")] {
        assert_eq!(
            main.locals
                .iter()
                .find(|local| local.name == name)
                .unwrap()
                .ty
                .to_string(),
            ty
        );
    }
    let release = accepted.summaries[id(&accepted, "release")];
    assert_eq!(release.allocation, AllocationEffect::Free);
    assert!(release.effects.may_deallocate);
    assert!(!release.effects.may_allocate);
    assert!(!release.effects.may_resize);
    let main_summary = accepted.summaries[main.id];
    assert!(main_summary.effects.may_allocate && main_summary.effects.may_deallocate);
    assert_eq!(accepted.reports[main.id].allocation_assumptions.len(), 2);

    let strict = Session::default().check(&path, Settings::default());
    assert!(
        strict
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M010")
    );
}

#[test]
fn declaration_and_call_marker_errors_are_separate() {
    let fixture = Fixture::new();
    for (program, wanted) in [
        ("fn ordinary() { let a = @1; }", "HUE-M018"),
        ("@fn work() {} @fn caller() { work(); }", "HUE-T018"),
        ("fn work() {} @fn caller() { work@(); }", "HUE-T019"),
        ("@fn work() {} fn caller() { work@(); }", "HUE-M018"),
        ("@fn work() { let mut a = @[1]; a.push(2); }", "HUE-T018"),
        ("fn work() { let a = [1]; a.len@(); }", "HUE-T019"),
    ] {
        let result = fixture.check(program, HOSTED);
        assert_eq!(
            result.diagnostics[0].code, wanted,
            "{:#?}",
            result.diagnostics
        );
    }
}

#[test]
fn transitive_trace_and_resize_effects_follow_reachable_calls() {
    let fixture = Fixture::new();
    let result = fixture.check(
        r#"
        @fn grow() { let mut items = @[1]; items.push@(2); }
        @fn forward() { grow@(); }
        fn bad() { forward@(); }
        fn dead() { if false { forward@(); }; }
        @fn overdeclared() {}
    "#,
        HOSTED,
    );
    assert_eq!(result.diagnostics.len(), 1, "{:#?}", result.diagnostics);
    let diagnostic = &result.diagnostics[0];
    assert_eq!(diagnostic.code, "HUE-M018");
    let text = &result.sources.files[0].text;
    assert!(
        diagnostic
            .related
            .iter()
            .any(|event| text[event.span.start..event.span.end].contains("grow@()"))
    );
    assert!(
        diagnostic
            .related
            .iter()
            .any(|event| &text[event.span.start..event.span.end] == "@[1]")
    );
    let forward = result.summaries[id(&result, "forward")];
    assert!(
        forward.effects.may_allocate
            && forward.effects.may_resize
            && forward.effects.may_deallocate
    );
    for name in ["dead", "overdeclared"] {
        assert!(!result.summaries[id(&result, name)].effects.may_allocate);
    }
}

#[test]
fn indirect_calls_preserve_effects_and_the_targets_memory_contract() {
    let fixture = Fixture::new();
    let source = r#"
        fn pure() -> i32 { 9 }
        @fn marked() -> i32 { 7 }
        [#requires: { i < items.len() }]
        fn at(items: &[i32], i: usize) -> i32 { items[i] }
        fn run() -> i32 {
            let callback: fn() -> i32 = pure;
            let checked = at;
            let data = [1, 2];
            checked(&data, 1);
            callback()
        }
        @fn run_marked() -> i32 {
            let callback: @fn() -> i32 = pure;
            callback@()
        }
    "#;
    let result = fixture.check(source, HOSTED);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert_eq!(
        result.inferred_contracts[id(&result, "run")].as_deref(),
        Some("result == 9")
    );
    for (edited, wanted) in [
        (
            source.replace("checked(&data, 1)", "checked(&data, 2)"),
            "HUE-M009",
        ),
        (source.replace("= pure;", "= marked;"), "HUE-T004"),
        (source.replace("callback@()", "callback()"), "HUE-T018"),
        (
            source.replace("@fn run_marked", "fn run_marked"),
            "HUE-M018",
        ),
    ] {
        let result = fixture.check(&edited, HOSTED);
        assert!(
            result.diagnostics.iter().any(|error| error.code == wanted),
            "{wanted}: {:#?}",
            result.diagnostics
        );
    }
}

#[test]
fn trait_interfaces_allow_free_implementations_and_forbid_the_reverse() {
    let fixture = Fixture::new();
    let supported = r#"
        trait Work { @fn run(&self) -> i32; }
        impl Work for i32 { fn run(&self) -> i32 { *self } }
        @fn run() -> i32 { let input = 1; Work::run@(&input) }
    "#;
    let result = fixture.check(supported, HOSTED);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let method = result
        .functions
        .iter()
        .find(|f| f.trait_contract.is_some())
        .unwrap();
    assert_eq!(method.signature.allocation, AllocationEffect::MayAllocate);
    assert_eq!(method.signature.body_allocation, AllocationEffect::Free);
    assert!(!result.summaries[method.id].effects.may_allocate);
    for (program, wanted) in [
        (supported.replace("Work::run@(", "Work::run("), "HUE-T018"),
        (
            supported
                .replace("{ @fn run(&self) -> i32; }", "{ fn run(&self) -> i32; }")
                .replace("for i32 { fn", "for i32 { @fn"),
            "HUE-R012",
        ),
        (
            supported.replace("-> i32 { *self }", "-> i32 { let b = @1; *self }"),
            "HUE-M018",
        ),
    ] {
        let result = fixture.check(&program, HOSTED);
        assert!(
            result.diagnostics.iter().any(|error| error.code == wanted),
            "{wanted}: {:#?}",
            result.diagnostics
        );
    }
}

#[test]
fn heap_effects_of_staging_and_generated_code_are_checked_in_their_own_phase() {
    let fixture = Fixture::new();
    let source = r#"
        @fn maybe(flag: bool) -> i32 {
            if flag { let owned = @42; return *owned; }
            7
        }
        fn staged() -> i32 { #maybe@(false) }
        macro owned { () => { @42 } }
        @fn generated() { let local = #owned(); }
    "#;
    let check = fixture.check(source, HOSTED);
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let staged = id(&check, "staged");
    assert_eq!(
        check.inferred_contracts[staged].as_deref(),
        Some("result == 7")
    );
    assert!(!check.summaries[staged].effects.may_allocate);
    let inappropriate = fixture.check(&source.replace("#maybe@(false)", "#maybe@(true)"), HOSTED);
    assert!(
        inappropriate
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-C001")
    );
    let invalid = fixture.check(&source.replace("@fn generated", "fn generated"), HOSTED);
    assert_eq!(invalid.diagnostics[0].code, "HUE-M018");
    assert!(
        !invalid
            .sources
            .expansion_origins(invalid.diagnostics[0].span.file)
            .is_null()
    );
}

#[test]
fn owning_calls_invalidate_old_aliases_without_granting_allocation_permission() {
    let fixture = Fixture::new();
    let check = fixture.check(
        r#"
        fn handoff(value: @i32) -> @i32 { value }
        @fn caller() -> i32 {
            let owner = @7;
            let old = &*owner;
            let next = handoff(owner);
            *old
        }
    "#,
        HOSTED,
    );
    assert_eq!(check.diagnostics[0].code, "HUE-M003");
    assert!(
        check.diagnostics[0]
            .related
            .iter()
            .any(|event| event.message.contains("Ownership transferred"))
    );
    let handoff = check.summaries[id(&check, "handoff")];
    assert!(!handoff.effects.may_allocate);
    assert!(!handoff.effects.may_deallocate);
}

#[test]
fn unsupported_callbacks_generics_and_custom_destructors_cannot_hide_effects() {
    let fixture = Fixture::new();
    for (source, wanted) in [
        ("fn run(cb: @fn()) { cb@(); }", "HUE-M090"),
        ("@fn generic<T>() {}", "HUE-T015"),
        (
            "use std::ops::Drop; impl Drop for i32 { @fn drop(&mut self) { let x = @1; } }",
            "HUE-R013",
        ),
        (
            "use std::memory::Allocator; impl Allocator for i32 {}",
            "HUE-R013",
        ),
    ] {
        let check = fixture.check(source, HOSTED);
        assert_eq!(
            check.diagnostics[0].code, wanted,
            "{:#?}",
            check.diagnostics
        );
    }
}

#[test]
fn imported_allocation_interface_edits_invalidate_callers() {
    let fixture = Fixture::new();
    let library = fixture.0.join("api.hue");
    let entry = fixture.0.join("main.hue");
    fs::write(&library, "export  fn work() {}").unwrap();
    fs::write(&entry, "fn caller() { api::work(); } fn unchanged() {}").unwrap();
    let mut session = Session::default();
    assert!(session.check(&entry, HOSTED).diagnostics.is_empty());
    assert_eq!(session.check(&entry, HOSTED).cache.misses, 0);

    fs::write(&library, "export @fn work() {}").unwrap();
    for (main, wanted) in [
        (
            "fn caller() { api::work(); } fn unchanged() {}",
            Some("HUE-T018"),
        ),
        (
            "fn caller() { api::work@(); } fn unchanged() {}",
            Some("HUE-M018"),
        ),
        ("@fn caller() { api::work@(); } fn unchanged() {}", None),
    ] {
        fs::write(&entry, main).unwrap();
        let edited = session.check(&entry, HOSTED);
        let fresh = Session::default().check(&entry, HOSTED);
        assert_eq!(
            edited.diagnostics.first().map(|error| error.code.as_str()),
            wanted
        );
        assert_eq!(edited.diagnostics, fresh.diagnostics);
        assert_eq!(edited.summaries, fresh.summaries);
    }
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hue-allocation-effects-{}-{id}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn check(&self, program: &str, settings: Settings) -> Check {
        let path = self.0.join("main.hue");
        fs::write(&path, program).unwrap();
        Session::default().check(&path, settings)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn repaired_owner_result_unblocks_incremental_callers() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    let invalid = "@fn create() -> @i32 { 10 / 0; @1 } @fn main() { let owner = create@(); }";
    fs::write(&path, invalid).unwrap();
    let mut session = Session::default();
    let first = session.check(&path, HOSTED);
    assert!(
        first
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M007")
    );
    assert!(
        first
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M090")
    );
    fs::write(&path, invalid.replace("10 / 0", "10 / 2")).unwrap();
    let repaired = session.check(&path, HOSTED);
    let fresh = Session::default().check(&path, HOSTED);
    assert!(
        repaired.diagnostics.is_empty(),
        "{:#?}",
        repaired.diagnostics
    );
    assert_eq!(repaired.cache.misses, 2);
    assert_eq!(repaired.diagnostics, fresh.diagnostics);
    assert_eq!(repaired.summaries, fresh.summaries);
}
