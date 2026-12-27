use hue::{Check, Session, Settings, VerificationStatus, native};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const EXAMPLE: &str = include_str!("../examples/symbolic_loop/main.hue");

struct Project(PathBuf);

impl Project {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!(
            "hue-symbolic-{}-{nonce}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let project = Self(root);
        project.write(source);
        project
    }

    fn write(&self, source: &str) {
        fs::write(self.0.join("main.hue"), source).unwrap();
    }

    fn check(&self, session: &mut Session) -> Check {
        session.check(&self.0.join("main.hue"), Settings::default())
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn proves_a_symbolic_fill_with_constant_verification_work() {
    let project = Project::new(EXAMPLE);
    let mut session = Session::default();
    let first = project.check(&mut session);
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);
    assert_eq!(first.summaries[0].status, VerificationStatus::Verified);
    assert!(
        first.reports[0].states <= 8,
        "the proof should not unroll the runtime slice length: {} states",
        first.reports[0].states
    );
    assert!(
        first.reports[0]
            .proven_sites
            .iter()
            .any(|site| site.code == "HUE-M001")
    );
    assert!(
        first.proven_branches(0).is_empty(),
        "the runtime loop guard must remain dynamic"
    );
    let warm = project.check(&mut session);
    assert_eq!(warm.cache.hits, 2);
    assert_eq!(warm.summaries, first.summaries);

    project.write(&EXAMPLE.replace("values[count] = value;", "values[count] = 1 + 2;"));
    let stable_interface = project.check(&mut session);
    assert!(stable_interface.diagnostics.is_empty());
    assert_eq!(stable_interface.cache.hits, 1);
    assert_eq!(stable_interface.summaries, first.summaries);

    project.write(&EXAMPLE.replace("values[count] = value", "values[count + 1] = value"));
    let edited = project.check(&mut session);
    let clean = project.check(&mut Session::default());
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert!(
        edited.diagnostics.iter().any(|d| d.code == "HUE-M001"),
        "{:#?}",
        edited.diagnostics
    );
    assert!(native::emit(&edited).is_err());
    assert!(native::emit_cranelift(&edited, false, false).is_err());

    project.write(&EXAMPLE.replace(
        "#assert[written == values.len()];",
        "#assert[values[0] == 1];",
    ));
    let stale = project.check(&mut session);
    assert!(
        stale.diagnostics.iter().any(|d| {
            d.code == "HUE-M009"
                && d.status.as_deref() == Some("UNPROVEN")
                && d.related
                    .iter()
                    .any(|label| label.message == "Storage was last written here")
        }),
        "{:#?}",
        stale.diagnostics
    );
}

#[test]
fn reverse_copy_checks_each_bound_before_summarizing_the_store() {
    let source = r"
fn backward(src: &[i32], dst: &mut [i32], count: usize) -> usize
    req: [count <= dst.len(), dst.len() <= src.len(), Disjoint(src, src.len(), dst, dst.len())]
    ens: [result == 0]
{
    let mut i = count;
    while i > 0 inv: [i <= dst.len()] {
        i -= 1;
        dst[i] = src[i];
    }
    i
}
";
    let project = Project::new(source);
    let mut session = Session::default();
    let result = project.check(&mut session);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert!(result.reports[0].states <= 8);
    assert!(result.proven_branches(0).is_empty());
    for (from, to, expected) in [
        ("dst.len() <= src.len(), ", "", "HUE-M001"),
        ("count <= dst.len(), ", "", "HUE-M009"),
        (
            "i -= 1;\n        dst[i] = src[i];",
            "dst[i] = src[i]; i -= 1;",
            "HUE-M001",
        ),
        ("src[i]", "src[i + 1]", "HUE-M001"),
        ("i -= 1", "i -= 2", "HUE-M007"),
        ("i > 0", "i >= 0", "HUE-M007"),
        ("result == 0", "result == count", "HUE-M009"),
    ] {
        assert!(source.contains(from));
        project.write(&source.replace(from, to));
        let edited = project.check(&mut session);
        assert_eq!(
            edited.diagnostics,
            project.check(&mut Session::default()).diagnostics
        );
        assert!(
            edited.diagnostics.iter().any(|d| d.code == expected),
            "{from}: {:#?}",
            edited.diagnostics
        );
        assert!(native::emit(&edited).is_err());
    }
}

#[test]
fn window_copies_forget_incoming_reads_and_check_the_actual_source_extent() {
    let source = r"
fn move_items(items: &mut [i32], count: usize)
    req: [count > 1, count < items.len()]
{
    let old = items[0];
    let src: &[i32] = items[1..items.len()];
    if count > src.len() { return; }
    let input: &[i32] = src[0..count];
    let dst: &mut [i32] = items[0..count];
    BODY
}
";
    for body in [
        "let mut i = count; while i > 0 inv: [i <= dst.len()] { i -= 1; dst[i] = input[i]; }",
        "let mut i: usize = 0; while i < dst.len() inv: [i <= dst.len()] { dst[i] = input[i]; i += 1; }",
    ] {
        let program = source.replace("BODY", body);
        let project = Project::new(&program);
        let mut session = Session::default();
        let checked = project.check(&mut session);
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        assert!(checked.reports[0].states < 16);
        for (change, expected) in [
            (
                source.replace("BODY", &format!("{body} #assert[old == items[0]];")),
                "HUE-M009",
            ),
            (program.replace("src[0..count]", "src[0..0]"), "HUE-M001"),
        ] {
            project.write(&change);
            let edited = project.check(&mut session);
            assert!(
                edited.diagnostics.iter().any(|d| d.code == expected),
                "{:#?}",
                edited.diagnostics
            );
        }
    }
}

#[test]
fn proves_symbolic_quantified_reads_for_every_member() {
    let project = Project::new(
        r"
        fn inspect(values: &[u8], first: usize)
            req: [first <= values.len()]
        {
            #assert for index in first..values.len() { index >= first && values[index] <= 255 };
        }
        ",
    );
    let checked = project.check(&mut Session::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    project.write(
        r"
        fn inspect(values: &[u8]) {
            #assert for index in 0..values.len() { values[index + 1] <= 255 };
        }
        ",
    );
    let invalid = project.check(&mut Session::default());
    assert!(
        invalid.diagnostics.iter().any(|d| d.code == "HUE-M001"),
        "{:#?}",
        invalid.diagnostics
    );
}

#[test]
fn checks_nonzero_entry_and_never_accepts_a_false_invariant() {
    let source = r"
        fn advance(limit: usize) -> usize
            req: [limit >= 3]
            ens: [result == limit]
        {
            let mut i: usize = 3;
            while i < limit inv: [i <= limit] {
                #assert i >= 3;
                i += 1;
            }
            i
        }
    ";
    let project = Project::new(source);
    let result = project.check(&mut Session::default());
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert!(result.reports[0].states <= 8);

    project.write(&source.replace("inv: [i <= limit]", "inv: [i < limit]"));
    let result = project.check(&mut Session::default());
    assert!(
        result.diagnostics.iter().any(|d| d.code == "HUE-M009"),
        "{:#?}",
        result.diagnostics
    );
}

#[test]
fn erases_induction_evidence_and_preserves_the_runtime_guard() {
    let project = Project::new(EXAMPLE);
    let checked = project.check(&mut Session::default());
    project.write(
        &EXAMPLE
            .replace(" inv: [count <= values.len()]", "")
            .replace("    ens: [result == values.len()]\n", "")
            .replace("    #assert[written == values.len()];\n", ""),
    );
    let no_evidence = project.check(&mut Session::default());
    assert_eq!(
        native::emit(&checked).unwrap().units,
        native::emit(&no_evidence).unwrap().units
    );
    let with = native::emit_cranelift(&checked, false, true).unwrap();
    let without = native::emit_cranelift(&no_evidence, false, true).unwrap();
    assert_eq!(with.code.bytes, without.code.bytes);
    assert_eq!(with.code.ir, without.code.ir);
    let ir = with.code.ir.unwrap();
    let fill = ir
        .split_once("; fill (")
        .unwrap()
        .1
        .split("\n; ")
        .next()
        .unwrap();
    assert!(fill.contains("brif") && fill.contains("store"), "{fill}");
}

#[test]
#[ignore = "requires the portable Windows native toolchain or host Linux C tools"]
fn symbolic_loop_executes_on_both_backends() {
    let project = Project::new(EXAMPLE);
    let cli = std::env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let source = project.0.join("main.hue");
    let executable = project.0.join("program.exe");
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let mut command = Command::new(&cli);
            command
                .current_dir(&project.0)
                .arg("build")
                .arg(&source)
                .args(["--backend", backend, "--out"])
                .arg(&executable);
            if release {
                command.arg("--release");
            }
            let build = command.output().unwrap();
            assert!(
                build.status.success(),
                "{backend}, release={release}\n{}",
                String::from_utf8_lossy(&build.stderr)
            );
            assert!(
                Command::new(Path::new(&executable))
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }
}
