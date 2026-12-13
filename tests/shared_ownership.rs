use hue::{Session, Settings, VerificationStatus};
use std::{fs, path::Path, process::Command};

const HOSTED: Settings = Settings {
    assume_allocation_success: true,
};

#[test]
fn shared_lifetimes_check_with_the_explicit_heap_premise() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/assumed-allocation/shared_ownership.hue");
    let mut session = Session::default();
    let accepted = session.check(&example, HOSTED);
    assert!(
        accepted.diagnostics.is_empty(),
        "{:#?}",
        accepted.diagnostics
    );
    for summary in accepted.summaries.iter().take(3) {
        assert_eq!(summary.status, VerificationStatus::Verified);
        assert!(summary.assumes_allocation_success);
        assert!(summary.effects.may_allocate && summary.effects.may_deallocate);
        assert!(!summary.effects.may_resize);
    }
    let warm = session.check(&example, HOSTED);
    assert_eq!(warm.cache.misses, 0);
    assert_eq!(warm.summaries, accepted.summaries);
    let strict = session.check(&example, Settings::default());
    assert_eq!(strict.diagnostics.len(), 4, "{:#?}", strict.diagnostics);
    assert!(
        strict
            .diagnostics
            .iter()
            .all(|error| error.code == "HUE-M010")
    );
}

#[test]
fn invalid_shared_lifetimes_report_program_origins_in_json() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fail");
    for (file, code, event) in [
        (
            "shared_expired_pointer.hue",
            "HUE-M003",
            "Final strong owner released here",
        ),
        (
            "shared_expired_upgrade.hue",
            "HUE-M006",
            "Final strong owner released here",
        ),
        ("shared_move_invalid.hue", "HUE-M003", "Value moved here"),
        (
            "shared_payload_cleanup.hue",
            "HUE-M003",
            "Allocation destroyed here",
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .args(["verify", "--json", "--assume-allocation-success"])
            .arg(root.join(file))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let diagnostics = json["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 1, "{json:#}");
        let error = &diagnostics[0];
        assert_eq!(error["code"], code);
        assert_eq!(error["status"], "VIOLATION");
        let related = error["related"].as_array().unwrap();
        assert!(
            related.iter().any(|site| site["message"] == event),
            "{error:#}"
        );
        if file == "shared_expired_pointer.hue" {
            assert!(
                related
                    .iter()
                    .any(|site| site["message"] == "Pointer created here")
            );
            assert_eq!(error["location"]["line"], 9);
        }
    }
}

#[test]
fn changing_release_order_rechecks_the_pointer_lifetime() {
    let path = std::env::temp_dir().join(format!("hue-shared-release-{}.hue", std::process::id()));
    let mut session = Session::default();
    let original = include_str!("fail/shared_expired_pointer.hue").replace("\r\n", "\n");
    let live = original.replace("    ~owner;\n    *copy;", "    *copy;\n    ~owner;");
    assert_ne!(live, original, "the live case must read before release");
    fs::write(&path, live).unwrap();
    let before = session.check(&path, HOSTED);
    assert!(before.diagnostics.is_empty(), "{:#?}", before.diagnostics);
    assert_eq!(session.check(&path, HOSTED).cache.misses, 0);

    fs::write(&path, original).unwrap();
    let edited = session.check(&path, HOSTED);
    let clean = Session::default().check(&path, HOSTED);
    fs::remove_file(&path).unwrap();
    assert_eq!(edited.cache.misses, 1);
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert_eq!(edited.summaries, clean.summaries);
    assert_eq!(edited.diagnostics[0].code, "HUE-M003");
}

#[test]
fn shared_modes_effects_and_unverified_boundaries_are_checked() {
    let path = std::env::temp_dir().join(format!("hue-shared-effects-{}.hue", std::process::id()));
    let mut session = Session::default();
    let mut cases = Vec::new();
    for (body, expected) in [
        ("@fn create() { Shared::local(42); }", "HUE-T018"),
        ("fn create() { Shared::local@(42); }", "HUE-M018"),
        (
            "[#target: { freestanding }] @fn create() { Shared::atomic@(42); }",
            "HUE-M013",
        ),
        (
            "@fn use_owner() { let a = Shared::local@(42); a.share@(); }",
            "HUE-T019",
        ),
        (
            "@fn use_observer() { let a = Shared::local@(42); let b = a.watch(); b.upgrade@(); }",
            "HUE-T019",
        ),
        (
            "@fn wrong_mode() { let a: Shared<i32, Atomic> = Shared::local@(42); }",
            "HUE-T004",
        ),
        (
            "@fn embed() { let a = Shared::local@(1); Shared::local@(a); }",
            "HUE-T015",
        ),
        ("fn transfer(owner: Shared<i32, Local>) {}", "HUE-M090"),
        (
            "@fn escape() -> Shared<i32, Local> { Shared::local@(42) }",
            "HUE-M090",
        ),
    ] {
        let source = format!(
            "use std::memory::Shared; use std::memory::Local; use std::memory::Atomic;\n{body}"
        );
        fs::write(&path, source).unwrap();
        let checked = session.check(&path, HOSTED);
        cases.push((body, expected, checked.diagnostics));
    }
    fs::remove_file(&path).unwrap();
    for (source, expected, diagnostics) in cases {
        assert_eq!(diagnostics.len(), 1, "{source}: {diagnostics:#?}");
        assert_eq!(diagnostics[0].code, expected, "{source}: {diagnostics:#?}");
    }
}
