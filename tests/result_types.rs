use hue::{Check, Session, Settings};
use std::{fs, path::PathBuf, time::SystemTime};

struct Fixture(PathBuf);

impl Fixture {
    fn check(source: &str) -> Check {
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("hue-result-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let fixture = Self(dir);
        let path = fixture.0.join("main.hue");
        fs::write(&path, source).unwrap();
        Session::one_shot().check(&path, Settings::default())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn capacity_errors_can_be_handled_without_allocation_or_unchecked_extraction() {
    let checked = Fixture::check(
        r#"
        [#target: { freestanding }]
        use std::result::WriteResult;
        use std::result::buffer_too_small;
        use std::result::buffer_error;
        use std::result::written;
        use std::result::written_count;

        fn fill(out: &mut [i32]) -> WriteResult {
            if out.len() < 2 {
                return buffer_too_small(2, out.len());
            }
            out[0] = 10;
            out[1] = 20;
            written(2)
        }

        fn handle(out: &mut [i32]) -> usize {
            let outcome = fill(out);
            let failure = buffer_error(outcome);
            if failure != None {
                let detail = failure.inner();
                return detail.needed;
            }
            written_count(outcome) ?? 0
        }
        "#,
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    for (function, summary) in checked.functions.iter().zip(&checked.summaries) {
        if [
            "fill",
            "handle",
            "written",
            "buffer_too_small",
            "buffer_error",
            "written_count",
        ]
        .contains(&function.signature.name.as_str())
        {
            assert_eq!(summary.status, hue::VerificationStatus::Verified);
            assert_eq!(summary.allocation, hue::syntax::AllocationEffect::Free);
            assert!(!summary.effects.may_allocate);
        }
    }
}

#[test]
fn capacity_error_constructor_demands_proof_of_insufficient_capacity() {
    let checked = Fixture::check(
        r#"
        use std::result::WriteResult;
        use std::result::buffer_too_small;

        fn impossible() -> WriteResult {
            buffer_too_small(2, 3)
        }
        "#,
    );
    let error = checked.diagnostics.first().expect("rejected false error");
    assert_eq!(error.code, "HUE-M009");
    assert_eq!(error.status.as_deref(), Some("VIOLATION"));
    assert!(
        error
            .required
            .iter()
            .any(|condition| condition.contains("actual < needed"))
    );
}

#[test]
fn write_result_variants_are_package_visible_and_extraction_requires_presence() {
    let forged = Fixture::check(
        r#"
        use std::result::WriteResult;

        fn forge() -> WriteResult {
            WriteResult::Written(99)
        }
        "#,
    );
    assert!(
        forged
            .diagnostics
            .iter()
            .any(|error| { error.code == "HUE-T002" && error.message.contains("package-visible") })
    );
    let unchecked = Fixture::check(
        r#"
        use std::result::WriteResult;
        use std::result::BufferTooSmall;
        use std::result::buffer_error;

        fn unchecked(outcome: WriteResult) -> BufferTooSmall {
            buffer_error(outcome).inner()
        }
        "#,
    );
    assert!(
        unchecked
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M006" && error.status.as_deref() == Some("UNPROVEN")),
        "{:#?}",
        unchecked.diagnostics
    );
}
