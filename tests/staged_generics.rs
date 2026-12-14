use hue::{Check, Session, Settings, native};
use std::path::Path;

const SOURCE: &str = include_str!("../examples/staged_generics/main.hue");

fn check(session: &mut Session, source: &str) -> Check {
    session.check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/staged_generics/main.hue"),
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

#[test]
fn generic_ranges_and_array_specializations_emit_no_control_flow_for_staging() {
    let result = check(&mut Session::one_shot(), SOURCE);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let functions: Vec<_> = result
        .functions
        .iter()
        .filter(|f| {
            f.signature.name.contains("Select") || f.signature.name.ends_with("last_of_three")
        })
        .collect();
    assert_eq!(functions.len(), 4);
    for f in functions {
        assert!(
            f.blocks
                .iter()
                .all(|block| !matches!(block.end, hue::ir::Terminator::Branch { .. })),
            "{} contains a runtime branch for staged control",
            f.signature.name,
        );
    }
    assert!(native::emit(&result).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&result, false, false).is_ok());
}

#[test]
fn generated_memory_accesses_and_stage_inputs_are_still_checked() {
    let source = SOURCE.replace("\r\n", "\n");
    let mut session = Session::default();
    assert!(check(&mut session, &source).diagnostics.is_empty());
    for (from, to, code) in [
        ("#for i in 1..LANES", "#for i in 1..4", "HUE-M001"),
        ("#for i in 1..LANES", "#for i in 1..items.len()", "HUE-C002"),
        ("#for i in 1..LANES", "#for i in 1..1026", "HUE-C002"),
        (
            "#if self.len() == 2 && size_of::<T>() == 4",
            "#if self[0] == self[1]",
            "HUE-C002",
        ),
        (
            "self[1]\n        } #else",
            "self[2]\n        } #else",
            "HUE-M001",
        ),
    ] {
        assert!(source.contains(from));
        let changed = source.replace(from, to);
        let cold = check(&mut Session::one_shot(), &changed);
        let warm = check(&mut session, &changed);
        assert_eq!(cold.diagnostics, warm.diagnostics);
        assert!(
            warm.diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == code),
            "{to}: {:#?}",
            warm.diagnostics
        );
        assert!(native::emit(&warm).is_err());
        assert!(check(&mut session, &source).diagnostics.is_empty());
    }
}

#[test]
fn unchosen_arm_is_not_type_checked_and_unrolling_matches_manual_code() {
    let source = SOURCE.replace("\r\n", "\n");
    let mut session = Session::default();
    let staged = source.replace(
        "    let mut result = items[0];",
        "    let mut result = #if true { items[0] } #else { not_a_hue_value };",
    );
    let result = check(&mut session, &staged);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let ordinary = staged.replace("#if true { items[0] } #else", "if true { items[0] } else");
    assert!(
        check(&mut session, &ordinary)
            .diagnostics
            .iter()
            .any(|d| d.code == "HUE-T002")
    );

    let handwritten = source.replace(
        "    #for i in 1..LANES {\n        result = items[i];\n    }",
        "    result = items[1];\n    result = items[2];",
    );
    assert_ne!(source, handwritten);
    let generated = check(&mut session, &source);
    let original = check(&mut session, &handwritten);
    assert!(
        original.diagnostics.is_empty(),
        "{:#?}",
        original.diagnostics
    );
    assert_eq!(
        native::emit(&generated).unwrap().units,
        native::emit(&original).unwrap().units
    );
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    for release in [false, true] {
        let generated = native::emit_cranelift(&generated, release, true).unwrap();
        let original = native::emit_cranelift(&original, release, true).unwrap();
        assert_eq!(generated.code.bytes, original.code.bytes);
    }
}
