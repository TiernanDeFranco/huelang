use hue::{Check, Session, Settings};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn fixture(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(relative)
}

fn assert_std_sources(check: &Check, expected: &[&str]) {
    let project = &check.project;
    let mut actual: Vec<_> = (0..project.modules.len())
        .filter(|&id| project.is_std_module(id) && project.module_source(id).is_some())
        .map(|id| project.qualified_module(id))
        .collect();
    actual.sort();
    assert_eq!(actual, expected);
}

#[test]
fn std_math_example_verifies_with_only_the_math_module() {
    let check = Session::default().check(
        &fixture("../examples/valid/std_math.hue"),
        Settings::default(),
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert_std_sources(&check, &["std::lib", "std::math"]);
}

#[test]
fn scalar_simd_and_dense_storage_references_are_verified_without_std() {
    for relative in [
        "../examples/dense_storage/main.hue",
        "../examples/simd_reference/main.hue",
    ] {
        let check = Session::default().check(&fixture(relative), Settings::default());
        assert!(
            check.diagnostics.is_empty(),
            "{relative}: {:#?}",
            check.diagnostics
        );
        assert_std_sources(&check, &[]);
    }
}

#[test]
fn replacement_std_keeps_implicit_impls_outside_the_imported_module() {
    let root = std::env::temp_dir().join(format!("hue-std-override-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    let library = root.join("custom");
    fs::create_dir(&library).unwrap();
    fs::write(library.join("lib.hue"), "export fn value() -> i32 { 1 }").unwrap();
    fs::write(
        library.join("elsewhere.hue"),
        "export trait Echo { export fn echo(self) -> i32; }
         impl Echo for i32 { fn echo(self) -> i32 { self } }",
    )
    .unwrap();
    let entry = root.join("main.hue");
    for input in [
        "use std::lib::value; fn main() -> i32 { value().echo() }",
        "fn f(std: i32) -> i32 { std.echo() } fn main() -> i32 { f(0) }",
    ] {
        fs::write(&entry, input).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&root)
            .env("HUE_STD_PATH", &library)
            .arg("verify")
            .arg(&entry)
            .arg("--clean")
            .output()
            .unwrap();
        assert!(output.status.success(), "{input}: {output:?}");
    }
}

#[test]
fn source_library_pass_cases_and_negative_obligations() {
    for (relative, expected) in [
        (
            "pass/std_freestanding.hue",
            &["std::array", "std::lib", "std::option", "std::string"][..],
        ),
        (
            "pass/inferred_and_staged_std.hue",
            &["std::lib", "std::primitive"],
        ),
        (
            "../examples/valid/std_inline_buffer.hue",
            &["std::collections", "std::collections::buffer", "std::lib"],
        ),
        ("../examples/data_stacks", &["std::array", "std::lib"]),
    ] {
        let check = Session::default().check(&fixture(relative), Settings::default());
        assert!(
            check.diagnostics.is_empty(),
            "{relative}: {:#?}",
            check.diagnostics
        );
        assert_std_sources(&check, expected);
    }
    for (relative, code) in [
        ("fail/std_hosted_capability.hue", "HUE-R004"),
        ("fail/inferred_caller_bound.hue", "HUE-M009"),
    ] {
        let check = Session::default().check(&fixture(relative), Settings::default());
        assert_eq!(
            check.diagnostics[0].code, code,
            "{relative}: {:#?}",
            check.diagnostics
        );
        if relative.contains("inferred") {
            let diagnostic = &check.diagnostics[0];
            assert_eq!(
                check.inferred_requirements[0].as_deref(),
                Some("i < items.len()")
            );
            assert_eq!(diagnostic.status.as_deref(), Some("VIOLATION"));
            assert!(diagnostic.required[0].contains("i < items.len()"));
            assert!(diagnostic.related[0].message.contains("inferred"));
        }
    }
}

#[test]
fn library_call_json_points_at_source_contract_and_reports_known_values() {
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("verify")
        .arg(fixture("diagnostics/std_call_bound.hue"))
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let diagnostic = &result["diagnostics"][0];
    assert_eq!(diagnostic["code"], "HUE-M009");
    assert_eq!(diagnostic["status"], "VIOLATION");
    assert!(
        diagnostic["required"][0]
            .as_str()
            .unwrap()
            .contains("i < items.len()")
    );
    let known = diagnostic["known"][0].as_str().unwrap();
    assert!(
        known.contains("i = 3") && known.contains("items.len() = 3"),
        "{known}"
    );
    assert!(
        diagnostic["related"][0]["location"]["path"]
            .as_str()
            .unwrap()
            .ends_with("array.hue")
    );
    assert_eq!(
        diagnostic["related"][0]["location"]["source_line"],
        "    req: [i < items.len()]"
    );
}

#[test]
fn standard_proofs_rebase_between_projects_and_incremental_diagnostics_match() {
    let settings = Settings::default();
    let mut session = Session::default();
    // Same std closure, but fewer application functions before the library.
    let first = session.check_edited_entry(
        &fixture("incremental/prime.hue"),
        settings,
        &Default::default(),
        "use std::array::get_i32; fn first() -> i32 { let a = [1, 2]; get_i32(&a, 1) }".into(),
    );
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    assert_std_sources(&first, &["std::array", "std::lib"]);
    assert!(first.std_cache.misses > 0);

    let id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("hue-library-cache-{}-{id}", std::process::id()));
    fs::create_dir(&root).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    for name in ["main.hue", "helper.hue"] {
        fs::copy(fixture(&format!("incremental/{name}")), root.join(name)).unwrap();
    }
    let entry = root.join("main.hue");
    let reused = session.check(&entry, settings);
    assert!(reused.diagnostics.is_empty(), "{:#?}", reused.diagnostics);
    assert_std_sources(&reused, &["std::array", "std::lib"]);
    assert_eq!(reused.std_portable_hits, first.std_cache.misses);
    assert_eq!(reused.std_cache.misses, 0);
    assert!(reused.cache.misses >= 3);
    let clean = Session::default().check(&entry, settings);
    assert_eq!(reused.summaries, clean.summaries);
    for (actual, expected) in reused.reports.iter().zip(&clean.reports) {
        assert_eq!(actual.proven_sites, expected.proven_sites);
        assert_eq!(actual.reached_calls, expected.reached_calls);
        assert_eq!(actual.states, expected.states);
    }

    fs::write(
        root.join("helper.hue"),
        "export fn index() -> usize { 3 }\n",
    )
    .unwrap();
    let invalid = session.check(&entry, settings);
    let clean_invalid = Session::default().check(&entry, settings);
    assert_eq!(invalid.diagnostics, clean_invalid.diagnostics);
    assert_eq!(invalid.diagnostics[0].code, "HUE-M009");
    assert_eq!(invalid.cache.misses, 2);
    assert_eq!(invalid.std_cache.misses, 0);

    let edit = include_str!("incremental/prime.hue");
    let changed = session.check_edited_entry(&entry, settings, &Default::default(), edit.into());
    let fresh = Session::check_entry_text(&entry, settings, &Default::default(), edit.into());
    assert!(changed.diagnostics.is_empty(), "{:#?}", changed.diagnostics);
    assert_std_sources(&changed, &["std::lib", "std::primitive"]);
    assert_eq!(changed.std_portable_hits, 0);
    assert_eq!(changed.summaries, fresh.summaries);
    assert_eq!(changed.diagnostics, fresh.diagnostics);
}

#[test]
fn portable_std_proofs_exclude_foreign_wrappers_and_preserve_caller_trust() {
    let source = r#"
use std::fs::read_all;
use std::ffi::CStr;
@fn main() {
    let mut data: [u8; 4] = [0, 0, 0, 0];
    let _transfer = read_all@(CStr::literal("asset.bin"), &mut data);
}
"#;
    let mut session = Session::default();
    session.explain_cache(true);
    for (index, path) in ["incremental/prime.hue", "incremental/main.hue"]
        .into_iter()
        .enumerate()
    {
        let check = session.check_edited_entry(
            &fixture(path),
            Settings::default(),
            &Default::default(),
            source.into(),
        );
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
        assert_std_sources(&check, &["std::ffi", "std::fs", "std::lib", "std::result"]);
        assert!(check.assumes_foreign_contracts());
        if index == 1 {
            assert!(check.std_portable_hits > 0);
        }
        for name in ["main", "read_all", "hue_fs_open"] {
            let id = check
                .functions
                .iter()
                .find(|f| f.signature.name == name)
                .unwrap()
                .id;
            if name == "hue_fs_open" {
                assert_eq!(
                    check.summaries[id].status,
                    hue::VerificationStatus::Declared
                );
            } else {
                assert!(check.summaries[id].assumes_foreign_contracts, "{name}");
            }
            assert_eq!(check.cache_decisions[id], "cold", "{name}");
        }
    }
}

#[test]
fn fixed_capacity_slot_map_checks_reuse_aliasing_and_call_effects() {
    let settings = Settings::default();
    let mut session = Session::default();
    for path in [
        fixture("pass/slot_map.hue"),
        fixture("../examples/valid/slot_map.hue"),
    ] {
        let check = session.check(&path, settings);
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
        assert!(
            check
                .summaries
                .iter()
                .zip(&check.project.functions)
                .filter(|(_, entry)| !check.project.is_std_module(entry.module))
                .all(|(summary, _)| {
                    summary.allocation == hue::syntax::AllocationEffect::Free
                        && !summary.effects.may_allocate
                        && !summary.assumes_allocation_success
                })
        );
    }
    for (path, code, status) in [
        ("fail/slot_map_stale_key.hue", "HUE-M006", Some("VIOLATION")),
        (
            "fail/slot_map_effect_invalidation.hue",
            "HUE-M006",
            Some("UNPROVEN"),
        ),
        (
            "fail/slot_map_pointer_after_move.hue",
            "HUE-M003",
            Some("VIOLATION"),
        ),
        ("fail/slot_map_owning_payload.hue", "HUE-T015", None),
    ] {
        let check = session.check(&fixture(path), settings);
        assert_eq!(check.diagnostics.len(), 1, "{:#?}", check.diagnostics);
        assert_eq!(check.diagnostics[0].code, code);
        assert_eq!(check.diagnostics[0].status.as_deref(), status);
    }
}

#[test]
fn slot_map_incremental_effect_changes_invalidate_caller_facts() {
    let mut path = std::env::temp_dir();
    path.push(format!("hue-slot-effect-{}.hue", std::process::id()));
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let _cleanup = Cleanup(path.clone());
    let settings = Settings::default();
    let mut session = Session::default();
    let mutating = include_str!("fail/slot_map_effect_invalidation.hue");
    let readonly = mutating.replace("(*items).take(key);", "(*items).get(key);");
    fs::write(&path, readonly).unwrap();
    let first = session.check(&path, settings);
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    let warm = session.check(&path, settings);
    assert_eq!(warm.cache.misses, 0);
    fs::write(&path, mutating).unwrap();
    let edited = session.check(&path, settings);
    let clean = Session::default().check(&path, settings);
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert_eq!(edited.summaries, clean.summaries);
    assert_eq!(edited.diagnostics.len(), 1);
    assert_eq!(edited.diagnostics[0].code, "HUE-M006");
    assert_eq!(edited.diagnostics[0].status.as_deref(), Some("UNPROVEN"));
}
