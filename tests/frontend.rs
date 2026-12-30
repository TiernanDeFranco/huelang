use hue::{Check, Session, Settings};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const ASSUME_HEAP: Settings = Settings {
    assume_allocation_success: true,
};

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "hue-integration-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, file: &str, source: &str) {
        fs::write(self.0.join(file), source).unwrap();
    }

    fn entry(&self) -> PathBuf {
        self.0.join("main.hue")
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(path)
}

fn checked(path: &str, settings: Settings) -> Check {
    Session::default().check(&fixture(path), settings)
}

#[test]
fn valid_fixtures() {
    for path in [
        "valid/aliasing.hue",
        "valid/assert_comparisons.hue",
        "valid/callee_first.hue",
        "valid/modules",
        "valid/contracts_and_options.hue",
        "valid/loops.hue",
    ] {
        let check = checked(path, Settings::default());
        assert!(
            check.diagnostics.is_empty(),
            "{path}: {:#?}",
            check.diagnostics
        );
        assert!(!check.functions.is_empty());
    }
    for path in [
        "assumed-allocation/heap_aliasing.hue",
        "assumed-allocation/cleanup.hue",
    ] {
        let check = checked(path, ASSUME_HEAP);
        assert!(
            check.diagnostics.is_empty(),
            "{path}: {:#?}",
            check.diagnostics
        );
    }
    let strict = checked("assumed-allocation/heap_aliasing.hue", Settings::default());
    assert_eq!(strict.diagnostics[0].code, "HUE-M010");
    assert_eq!(strict.diagnostics[0].status.as_deref(), Some("UNPROVEN"));
}

#[test]
fn invalid_fixtures() {
    for (path, code) in [
        ("invalid/absent_option.hue", "HUE-M006"),
        ("invalid/missing_bound.hue", "HUE-M001"),
        ("invalid/readonly_write.hue", "HUE-T005"),
        ("invalid/stack_escape.hue", "HUE-M004"),
        ("invalid/uninitialized.hue", "HUE-M002"),
        ("invalid/unmet_contract.hue", "HUE-M009"),
        ("assumed-allocation/invalid_after_destroy.hue", "HUE-M003"),
        ("assumed-allocation/invalid_after_resize.hue", "HUE-M003"),
    ] {
        let check = checked(path, ASSUME_HEAP);
        assert!(
            check.diagnostics.iter().any(|d| d.code == code),
            "{path}: {:#?}",
            check.diagnostics
        );
    }
}

#[test]
fn json_has_bounds_obligation_and_lifetime_history() {
    let invoke = |name: &str, heap: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_hue"));
        command.arg("check").arg(fixture(name)).arg("--json");
        if heap {
            command.arg("--assume-allocation-success");
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let response = invoke("invalid/missing_bound.hue", false);
    let diagnostic = &response["diagnostics"][0];
    assert_eq!(diagnostic["status"], "UNPROVEN");
    assert_eq!(diagnostic["code"], "HUE-M001");
    assert_eq!(diagnostic["location"]["line"], 2);
    assert_eq!(diagnostic["location"]["column"], 12);
    assert!(
        diagnostic["required"][0]
            .as_str()
            .unwrap()
            .contains("i < items.len()")
    );
    assert!(diagnostic["help"].to_string().contains("Option"));
    assert!(
        diagnostic["help"]
            .to_string()
            .contains("req: [i < items.len()]")
    );
    let response = invoke("assumed-allocation/invalid_after_resize.hue", true);
    let diagnostic = &response["diagnostics"][0];
    assert_eq!(diagnostic["status"], "VIOLATION");
    let history = diagnostic["related"].to_string().to_lowercase();
    for word in ["originated", "pointer", "relocated"] {
        assert!(history.contains(word), "{history}");
    }
}

#[test]
fn ordinary_access_rejects_unproven_and_contradicted_bounds() {
    for (name, status) in [
        ("invalid/unproven_bounds.hue", "UNPROVEN"),
        ("invalid/known_bounds.hue", "VIOLATION"),
    ] {
        let rejected = checked(name, Settings::default());
        assert_eq!(rejected.diagnostics.len(), 1, "{:#?}", rejected.diagnostics);
        assert_eq!(rejected.diagnostics[0].code, "HUE-M001");
        assert_eq!(rejected.diagnostics[0].status.as_deref(), Some(status));
    }
}

#[test]
fn cache_matches_clean_check_and_tracks_contract_changes() {
    let dir = TestDir::new();
    dir.write("main.hue", "fn main() -> i32 { lib::get(1) }");
    let source =
        "#[requires(n > 0)] pub fn get(n: i32) -> i32 { n }\npub fn other() -> i32 { 7 }";
    dir.write("lib.hue", source);
    let settings = Settings::default();
    let mut session = Session::default();
    let cold = session.check(&dir.entry(), settings);
    assert!(cold.diagnostics.is_empty());
    assert_eq!(cold.cache.misses, 3);
    let warm = session.check(&dir.entry(), settings);
    assert_eq!(warm.cache.hits, 3);
    assert_eq!(warm.type_cache.hits, 3);
    assert_eq!(warm.project.parse_cache_hits, 2);

    dir.write("lib.hue", &source.replace("{ 7 }", "{ 8 }"));
    let body_edit = session.check(&dir.entry(), settings);
    assert!(body_edit.diagnostics.is_empty());
    assert_eq!(body_edit.cache.misses, 1);
    assert_eq!(body_edit.type_cache.misses, 1);
    assert_eq!(body_edit.project.parse_cache_misses, 1);

    dir.write("lib.hue", &source.replace("n > 0", "n > 1"));
    let contract_edit = session.check(&dir.entry(), settings);
    let clean = Session::default().check(&dir.entry(), settings);
    assert_eq!(contract_edit.diagnostics, clean.diagnostics);
    assert_eq!(contract_edit.diagnostics[0].code, "HUE-M009");
    assert_eq!(contract_edit.cache.misses, 3);
    assert_eq!(contract_edit.type_cache.misses, 2);
    let settings_edit = session.check(&dir.entry(), ASSUME_HEAP);
    assert_eq!(settings_edit.diagnostics, clean.diagnostics);
    assert_eq!(settings_edit.cache.misses, 3);
}

#[test]
fn small_and_promoted_scopes_preserve_shadowing_and_reverse_cleanup() {
    let dir = TestDir::new();
    for count in [0, 4, 5, 6, 12] {
        let mut source = String::from("fn select(x: i32) -> i32 ens: [result == 9] { let x = 3; ");
        for i in 0..count {
            source.push_str(&format!("let extra_{i} = x; "));
        }
        source.push_str("let x = 9; #[assert(x == 9)]; return x; }");
        dir.write("main.hue", &source);
        let checked = Session::one_shot().check(&dir.entry(), Settings::default());
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        let drops: Vec<_> = checked.functions[0].blocks[0]
            .instructions
            .iter()
            .filter_map(|i| {
                if let hue::ir::InstrKind::End(id) = i.kind {
                    Some(id)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(drops, (0..count + 3).rev().collect::<Vec<_>>());
    }
}

#[test]
fn duplicate_parameters_are_rejected_with_and_without_contracts() {
    let dir = TestDir::new();
    for extra in ["", "a:i32,b:i32,c:i32,d:i32,e:i32,f:i32,"] {
        for clauses in ["", "ens: [result == x]"] {
            dir.write(
                "main.hue",
                &format!("fn pick(x:i32,{extra}x:i32) -> i32 {clauses} {{ x }}"),
            );
            let checked = Session::one_shot().check(&dir.entry(), Settings::default());
            assert!(
                checked
                    .diagnostics
                    .iter()
                    .any(|d| d.code == "HUE-T002" && d.message.contains("duplicate parameter 'x'")),
                "{:?}",
                checked.diagnostics
            );
        }
    }
}

#[test]
fn early_cleanup_uses_return_value_before_drops() {
    let check = checked("assumed-allocation/heap_aliasing.hue", ASSUME_HEAP);
    let terminator = &check.functions[0].blocks[0].end;
    assert!(matches!(terminator, hue::ir::Terminator::Return(_)));
    let instructions = &check.functions[0].blocks[0].instructions;
    let capture = instructions
        .iter()
        .rposition(|i| matches!(i.kind, hue::ir::InstrKind::Live(..)))
        .unwrap();
    let cleanup = instructions
        .iter()
        .position(|i| matches!(i.kind, hue::ir::InstrKind::End(..)))
        .unwrap();
    assert!(capture < cleanup);

    let dir = TestDir::new();
    let source = fs::read_to_string(fixture("assumed-allocation/heap_aliasing.hue")).unwrap();
    dir.write(
        "main.hue",
        &format!("#[ensures(result == 15)]\n{source}"),
    );
    let verified = Session::default().check(&dir.entry(), ASSUME_HEAP);
    assert!(
        verified.diagnostics.is_empty(),
        "{:#?}",
        verified.diagnostics
    );
    assert!(
        verified.reports[0]
            .proven_sites
            .iter()
            .any(|site| site.code == "HUE-M009")
    );
}

#[test]
fn guard_and_compile_time_assert_discharge_bounds_contract() {
    let dir = TestDir::new();
    let source = r#"
        #[requires(i < items.len())]
        fn read_at(items: &[i32], i: usize) -> i32
        {
            items[i]
        }

        pub fn get(items: &[i32], i: usize) -> Option<i32> {
            if i >= items.len() {
                return None;
            }
            #[assert(i < items.len())]
            return read_at(items, i);
        }

        #[ensures(result == 0)] fn test() -> i32 {
            // The wrapper's absent path is verified, independently of call
            // result precision. This assertion uses a local known value.
            let items = [5, 10];
            get(&items, 2);
            let answer = 0;
            #[assert(answer == 0)]
            return answer;
        }
    "#;
    dir.write("main.hue", source);
    let check = Session::default().check(&dir.entry(), Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let assertion = source.find("#[assert(i < items.len())]").unwrap();
    assert!(check.reports[1].proven_sites.iter().any(|site| {
        site.code == "HUE-M009"
            && (assertion..assertion + "#[assert(i < items.len())]".len())
                .contains(&site.span.start)
    }));

    dir.write(
        "main.hue",
        &source.replace(
            "#[assert(i < items.len())]",
            "#[assert(i >= items.len())]",
        ),
    );
    let failed = Session::default().check(&dir.entry(), Settings::default());
    assert_eq!(failed.diagnostics[0].code, "HUE-M009");
    assert!(failed.diagnostics[0].message.contains("assertion"));
}

#[test]
fn assertions_and_calls_require_proven_contracts() {
    let dir = TestDir::new();
    dir.write(
        "main.hue",
        r#"
        #[requires(i < a.len())] fn low(a: &[i32], i: usize) -> i32 { a[i] }
        fn f(a: &[i32], i: usize) -> i32 {
            #[assert(i < a.len())] low(a, i)
        }
    "#,
    );
    let check = Session::default().check(&dir.entry(), Settings::default());
    assert_eq!(check.diagnostics.len(), 1);
    assert_eq!(check.diagnostics[0].code, "HUE-M009");
    assert_eq!(check.diagnostics[0].status.as_deref(), Some("UNPROVEN"));

    dir.write(
        "main.hue",
        r#"
        #[requires(i < a.len())] fn low(a: &[i32], i: usize) -> i32 { a[i] }
        fn f(a: &[i32], i: usize) -> i32 { low(a, i) }
    "#,
    );
    let check = Session::default().check(&dir.entry(), Settings::default());
    assert_eq!(check.diagnostics.len(), 1);
    assert_eq!(check.diagnostics[0].code, "HUE-M009");
    assert!(check.diagnostics[0].message.contains("precondition"));
}

#[test]
fn reaches_rejected_callees_only_on_live_paths_after_an_incremental_edit() {
    use hue::VerificationStatus;

    let dir = TestDir::new();
    let verified_source = r#"
        fn low() -> i32 { let items = [5]; items[0] }
        fn middle() -> i32 { low() }
        pub fn outer() -> i32 { middle() }
        fn unused() -> i32 { if false { low() } else { 0 } }
    "#;
    let rejected_source = verified_source.replace("items[0]", "items[1]");
    let settings = Settings::default();
    let mut session = Session::default();
    let entry = dir.entry();
    dir.write("main.hue", verified_source);
    assert!(session.check(&entry, settings).diagnostics.is_empty());

    dir.write("main.hue", &rejected_source);
    let edit = session.check(&entry, settings);
    let clean = Session::default().check(&entry, settings);
    assert_eq!(edit.diagnostics, clean.diagnostics);
    assert_eq!(edit.summaries, clean.summaries);
    for (id, code) in [(0, "HUE-M001"), (1, "HUE-M012"), (2, "HUE-M012")] {
        assert_eq!(edit.summaries[id].status, VerificationStatus::Rejected);
        assert!(edit.reports[id].diagnostics.iter().any(|d| d.code == code));
    }
    assert_eq!(edit.summaries[3].status, VerificationStatus::Verified);
    assert!(edit.reports[3].diagnostics.is_empty());

    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("verify")
        .arg(&entry)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let json = serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap();
    assert_eq!(json["status"], "REJECTED");
    assert!(json.get("waived").is_none());
    assert!(json["verification"][0].get("unsafe_fn").is_none());

    dir.write("main.hue", verified_source);
    let restored = session.check(&entry, settings);
    assert!(
        restored.diagnostics.is_empty(),
        "{:#?}",
        restored.diagnostics
    );
    assert!(
        restored
            .summaries
            .iter()
            .all(|summary| summary.status == VerificationStatus::Verified)
    );
}

#[test]
fn callee_first_summaries_prove_caller_postconditions_and_update_incrementally() {
    use hue::VerificationStatus;

    let dir = TestDir::new();
    let entry = dir.entry();
    let source = r#"
        fn top() -> i32 { middle() }
        #[ensures(result >= 0)] fn middle() -> i32 { leaf() }
        #[ensures(result >= 0)] fn leaf() -> i32 { 1 }
    "#;
    dir.write("main.hue", source);
    let mut session = Session::default();
    let settings = Settings::default();
    let first = session.check(&entry, settings);
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    assert_eq!(
        first.verification_layers,
        vec![vec![vec![2]], vec![vec![1]], vec![vec![0]]]
    );
    assert!(
        first
            .summaries
            .iter()
            .all(|summary| summary.status == VerificationStatus::Verified)
    );

    dir.write("main.hue", &source.replace("{ 1 }", "{ 1234 }"));
    let unchanged_summary = session.check(&entry, settings);
    assert!(unchanged_summary.diagnostics.is_empty());
    assert_eq!(unchanged_summary.summaries, first.summaries);
    assert_eq!(unchanged_summary.cache.hits, 2);
    assert_eq!(unchanged_summary.cache.misses, 1);

    dir.write("main.hue", &source.replace("{ 1 }", "{ -1 }"));
    let rejected = session.check(&entry, settings);
    let clean = Session::default().check(&entry, settings);
    assert_eq!(rejected.cache.misses, 3);
    assert_eq!(rejected.summaries, clean.summaries);
    assert_eq!(rejected.diagnostics, clean.diagnostics);
    assert!(
        rejected
            .summaries
            .iter()
            .all(|summary| summary.status == VerificationStatus::Rejected)
    );
    assert!(
        rejected
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "HUE-M012")
    );
}

#[test]
fn recursive_group_publishes_a_summary_to_outside_callers() {
    use hue::VerificationStatus;

    let dir = TestDir::new();
    dir.write(
        "main.hue",
        r#"
        fn entry(n: usize) -> bool { even(n) }
        fn even(n: usize) -> bool { if n == 0 { true } else { odd(n - 1) } }
        fn odd(n: usize) -> bool { if n == 0 { false } else { even(n - 1) } }
    "#,
    );
    let check = Session::default().check(&dir.entry(), Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert_eq!(
        check.verification_layers,
        vec![vec![vec![1, 2]], vec![vec![0]]]
    );
    assert!(
        check
            .summaries
            .iter()
            .all(|summary| summary.status == VerificationStatus::Verified)
    );
}

#[test]
fn a_changed_callee_effect_updates_the_callers_summary() {
    let dir = TestDir::new();
    let entry = dir.entry();
    let source = r#"
        fn f() -> i32 { leaf() }
        fn leaf() -> i32 { 1 }
    "#;
    dir.write("main.hue", source);
    let settings = Settings::default();
    let mut session = Session::default();
    let first = session.check(&entry, settings);
    assert!(!first.summaries[0].effects.may_read_pointee);

    dir.write(
        "main.hue",
        &source.replace("{ 1 }", "{ let x = 1; let p = &x; *p }"),
    );
    let updated = session.check(&entry, settings);
    assert!(updated.diagnostics.is_empty(), "{:#?}", updated.diagnostics);
    assert_eq!(updated.cache.misses, 2);
    assert!(updated.summaries[0].effects.may_read_pointee);
    assert!(!updated.functions[0].effects.may_read_pointee);
}

#[test]
fn native_proof_directives_verify_reads_and_keep_assertions_strict() {
    let checked = checked("valid/directives.hue", Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let first = &checked.reports[0];
    assert!(
        first
            .proven_sites
            .iter()
            .any(|site| site.code == "HUE-M001")
    );
    assert!(
        first
            .proven_sites
            .iter()
            .any(|site| site.code == "HUE-M009")
    );

    let dir = TestDir::new();
    dir.write(
        "main.hue",
        r#"
        fn missing(a: &[i32], i: usize) {
            #[assert(a[i] == 0)]
        }
    "#,
    );
    let check = Session::default().check(&dir.entry(), Settings::default());
    assert_eq!(check.diagnostics[0].code, "HUE-M001");

    dir.write(
        "main.hue",
        r#"
        fn invalid() {
            let array = [1, 2];
            let mut n = 0;
            #[invariant(n >= 0)]
            for x in array { n = -1; continue; }
        }
    "#,
    );
    let check = Session::default().check(&dir.entry(), Settings::default());
    assert!(
        check
            .diagnostics
            .iter()
            .any(|d| d.code == "HUE-M009" && d.message.contains("invariant"))
    );
}

#[test]
fn concrete_trait_contracts_verify_implementations_and_callers() {
    let good = checked("valid/trait_contracts.hue", Settings::default());
    assert!(good.diagnostics.is_empty(), "{:#?}", good.diagnostics);
    assert!(
        good.functions
            .iter()
            .any(|function| function.trait_contract.is_some())
    );

    let dir = TestDir::new();
    dir.write("main.hue", "trait Bad { #[requires(n)] fn f(n: i32); }");
    let bad_declaration = Session::default().check(&dir.entry(), Settings::default());
    assert_eq!(bad_declaration.diagnostics[0].code, "HUE-R010");

    let source = fs::read_to_string(fixture("valid/trait_contracts.hue")).unwrap();
    dir.write(
        "main.hue",
        &source.replace("get(&value, 4)", "get(&value, -4)"),
    );
    let check = Session::default().check(&dir.entry(), Settings::default());
    assert!(
        check
            .diagnostics
            .iter()
            .any(|d| d.code == "HUE-M009" && !d.related.is_empty())
    );

    dir.write(
        "main.hue",
        &source
            .replace("        number\n", "        -1\n")
            .replace("        number\r\n", "        -1\r\n"),
    );
    let check = Session::default().check(&dir.entry(), Settings::default());
    assert!(
        check
            .diagnostics
            .iter()
            .any(|d| d.code == "HUE-M009" && d.message.contains("Postcondition"))
    );

    dir.write(
        "main.hue",
        r#"
        trait Read { fn get(items: &[i32], i: usize) -> i32; }
        impl Read for i32 {
            fn get(items: &[i32], i: usize) -> i32 { items[i] }
        }
    "#,
    );
    let check = Session::default().check(&dir.entry(), Settings::default());
    assert_eq!(check.diagnostics[0].code, "HUE-M001");
    assert_eq!(check.summaries[0].status, hue::VerificationStatus::Rejected);
}

#[test]
fn compile_time_constants_use_checked_semantics_even_in_dead_code() {
    let good = checked("valid/compile_time.hue", Settings::default());
    assert!(good.diagnostics.is_empty(), "{:#?}", good.diagnostics);
    let bad = checked("invalid/comptime_function.hue", Settings::default());
    assert_eq!(bad.diagnostics[0].code, "HUE-C001");

    let dir = TestDir::new();
    dir.write("main.hue", "fn f() -> i32 { return 0; #(1 / 0) }");
    let check = Session::default().check(&dir.entry(), Settings::default());
    assert_eq!(check.diagnostics[0].code, "HUE-M007");
    assert_eq!(check.diagnostics[0].status.as_deref(), Some("VIOLATION"));
}

#[test]
fn allocator_selection_is_reachability_checked_and_invalidates_cached_proofs() {
    use hue::resolve::TargetKind;

    let dir = TestDir::new();
    let entry = dir.entry();
    let mut session = Session::default();
    let body = "@fn allocate() { let owned: @str = @\"é\"; #[assert(owned.len() == 2)] }";
    dir.write("main.hue", body);
    let hosted = session.check(&entry, ASSUME_HEAP);
    assert!(hosted.diagnostics.is_empty(), "{:#?}", hosted.diagnostics);
    assert_eq!(hosted.project.target, TargetKind::Hosted);

    let freestanding = format!("{body}\n#[target(freestanding)]");
    dir.write("main.hue", &freestanding);
    let missing = session.check(&entry, ASSUME_HEAP);
    assert_eq!(missing.type_cache.hits, 1);
    assert_eq!(missing.cache.misses, 1);
    assert_eq!(missing.diagnostics[0].code, "HUE-M013");

    dir.write(
        "main.hue",
        &format!("{freestanding}\n#[allocator(MyAllocator)]"),
    );
    let selected = session.check(&entry, ASSUME_HEAP);
    assert_eq!(selected.cache.misses, 1);
    assert_eq!(
        selected.project.allocator.as_ref().unwrap().path,
        ["MyAllocator"]
    );
    assert_eq!(selected.diagnostics[0].code, "HUE-M014");
    assert_eq!(selected.diagnostics[0].related.len(), 1);
    let clean = Session::default().check(&entry, ASSUME_HEAP);
    assert_eq!(selected.diagnostics, clean.diagnostics);

    dir.write(
        "main.hue",
        "#[target(freestanding)] fn f() { if false { @1; }; }",
    );
    let dead = session.check(&entry, Settings::default());
    assert!(dead.diagnostics.is_empty(), "{:#?}", dead.diagnostics);
}

#[test]
fn owned_text_views_follow_backing_lifetime() {
    let good = checked("assumed-allocation/owned_text.hue", ASSUME_HEAP);
    assert!(good.diagnostics.is_empty(), "{:#?}", good.diagnostics);
    let dir = TestDir::new();
    dir.write(
        "main.hue",
        r#"
        @fn stale() -> usize {
            let owned: @str = @"é";
            let view: &str = &owned;
            ~owned;
            view.len()
        }
    "#,
    );
    let check = Session::default().check(&dir.entry(), ASSUME_HEAP);
    assert_eq!(check.diagnostics[0].code, "HUE-M003");
    assert!(check.diagnostics[0].related.len() >= 3);
}

#[test]
fn inferred_contract_changes_invalidate_callers_and_match_clean_recheck() {
    let dir = TestDir::new();
    let entry = dir.entry();
    let source = fs::read_to_string(fixture("valid/inferred_contracts.hue")).unwrap();
    dir.write("main.hue", &source);
    let mut session = Session::default();
    let settings = Settings::default();

    let first = session.check(&entry, settings);
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    assert_eq!(
        first.inferred_contracts[0].as_deref(),
        Some("result == None || result.inner() < items.len()")
    );
    assert_eq!(first.inferred_contracts[2].as_deref(), Some("result == 2"));
    assert_eq!(session.check(&entry, settings).cache.hits, 4);

    dir.write(
        "main.hue",
        &source.replace("fn two() -> usize { 2 }", "fn two() -> usize { 3 }"),
    );
    let changed = session.check(&entry, settings);
    assert_eq!(changed.cache.misses, 2);
    assert_eq!(
        changed.inferred_contracts[2].as_deref(),
        Some("result == 3")
    );
    assert!(
        changed
            .diagnostics
            .iter()
            .any(|d| d.code == "HUE-M001" && d.status.as_deref() == Some("VIOLATION"))
    );
    let clean = Session::default().check(&entry, settings);
    assert_eq!(changed.inferred_contracts, clean.inferred_contracts);
    assert_eq!(changed.diagnostics, clean.diagnostics);

    dir.write(
        "main.hue",
        &source.replace("items.len() > 0", "items.len() >= 0"),
    );
    let unguarded = session.check(&entry, settings);
    assert!(unguarded.diagnostics.iter().any(|d| d.code == "HUE-M001"));
    assert_ne!(unguarded.inferred_contracts[0], first.inferred_contracts[0]);
}

#[test]
fn composed_contracts_do_not_survive_a_backing_rebind() {
    let dir = TestDir::new();
    let source = fs::read_to_string(fixture("valid/verification_composition.hue")).unwrap();
    dir.write(
        "main.hue",
        &format!(
            r#"{source}
        fn wrong(mut a: &[i32], other: &[i32]) -> Option<i32> {{
            let idx = first_index(a);
            let slot = &mut a;
            *slot = other;
            if idx != None {{
                return a[idx.inner()];
            }}
            None
        }}
    "#
        ),
    );
    let check = Session::default().check(&dir.entry(), Settings::default());
    let error = check
        .diagnostics
        .iter()
        .find(|d| d.code == "HUE-M001")
        .expect("rebound view must not inherit the old bound");
    assert_eq!(error.status.as_deref(), Some("UNPROVEN"));
    assert!(
        error
            .related
            .iter()
            .any(|line| line.message.contains("assign") || line.message.contains("writ"))
    );
}

#[test]
fn supported_proofs_and_trait_refinements_have_paired_fixtures() {
    for name in [
        "valid/verification_composition.hue",
        "valid/quantified.hue",
        "valid/trait_refinement.hue",
    ] {
        let result = checked(name, Settings::default());
        assert!(
            result.diagnostics.is_empty(),
            "{name}: {:#?}",
            result.diagnostics
        );
    }
    for (name, code, status) in [
        (
            "invalid/last_without_requirement.hue",
            "HUE-M007",
            "UNPROVEN",
        ),
        (
            "invalid/trait_stronger_requirement.hue",
            "HUE-R010",
            "UNPROVEN",
        ),
        ("invalid/false_postcondition.hue", "HUE-M009", "VIOLATION"),
        (
            "invalid/invariant_not_preserved.hue",
            "HUE-M009",
            "VIOLATION",
        ),
        ("invalid/unknown_assertion.hue", "HUE-M009", "UNPROVEN"),
        ("invalid/negative_index.hue", "HUE-M001", "VIOLATION"),
        (
            "invalid/quantified_counterexample.hue",
            "HUE-M009",
            "VIOLATION",
        ),
        ("invalid/quantified_symbolic.hue", "HUE-M092", "UNPROVEN"),
        ("invalid/alias_clobbers_fact.hue", "HUE-M006", "VIOLATION"),
    ] {
        let result = checked(name, Settings::default());
        let error = result
            .diagnostics
            .iter()
            .find(|d| d.code == code)
            .unwrap_or_else(|| panic!("{name}: {:#?}", result.diagnostics));
        assert_eq!(error.status.as_deref(), Some(status), "{name}");
        if name == "invalid/alias_clobbers_fact.hue" {
            assert!(!error.related.is_empty(), "{name}");
        }
    }
}

#[test]
fn planned_induction_programs_parse_and_fail_closed() {
    for (name, code) in [
        ("planned/fill_induction.hue", "HUE-M009"),
        ("planned/copy_prefix_induction.hue", "HUE-T012"),
    ] {
        let file = fixture(name);
        let text = fs::read_to_string(&file).unwrap();
        let (_, syntax_diagnostics) = hue::syntax::parse(0, &text);
        assert!(
            syntax_diagnostics.is_empty(),
            "{name}: {syntax_diagnostics:#?}"
        );
        let check = Session::default().check(&file, Settings::default());
        assert!(
            check
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == code),
            "{name}: {:#?}",
            check.diagnostics
        );
    }
}

#[test]
fn json_distinguishes_unsupported_proofs_from_concrete_violations() {
    let command = |name| {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .arg("verify")
            .arg(fixture(name))
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        result["diagnostics"][0].clone()
    };
    let unsupported = command("invalid/quantified_symbolic.hue");
    assert_eq!(unsupported["analysis_limit"], "UNSUPPORTED_ANALYSIS");
    let concrete = command("invalid/quantified_counterexample.hue");
    assert_eq!(concrete["status"], "VIOLATION");
    assert!(concrete["analysis_limit"].is_null());
    assert!(concrete["known"].to_string().contains("1"));
}

#[test]
fn staged_values_and_declarative_macros_pass_normal_verification() {
    for name in ["valid/staged_functions.hue", "valid/pattern_macros.hue"] {
        let result = checked(name, Settings::default());
        assert!(
            result.diagnostics.is_empty(),
            "{name}: {:#?}",
            result.diagnostics
        );
    }
    let expansion = checked("valid/pattern_macros.hue", Settings::default());
    assert!(
        expansion
            .project
            .expansions
            .iter()
            .any(|entry| entry.name == "twice")
    );
    assert!(expansion.project.expansions.len() >= 4);
}

#[test]
fn macro_import_hygiene_and_expansion_cache_follow_definitions() {
    let dir = TestDir::new();
    let entry = dir.entry();
    dir.write(
        "main.hue",
        r#"
        use definitions::add;
        use definitions::helper_value;
        fn one() -> i32 { #add(2) }
        #[ensures(result == 9)]
        fn two() -> i32 {
            let helper = 88;
            #helper_value()
        }
    "#,
    );
    let definitions = r#"
        pub fn helper() -> i32 { 9 }
        pub macro add { ($n: expr) => { $n + 1 } }
        pub macro helper_value { () => { helper() } }
    "#;
    dir.write("definitions.hue", definitions);

    let mut session = Session::default();
    let settings = Settings::default();
    let first = session.check(&entry, settings);
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    assert_eq!(first.project.expansion_cache_misses, 2);
    let expansion = first
        .project
        .expansions
        .iter()
        .find(|site| site.name == "helper_value")
        .unwrap();
    assert!(
        first.sources.files[expansion.generated_file]
            .text
            .contains("definitions")
    );
    let warm = session.check(&entry, settings);
    assert_eq!(warm.project.expansion_cache_hits, 2);
    assert_eq!(warm.project.expansion_cache_misses, 0);

    dir.write("definitions.hue", &definitions.replace("$n + 1", "$n + 3"));
    let edited = session.check(&entry, settings);
    assert!(edited.diagnostics.is_empty(), "{:#?}", edited.diagnostics);
    assert_eq!(edited.project.expansion_cache_hits, 1);
    assert_eq!(edited.project.expansion_cache_misses, 1);
    assert_eq!(edited.cache.misses, 1);
    let clean = Session::default().check(&entry, settings);
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert_eq!(
        edited
            .project
            .expansions
            .iter()
            .map(|site| &edited.sources.files[site.generated_file].text)
            .collect::<Vec<_>>(),
        clean
            .project
            .expansions
            .iter()
            .map(|site| &clean.sources.files[site.generated_file].text)
            .collect::<Vec<_>>(),
    );
}

#[test]
fn rejected_expansions_keep_source_origins_and_explain_match_failures() {
    for (name, code, generated) in [
        ("invalid/macro_type_error.hue", "HUE-T004", true),
        ("invalid/macro_memory_error.hue", "HUE-M001", true),
        ("invalid/macro_no_match.hue", "HUE-X002", false),
        ("invalid/macro_ambiguous.hue", "HUE-X003", false),
        ("invalid/macro_cycle.hue", "HUE-X005", true),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .arg("expand")
            .arg(fixture(name))
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{name}");
        let report = serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap();
        let error = &report["diagnostics"][0];
        assert_eq!(error["code"], code, "{name}");
        if generated {
            assert!(
                !report["expansions"].as_array().unwrap().is_empty(),
                "{name}"
            );
            assert!(
                error["expansion_trace"][0]["invocation"]["line"].is_number(),
                "{name}"
            );
            assert!(
                error["expansion_trace"][0]["definition"]["line"].is_number(),
                "{name}"
            );
        }
    }
}

#[test]
fn procedural_attributes_and_derivation_parse_and_fail_closed() {
    for (name, code) in [
        ("planned/procedural_query.hue", "HUE-X007"),
        ("planned/custom_derive.hue", "HUE-X011"),
        // Declaration-list attributes now run; interpolating a whole StructSyntax
        // is still unsupported and must fail closed at the quote site.
        ("planned/script_registration.hue", "HUE-X014"),
    ] {
        let path = fixture(name);
        let text = fs::read_to_string(&path).unwrap();
        let (_, syntax_errors) = hue::syntax::parse(0, &text);
        assert!(syntax_errors.is_empty(), "{name}: {syntax_errors:#?}");
        let result = Session::default().check(&path, Settings::default());
        assert!(
            result.diagnostics.iter().any(|d| d.code == code),
            "{name}: {:#?}",
            result.diagnostics
        );
    }
    let dir = TestDir::new();
    dir.write("main.hue", "macro derive { () => { 1 } }");
    let reserved = Session::default().check(&dir.entry(), Settings::default());
    assert!(
        reserved.diagnostics.iter().any(|d| d.code == "HUE-X009"),
        "{:#?}",
        reserved.diagnostics
    );
}

#[test]
fn comparison_assertions_prove_and_reject_at_compile_time() {
    let fixture = TestDir::new();
    for (assertion, expected) in [
        ("#[assert_eq(1, 2)];", "HUE-M009"),
        ("#[assert_ne(1, 1)];", "HUE-M009"),
        ("#[assert_eq(1)];", "HUE-P001"),
        ("#[assert_ne(1, 2, 3)];", "HUE-P001"),
    ] {
        fixture.write("main.hue", &format!("fn main() {{ {assertion} }}"));
        let result = Session::one_shot().check(&fixture.entry(), Settings::default());
        assert!(
            result
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == expected),
            "{assertion}: {:#?}",
            result.diagnostics,
        );
    }
    fixture.write(
        "main.hue",
        "fn main() { let score = 7; #[assert_eq(score, 7,)]; #[assert_ne(score, 0)]; }",
    );
    let result = Session::one_shot().check(&fixture.entry(), Settings::default());
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert_eq!(
        result.reports[0]
            .proven_sites
            .iter()
            .filter(|site| site.code == "HUE-M009")
            .count(),
        2
    );
}
