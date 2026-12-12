use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

use hue::{Check, Session, Settings, native};

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let index = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "hue-proven-branches-{}-{nonce}-{index}",
            std::process::id(),
        ));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        fixture.write(source);
        fixture
    }

    fn write(&self, source: &str) {
        fs::write(self.0.join("main.hue"), source).unwrap();
    }

    fn check(&self) -> Check {
        Session::one_shot().check(&self.0, Settings::default())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn id(check: &Check, name: &str) -> usize {
    check
        .functions
        .iter()
        .find(|function| function.signature.name == name)
        .unwrap()
        .id
}

fn c_body<'a>(source: &'a str, ret: &str, id: usize) -> &'a str {
    source
        .split_once(&format!("{ret} hue_f{id}("))
        .unwrap()
        .1
        .split_once("\n}\n}\n")
        .unwrap()
        .0
}

#[test]
fn contract_guard_disappears_and_caller_guard_remains() {
    let fixture = Fixture::new(
        "
        fn get(a: &[u32], i: usize) -> u32
            req: [i < a.len()]
        {
            if i < a.len() { return a[i]; }
            0
        }
        fn lookup(a: &[u32], i: usize) -> u32 {
            if i < a.len() { return get(a, i); }
            0
        }
        fn main() -> i32 {
            let a: [u32; 1] = [7];
            if lookup(&a, 0) == 7 { 0 } else { 1 }
        }
        ",
    );
    let check = fixture.check();
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let [branch] = check.proven_branches(id(&check, "get")) else {
        panic!("expected one proven guard");
    };
    assert!(branch.taken && branch.condition_is_pure);
    let span = branch.span;
    assert_eq!(
        &check.sources.files[span.file].text[span.start..span.end],
        "i < a.len()"
    );
    assert!(check.proven_branches(id(&check, "lookup")).is_empty());

    let source = native::emit(&check).unwrap().units.concat();
    let get = c_body(&source, "uint32_t", id(&check, "get"));
    assert!(!get.contains("if (") && get.contains("goto b"));
    let lookup = c_body(&source, "uint32_t", id(&check, "lookup"));
    assert!(lookup.contains("if (") && lookup.contains(".len"));
}

#[test]
fn joined_paths_must_all_establish_the_same_outcome() {
    let fixture = Fixture::new(
        "
        fn choose(flag: bool) -> i32 {
            let mut x = 0;
            if flag { x = 1; } else { x = 2; }
            if x < 3 {
                if x == 1 { return x; }
            }
            0
        }
        fn main() -> i32 { choose(true) }
        ",
    );
    let check = fixture.check();
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let [proof] = check.proven_branches(id(&check, "choose")) else {
        panic!("only the shared bound should be proven");
    };
    let span = proof.span;
    assert_eq!(
        &check.sources.files[span.file].text[span.start..span.end],
        "x < 3"
    );
    assert!(proof.taken && proof.states == 2);
}

const EFFECTFUL_GUARD: &str = "
        fn ready(state: &mut i32) -> bool {
            *state = 7;
            false
        }
        fn choose(state: &mut i32) -> i32 {
            if ready(state) && false { return 1; }
            0
        }
        fn main() -> i32 {
            let mut state = 0;
            let mut ticks: usize = 0;
            while ticks < 2 { ticks += 1; }
            let chosen = choose(&mut state);
            if state == 7 { chosen } else { 2 }
        }
        ";

#[test]
fn native_keeps_condition_effects_and_loop_exit_tests() {
    let fixture = Fixture::new(EFFECTFUL_GUARD);
    let check = fixture.check();
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let choose = id(&check, "choose");
    let [branch] = check.proven_branches(choose) else {
        panic!("expected a proven result after the effectful call");
    };
    assert!(!branch.taken && !branch.condition_is_pure);
    assert!(
        check
            .proven_branches(id(&check, "main"))
            .iter()
            .all(|proof| {
                let span = proof.span;
                !matches!(
                    &check.sources.files[span.file].text[span.start..span.end],
                    "ticks < 2" | "state == 7"
                )
            })
    );

    let source = native::emit(&check).unwrap().units.concat();
    let choose = c_body(&source, "int32_t", choose);
    assert!(!choose.contains("else goto"));
    assert!(!choose.contains(&format!("b{}: {{", branch.untaken_target)));
    assert!(choose.contains(&format!("hue_f{}(", id(&check, "ready"))));
    let main = c_body(&source, "int32_t", id(&check, "main"));
    assert!(main.contains("if ("));
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to the packaged Windows hue.exe or provide a Unix host C toolchain"]
fn optimized_edges_preserve_observable_native_results() {
    let executable = env::var_os("HUE_TEST_PORTABLE_CLI").map_or_else(
        || {
            assert!(
                !cfg!(windows),
                "set HUE_TEST_PORTABLE_CLI to the packaged hue.exe"
            );
            PathBuf::from(env!("CARGO_BIN_EXE_hue"))
        },
        PathBuf::from,
    );
    assert!(executable.is_absolute());
    let fixture = Fixture::new(EFFECTFUL_GUARD);
    for options in [&[][..], &["--release"][..]] {
        let output = Command::new(&executable)
            .current_dir(&fixture.0)
            .args(["build", "main.hue", "--out", "app.exe"])
            .args(options)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            Command::new(fixture.0.join("app.exe"))
                .status()
                .unwrap()
                .success()
        );
    }
}

#[test]
fn changing_a_contract_invalidates_native_branch_proof() {
    let source = "
        fn compare(i: usize) -> i32 req: [i < 2] {
            if i < 2 { return 11; }
            22
        }
        fn main() -> i32 { compare(1) }
    ";
    let fixture = Fixture::new(source);
    let cached = || {
        let mut session = Session::one_shot();
        session.set_proof_cache_path(fixture.0.join("proofs.json"));
        session.check(&fixture.0, Settings::default())
    };
    assert!(!cached().proven_branches(0).is_empty());
    let warm = cached();
    assert!(warm.persistent_cache.unwrap().hits > 0);
    assert!(!warm.proven_branches(0).is_empty());

    fixture.write(&source.replace("req: [i < 2]", "req: [i < 3]"));
    let edited = cached();
    assert!(edited.diagnostics.is_empty(), "{:#?}", edited.diagnostics);
    assert!(edited.proven_branches(0).is_empty());
    assert_eq!(
        edited.proven_branches(0),
        fixture.check().proven_branches(0)
    );
    let emitted = native::emit(&edited).unwrap().units.concat();
    assert!(c_body(&emitted, "int32_t", id(&edited, "compare")).contains("if ("));
}

#[test]
fn rejected_or_incomplete_analysis_does_not_supply_branch_proofs() {
    let fixture = Fixture::new(
        "
        fn measure(a: &[i32], i: usize) -> i32 {
            let value = a[i];
            if true { return value; }
            0
        }
        fn main() -> i32 { 0 }
        ",
    );
    let check = fixture.check();
    let measure = id(&check, "measure");
    assert!(
        check.reports[measure]
            .diagnostics
            .iter()
            .any(|d| d.code == "HUE-M001")
    );
    assert!(check.proven_branches(measure).is_empty());

    fixture.write(
        "
        fn main() -> i32 {
            if true {
                let mut i: usize = 0;
                while i < 4097 { i += 1; }
            }
            0
        }
        ",
    );
    let incomplete = fixture.check();
    assert!(incomplete.diagnostics.iter().any(|d| d.code == "HUE-M091"));
    assert!(incomplete.proven_branches(0).is_empty());
}

#[test]
fn transitive_external_assumptions_do_not_supply_branch_proofs() {
    let fixture = Fixture::new(
        r#"
        ffi { [#trust: { scalar_noalloc }] fn external() -> i32; }
        fn boundary() -> i32 { external() }
        fn caller() -> i32 {
            boundary();
            if true { return 11; }
            22
        }
        fn main() -> i32 { 0 }
        "#,
    );
    let foreign = fixture.check();
    let caller = id(&foreign, "caller");
    assert!(foreign.diagnostics.is_empty(), "{:#?}", foreign.diagnostics);
    assert!(foreign.summaries[caller].assumes_foreign_contracts);
    assert!(foreign.proven_branches(caller).is_empty());

    fixture.write(
        "
        @fn boundary() { let owner = @7; ~owner; }
        @fn caller() -> i32 {
            boundary@();
            if true { return 11; }
            22
        }
        fn main() -> i32 { 0 }
        ",
    );
    let allocated = Session::one_shot().check(
        &fixture.0,
        Settings {
            assume_allocation_success: true,
        },
    );
    let caller = id(&allocated, "caller");
    assert!(
        allocated.diagnostics.is_empty(),
        "{:#?}",
        allocated.diagnostics
    );
    assert!(allocated.summaries[caller].assumes_allocation_success);
    assert!(allocated.proven_branches(caller).is_empty());
}
