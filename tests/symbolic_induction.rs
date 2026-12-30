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
        "#[assert(written == values.len())];",
        "#[assert(values[0] == 1)];",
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
                source.replace("BODY", &format!("{body} #[assert(old == items[0])];")),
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
            #[assert(for index in first..values.len() { index >= first && values[index] <= 255 })];
        }
        ",
    );
    let checked = project.check(&mut Session::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    project.write(
        r"
        fn inspect(values: &[u8]) {
            #[assert(for index in 0..values.len() { values[index + 1] <= 255 })];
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
                #[assert(i >= 3)];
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
            .replace("    #[assert(written == values.len())];\n", ""),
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

const FILTER: &str = r#"
struct Frame { source: [u32; 20000], output: [u32; 20000] }
fn compact(frame: &mut Frame, threshold: u32) -> usize
    ens: [result <= 20000]
{
    let mut i: usize = 0;
    let mut count: usize = 0;
    while i < 20000 inv: [i <= 20000, count <= i] {
        let value = (*frame).source[i];
        if value >= threshold {
            (*frame).output[count] = u32(i);
            count += 1;
        }
        i += 1;
    }
    count
}
fn main() -> i32 { 0 }
"#;

#[test]
fn filtered_compaction_proves_both_paths_without_unrolling() {
    let project = Project::new(FILTER);
    let result = project.check(&mut Session::default());
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert_eq!(result.summaries[0].status, VerificationStatus::Verified);
    assert!(
        result.reports[0].states <= 8,
        "{} states",
        result.reports[0].states
    );
    assert!(result.proven_branches(0).is_empty());
    assert!(native::emit(&result).is_ok());
    assert!(native::emit_cranelift(&result, false, false).is_ok());
    // Every altered shape must fail closed: not merely a recognized loop with
    // an unverified secondary cursor or a manufactured post-state guarantee.
    for (before, after) in [
        ("count += 1;", "count += 2;"),
        ("output[count]", "output[count + 1]"),
        ("source[i]", "source[i + 1]"),
        ("let mut count: usize = 0;", "let mut count: usize = 1;"),
        ("    count\n}", "    #[assert(count == 20000)];\n    count\n}"),
        (
            "    count\n}",
            "    #[assert((*frame).output[0] == 0)];\n    count\n}",
        ),
        ("count += 1;", "count += 1; i += 1;"),
        ("i += 1;\n    }", "i += 2;\n    }"),
    ] {
        let source = FILTER.replace(before, after);
        assert_ne!(source, FILTER, "missing mutation {before}");
        project.write(&source);
        let invalid = project.check(&mut Session::default());
        assert!(
            !invalid.diagnostics.is_empty(),
            "accepted mutation: {after}"
        );
        assert!(native::emit(&invalid).is_err(), "emitted mutation: {after}");
        assert!(native::emit_cranelift(&invalid, false, false).is_err());
    }
}

const FLOAT_PREFIX: &str = r#"
struct Vec3 { x:f32, y:f32, z:f32 }
fn propagate(src:&[Vec3], dst:&mut [Vec3])
 req:[dst.len()>0,src.len()>0,dst.len()<=src.len(),Disjoint(src,src.len(),dst,dst.len())]
{
 let mut sum=src[0];
 dst[0]=sum;
 for i in 1..dst.len() {
  let v=src[i];
  sum=Vec3 {x:sum.x+v.x,y:sum.y+v.y,z:sum.z+v.z};
  dst[i]=sum;
 }
}
fn main()->i32 {0}
"#;
#[test]
fn floating_record_prefix_proves_initialized_storage_without_numeric_assumptions() {
    let project = Project::new(FLOAT_PREFIX);
    let result = project.check(&mut Session::default());
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert_eq!(result.summaries[0].status, VerificationStatus::Verified);
    assert!(
        result.reports[0].states <= 8,
        "{} states",
        result.reports[0].states
    );
    assert!(native::emit(&result).is_ok() && native::emit_cranelift(&result, false, false).is_ok());
    for (before, after) in [
        ("dst.len()<=src.len(),", ""),
        ("let v=src[i]", "let v=src[i+1]"),
        ("dst[i]=sum", "dst[i+1]=sum"),
        ("dst[i]=sum;", "dst[i]=sum; dst[i+1]=sum;"),
        (
            "fn main()->i32 {0}",
            "fn main()->i32 {let mut p=[Vec3{x:0.0,y:0.0,z:0.0},Vec3{x:0.0,y:0.0,z:0.0},Vec3{x:0.0,y:0.0,z:0.0}];propagate(p[0..2],p[1..3]);0}",
        ),
    ] {
        let code = FLOAT_PREFIX.replace(before, after);
        assert_ne!(code, FLOAT_PREFIX);
        project.write(&code);
        let failed = project.check(&mut Session::default());
        assert!(!failed.diagnostics.is_empty(), "accepted {after}");
        assert!(
            native::emit(&failed).is_err()
                && native::emit_cranelift(&failed, false, false).is_err()
        );
    }
}

const TWO_WRITER_HISTORY: &str = r#"
struct Vec3 {x:f32,y:f32,z:f32}
fn advance(position:&mut [Vec3],previous:&mut [Vec3])
 req:[position.len()==previous.len(),Disjoint(position,position.len(),previous,previous.len())] {
 for i in 0..position.len() {
  let old=position[i];
  position[i]=Vec3{x:old.x+0.125,y:old.y,z:old.z};
  previous[i]=old;
 }
}
fn main()->i32 {0}
"#;

#[test]
fn two_initialized_float_record_views_verify_one_symbolic_iteration() {
    let project=Project::new(TWO_WRITER_HISTORY);
    let mut session=Session::default();
    let result=project.check(&mut session);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    assert_eq!(result.summaries[0].status,VerificationStatus::Verified);
    assert!(result.reports[0].states<=8,"{} states",result.reports[0].states);
    assert!(result.proven_branches(0).is_empty(),"loop guard stays dynamic");
    let warm=project.check(&mut session);
    assert_eq!(warm.summaries,result.summaries);
    assert_eq!(warm.cache.misses,0);
    for (before,after) in [
        ("position.len()==previous.len(),", ""),
        ("previous[i]=old", "previous[i+1]=old"),
        ("let old=position[i]", "let old=position[i+1]"),
        ("previous[i]=old;", "previous[i]=old; previous[i+1]=old;"),
        (",Disjoint(position,position.len(),previous,previous.len())", ""),
        ("fn main()->i32 {0}", "fn main()->i32 {let mut p=[Vec3{x:0.0,y:0.0,z:0.0},Vec3{x:0.0,y:0.0,z:0.0},Vec3{x:0.0,y:0.0,z:0.0}];advance(p[0..2],p[1..3]);0}"),
        (
            "previous.len())] {",
            "previous.len()),Writable(previous,previous.len()),Uninitialized(previous,previous.len())] ens:[Initialized(previous,previous.len())] {",
        ),
    ] {
        let edited=TWO_WRITER_HISTORY.replace(before,after);
        assert_ne!(edited,TWO_WRITER_HISTORY,"missing {before}");
        project.write(&edited);
        let failed=project.check(&mut session);
        assert_eq!(failed.diagnostics,project.check(&mut Session::default()).diagnostics);
        assert!(!failed.diagnostics.is_empty(),"accepted {after}");
        assert!(native::emit(&failed).is_err() && native::emit_cranelift(&failed,false,false).is_err());
    }
}

const PREDICATE_COUNT: &str = r#"
fn count(values:&[u64], threshold:u64)->usize
 ens:[result<=values.len()]
{
 let mut n:usize=0;
 for value in values {
  if value>=threshold { n+=1; }
 }
 n
}
fn main()->i32{0}
"#;

const PREDICATE_COUNT_WHILE: &str = r#"
fn count(values:&[u64],threshold:u64)->usize ens:[result<=values.len()] {
 let mut i:usize=0;
 let mut n:usize=0;
 while i<values.len() inv:[i<=values.len(),n<=i] {
  let value=values[i];
  if value>=threshold {n+=1;}
  i+=1;
 }
 n
}
fn main()->i32{0}
"#;

#[test]
fn predicate_counts_prove_arbitrary_shared_slice_length() {
    for program in [PREDICATE_COUNT, PREDICATE_COUNT_WHILE] {
        let project=Project::new(program);
        let mut session=Session::default();
        let checked=project.check(&mut session);
        assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
        assert_eq!(checked.summaries[0].status,VerificationStatus::Verified);
        assert!(checked.reports[0].states<=8,"{} states",checked.reports[0].states);
        assert!(checked.proven_branches(0).is_empty());
        assert!(native::emit(&checked).is_ok() && native::emit_cranelift(&checked,false,false).is_ok());
        for (before,after) in [
            ("n+=1;","n+=2;"),
            ("let mut n:usize=0;","let mut n:usize=1;"),
            (" n\n}"," #[assert(n==values.len())]; n\n}"),
            ("n+=1;","n+=1; n+=1;"),
        ] {
            let bad=program.replace(before,after);
            assert_ne!(bad,program);
            project.write(&bad);
            let warm=project.check(&mut session);
            let cold=project.check(&mut Session::default());
            assert_eq!(warm.diagnostics,cold.diagnostics);
            assert!(!warm.diagnostics.is_empty(),"accepted {bad}");
            assert!(native::emit(&warm).is_err() && native::emit_cranelift(&warm,false,false).is_err());
        }
    }
    let project=Project::new(&PREDICATE_COUNT_WHILE.replace("values[i]","values[i+1]"));
    let bad=project.check(&mut Session::default());
    assert!(bad.diagnostics.iter().any(|d|d.code=="HUE-M001"),"{:#?}",bad.diagnostics);
}

#[test]
fn native_predicate_count_vectorizes_only_exact_verified_reduction() {
    let source=PREDICATE_COUNT.replace("fn main()->i32{0}","fn main()->i32{let values:[u64;4]=[10,20,30,40]; if count(values[0..4],25)==2 {0}else{1}}");
    let project=Project::new(&source);
    let checked=project.check(&mut Session::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let release=native::emit_cranelift(&checked,true,true).unwrap().code.ir.unwrap();
    let body=release.split_once("; count (").unwrap().1.split("\n; ").next().unwrap();
    assert!(body.contains("load.i64x2")&&body.contains("iadd.i64x2")&&body.contains("ushr")&&body.contains("icmp uge")&&body.contains("extractlane"),"{body}");
    let dev=native::emit_cranelift(&checked,false,true).unwrap().code.ir.unwrap();
    let body=dev.split_once("; count (").unwrap().1.split("\n; ").next().unwrap();
    assert!(!body.contains("load.i64x2"),"{body}");
    // An executable but different short scan cannot be replaced by the unit
    // predicate reduction. This is not merely a failing verifier control.
    let changed=source.replace("ens:[result<=values.len()]","req:[values.len()<=4]").replace("n+=1;","n+=2;");
    project.write(&changed);
    let checked=project.check(&mut Session::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let code=native::emit_cranelift(&checked,true,true).unwrap().code.ir.unwrap();
    let body=code.split_once("; count (").unwrap().1.split("\n; ").next().unwrap();
    assert!(!body.contains("load.i64x2"),"{body}");
}
