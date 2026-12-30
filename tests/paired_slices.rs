use hue::{Check, Session, Settings, VerificationStatus, native};
use std::path::Path;

const SOURCE: &str = include_str!("../examples/paired_slices/main.hue");

fn check(source: &str) -> Check {
    Session::one_shot().check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/paired_slices/main.hue"),
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

#[test]
fn paired_reads_verify_without_unrolling_runtime_lengths() {
    let result = check(SOURCE);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    for function in ["dot_equal", "dot_common", "accumulate"] {
        let id = result
            .project
            .functions
            .iter()
            .position(|f| f.function.name == function)
            .unwrap();
        assert_eq!(result.summaries[id].status, VerificationStatus::Verified);
        assert!(
            result.reports[id].states < 16,
            "{function}: {} states",
            result.reports[id].states
        );
    }
    assert!(native::emit(&result).is_ok());
}

#[test]
fn paired_reads_reject_the_missing_fact_at_the_access() {
    for (edited, access) in [
        (
            SOURCE.replace("if left.len() != right.len() { return None; }", ""),
            "right[i]",
        ),
        (
            SOURCE.replace(
                "result <= left.len(), result <= right.len()",
                "result <= left.len()",
            ),
            "right[i]",
        ),
        (
            SOURCE.replace(
                "result <= left.len(), result <= right.len()",
                "result <= right.len()",
            ),
            "left[i]",
        ),
        (
            SOURCE.replacen("left[i] * right[i]", "left[i] * right[i + 1]", 1),
            "right[i + 1]",
        ),
    ] {
        assert_ne!(edited, SOURCE);
        let result = check(&edited);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| { d.code == "HUE-M001" && &edited[d.span.start..d.span.end] == access }),
            "{access}: {:#?}",
            result.diagnostics
        );
        assert!(native::emit(&result).is_err());
        #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
        assert!(native::emit_cranelift(&result, false, false).is_err());
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn paired_reads_have_no_extra_branches_in_cranelift() {
    let result = check(SOURCE);
    for release in [false, true] {
        let ir = native::emit_cranelift(&result, release, true)
            .unwrap()
            .code
            .ir
            .unwrap();
        for (name, branches) in [("dot_equal", 2), ("dot_common", 1), ("accumulate", 2)] {
            let body = ir
                .split_once(&format!("; {name} ("))
                .unwrap()
                .1
                .split("\n; ")
                .next()
                .unwrap();
            assert_eq!(body.matches("brif ").count(), branches, "{body}");
            assert!(!body.contains("trap"), "{body}");
        }
    }
}

#[test]
fn writes_require_the_length_guard_and_disjoint_views() {
    let unmatched = SOURCE.replace("if dst.len() != src.len() { return false; }", "");
    assert_ne!(unmatched, SOURCE);
    let check_missing = check(&unmatched);
    assert!(
        check_missing
            .diagnostics
            .iter()
            .any(|d| { d.code == "HUE-M001" && &unmatched[d.span.start..d.span.end] == "src[i]" }),
        "{:#?}",
        check_missing.diagnostics
    );
    let overlap = SOURCE.replace("lanes[0..3], lanes[3..6]", "lanes[0..3], lanes[2..5]");
    let check_overlap = check(&overlap);
    assert!(
        check_overlap.diagnostics.iter().any(|d| {
            d.code == "HUE-M009"
                && &overlap[d.span.start..d.span.end] == "accumulate(lanes[0..3], lanes[2..5])"
        }),
        "{:#?}",
        check_overlap.diagnostics
    );
    for rejected in [&check_missing, &check_overlap] {
        assert!(native::emit(rejected).is_err());
        #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
        assert!(native::emit_cranelift(rejected, false, false).is_err());
    }
}

#[test]
fn paired_loops_have_only_source_branches_in_generated_c() {
    let result = check(SOURCE);
    let generated = native::emit(&result).unwrap().units.join("\n");
    for (name, branches) in [("dot_equal", 2), ("dot_common", 1), ("accumulate", 2)] {
        let id = result
            .project
            .functions
            .iter()
            .position(|f| f.function.name == name)
            .unwrap();
        let symbol = format!(" hue_f{id}(");
        let definition = generated
            .lines()
            .find(|line| line.contains(&symbol) && line.ends_with(" {"))
            .unwrap_or_else(|| panic!("definition of {name} not found"));
        let body = generated
            .split_once(definition)
            .unwrap()
            .1
            .split("\n}\n}")
            .next()
            .unwrap();
        assert_eq!(body.matches("if (").count(), branches, "{body}");
        assert!(
            !body.contains("abort(") && !body.contains("trap("),
            "{body}"
        );
    }
}

#[test]
fn window_diagnostic_reports_only_the_missing_bound() {
    let edited = SOURCE.replace("if offset > left.len() { return None; }", "");
    assert_ne!(edited, SOURCE);
    let result = check(&edited);
    let diagnostic = result
        .diagnostics
        .iter()
        .find(|d| {
            d.code == "HUE-M001" && &edited[d.span.start..d.span.end] == "left[offset..left.len()]"
        })
        .expect("window bounds diagnostic");
    assert_eq!(diagnostic.required, ["offset <= left.len()"]);
}
