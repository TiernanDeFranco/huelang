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
