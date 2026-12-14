use hue::{Check, Session, Settings, VerificationStatus, native};
use std::path::Path;

const SOURCE: &str = include_str!("../examples/staged_binary_reader/main.hue");

fn check(session: &mut Session, source: &str) -> Check {
    session.check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/staged_binary_reader/main.hue"),
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

#[test]
fn warm_layout_edits_recheck_the_decoder() {
    let mut session = Session::default();
    let good = check(&mut session, SOURCE);
    assert!(good.diagnostics.is_empty(), "{:#?}", good.diagnostics);
    assert!(
        good.summaries
            .iter()
            .all(|s| s.status == VerificationStatus::Verified)
    );
    let warm = check(&mut session, SOURCE);
    assert_eq!(warm.cache.hits, good.summaries.len());
    assert_eq!(warm.summaries, good.summaries);

    // Keep the macro invocation the same, but change the staged callee's body.
    // A stale expansion would retain the old minimum size of eight.
    let too_short = SOURCE.replace("    sequence + 4\n", "    sequence + 3\n");
    assert_ne!(too_short, SOURCE);
    let edited = check(&mut session, &too_short);
    let cold = check(&mut Session::one_shot(), &too_short);
    assert_eq!(edited.diagnostics, cold.diagnostics);
    assert!(
        edited.diagnostics.iter().any(|d| {
            d.code == "HUE-M001" && &too_short[d.span.start..d.span.end] == "bytes[sequence_at + 3]"
        }),
        "{:#?}",
        edited.diagnostics
    );
    assert!(native::emit(&edited).is_err());

    let restored = check(&mut session, SOURCE);
    assert!(
        restored.diagnostics.is_empty(),
        "{:#?}",
        restored.diagnostics
    );
    assert_eq!(restored.summaries, good.summaries);
}

#[test]
fn invalid_schema_and_unguarded_input_fail_for_different_reasons() {
    let bad_layout = SOURCE.replace("#wire_layout[$slot, 2, 4]", "#wire_layout[$slot, 2, 3]");
    assert_ne!(bad_layout, SOURCE);
    let layout = check(&mut Session::one_shot(), &bad_layout);
    assert!(
        layout.diagnostics.iter().any(|d| {
            d.code == "HUE-M009"
                && d.contradiction
                && d.message.contains("compile-time call")
                && d.related.iter().any(|r| r.message.contains("wire_layout"))
        }),
        "{:#?}",
        layout.diagnostics
    );

    let no_guard = SOURCE.replace("    if bytes.len() < required { return None; }\n", "");
    assert_ne!(no_guard, SOURCE);
    let input = check(&mut Session::one_shot(), &no_guard);
    assert!(
        input.diagnostics.iter().any(|d| {
            d.code == "HUE-M001" && no_guard[d.span.start..d.span.end].starts_with("bytes[")
        }),
        "{:#?}",
        input.diagnostics
    );

    for rejected in [&layout, &input] {
        assert!(native::emit(rejected).is_err());
        #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
        assert!(native::emit_cranelift(rejected, false, false).is_err());
    }
}

#[test]
fn emitted_c_has_one_length_check_and_no_layout_function() {
    let result = check(&mut Session::one_shot(), SOURCE);
    let code = native::emit(&result).unwrap().units.join("\n");
    assert!(!code.contains("hue_f0("), "{code}");
    let definition = code
        .lines()
        .find(|line| line.contains(" hue_f1(") && line.ends_with(" {"))
        .expect("generated decoder");
    let body = code
        .split_once(definition)
        .unwrap()
        .1
        .split("\n}\n}")
        .next()
        .unwrap();
    assert_eq!(body.matches("if (").count(), 1, "{body}");
    assert!(
        !body.contains("abort(") && !body.contains("trap(") && !body.contains(" / "),
        "{body}"
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn cranelift_has_one_guard_followed_by_seven_byte_loads() {
    let result = check(&mut Session::one_shot(), SOURCE);
    for release in [false, true] {
        let ir = native::emit_cranelift(&result, release, true)
            .unwrap()
            .code
            .ir
            .unwrap();
        assert!(!ir.contains("; wire_layout ("), "{ir}");
        let decoder = ir
            .split_once("; decode_header (")
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap();
        assert_eq!(decoder.matches("brif ").count(), 1, "{decoder}");
        assert_eq!(decoder.matches("load.i8 ").count(), 7, "{decoder}");
        assert!(
            decoder.find("brif ") < decoder.find("load.i8 "),
            "{decoder}"
        );
        assert!(
            !decoder.contains("trap") && !decoder.contains("udiv") && !decoder.lines().any(|line| line.trim_start().starts_with("call ") || line.contains(" = call ")),
            "{decoder}"
        );
    }
}
