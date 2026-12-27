use hue::{Check, Session, Settings, VerificationStatus};
use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

const PURE_TASK: &str = r#"
[#allocator: { Refuse }]
use std::task::{sleep, Poll};

async fn increase(value: u64) -> u64
    req: [value < 9]
    ens: [result == value + 1]
    inv: [value < 9]
    inv cancel: [value <= 18446744073709551615]
{
    await sleep(0);
    await sleep(4);
    value + 1
}

fn main() -> i32 {
    let task = increase(2);
    let scheduled = task.schedule();
    let mut running = scheduled;
    if !(running.poll(18446744073709551613) is Poll::Pending) { return 1; }
    if !(running.poll(18446744073709551612) is Poll::Pending) { return 2; }
    if !(running.poll(18446744073709551615) is Poll::Pending) { return 3; }
    if !running.cancel() { return 4; }
    if !(running.poll(18446744073709551615) is Poll::Cancelled) { return 5; }

    let mut completed = task.schedule();
    if !(completed.poll(7) is Poll::Pending) { return 6; }
    let result = match completed.poll(11) {
        Poll::Ready(value) => value,
        _ => 0,
    };
    if result != 3 { return 7; }
    if !(completed.poll(12) is Poll::Finished) { return 8; }
    0
}
"#;

const GLOBAL_REQUIREMENT: &str = r#"
use std::task::sleep;
static mut ready: u64 = 0;

async fn read() -> u64
    req: [ready > 0]
    inv: [ready > 0]
{
    await sleep(2);
    ready
}
"#;

const LAZY_EFFECTS: &str = r#"
use std::task::{sleep, Poll};
static mut counter: u64 = 0;

async fn publish() -> u64 {
    await sleep(5);
    counter = 7;
    7
}

fn main() -> i32 {
    let cold = publish();
    if counter != 0 { return 1; }

    let mut cancelled = cold.schedule();
    if !cancelled.cancel() { return 2; }
    if !(cancelled.poll(0) is Poll::Cancelled) { return 3; }
    if counter != 0 { return 4; }

    let mut running = cold.schedule();
    if !(running.poll(0) is Poll::Pending) { return 5; }
    if counter != 0 { return 6; }
    counter = 2;
    if !(running.poll(5) is Poll::Ready) { return 7; }
    if counter != 7 { return 8; }
    0
}
"#;

const TASK_PROTOCOL: &str = r#"
use std::task::{sleep, Poll, Task};
struct Asset { id: u64 }

async fn load(id: u64) -> Asset req: [id < 100] ens: [result.id == id + 1] {
    await sleep(5);
    Asset { id: id + 1 }
}

@fn main() -> i32 {
    let mut job = load(5).schedule();
    if !(Task::<Asset>::poll@(&mut job, 0) is Poll::Pending) { return 1; }
    match Task::<Asset>::poll@(&mut job, 5) {
        Poll::Ready(asset) => if asset.id == 6 { 0 } else { 2 },
        _ => 3,
    }
}
"#;

const CHILD_FAILURE: &str = r#"
[#allocator: { Refuse }]
use std::task::{sleep, Poll};
use std::result::Result;

async fn child() -> Result<u64, u64> ens: [result is Result::Err] {
    await sleep(2);
    Result::Err(8)
}

async fn parent() -> Result<u64, u64> {
    let result = await child();
    let mut ordered: u64 = 0;
    let first = &mut ordered;
    let second = &mut ordered;
    *first = 1;
    *second = 2;
    #assert ordered == 2;
    result
}

fn main() -> i32 {
    let mut task = parent().schedule();
    if !(task.poll(0) is Poll::Pending) { return 1; }
    match task.poll(2) {
        Poll::Ready(outcome) => match outcome {
            Result::Err(code) => if code == 8 { 0 } else { 2 },
            Result::Ok(_) => 3,
        },
        _ => 4,
    }
}
"#;

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let now = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let directory =
            env::temp_dir().join(format!("hue-async-{}-{now}-{id}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("main.hue"), source).unwrap();
        Self(directory)
    }

    fn check(&self) -> Check {
        Session::default().check(&self.0.join("main.hue"), Settings::default())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn diagnostic<'a>(check: &'a Check, code: &str, message: &str) -> &'a hue::diag::Diagnostic {
    check
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == code && diagnostic.message.contains(message))
        .unwrap_or_else(|| panic!("expected {code} {message:?}, got {:#?}", check.diagnostics))
}

#[test]
fn inline_async_work_proves_its_contracts_with_allocation_refused() {
    let check = Fixture::new(PURE_TASK).check();
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let main = check
        .functions
        .iter()
        .find(|function| function.signature.name == "main")
        .expect("verified entry point");
    let summary = &check.summaries[main.id];
    assert_eq!(summary.status, VerificationStatus::Verified);
    assert!(!summary.effects.may_allocate);
    assert!(!summary.effects.may_resize);
    assert!(!summary.effects.may_deallocate);
    assert!(!summary.assumes_foreign_contracts);
}

#[test]
fn static_task_protocol_preserves_the_concrete_requirements() {
    let valid = Fixture::new(TASK_PROTOCOL).check();
    assert!(valid.diagnostics.is_empty(), "{:#?}", valid.diagnostics);
    let invalid = Fixture::new(&TASK_PROTOCOL.replace("load(5)", "load(100)")).check();
    diagnostic(
        &invalid,
        "HUE-M009",
        "Call violates the callee's precondition",
    );
}

#[test]
fn concrete_child_frames_check_requirements_effects_and_types() {
    let composition = include_str!("../examples/async_children/main.hue");
    for source in [composition, CHILD_FAILURE] {
        let checked = Fixture::new(source).check();
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        assert!(
            !checked
                .runtime_entry_summary()
                .unwrap()
                .effects
                .may_allocate
        );
    }
    for (source, code, message) in [
        (
            composition.replace("both(10)", "both(100)"),
            "HUE-M009",
            "Call violates the callee's precondition",
        ),
        (
            composition.replace("await timer(value, 2)", "await child(value)"),
            "HUE-A004",
            "Recursive async awaits",
        ),
        (
            composition.replace("await timer(value, 2)", "await timer(value + 1, 2)"),
            "HUE-A004",
            "copied parent parameter or a scalar literal",
        ),
    ] {
        diagnostic(&Fixture::new(&source).check(), code, message);
    }
}

#[test]
fn nested_poll_rechecks_child_global_requirements_after_suspend() {
    let source = format!(
        "{GLOBAL_REQUIREMENT}
         async fn parent() -> u64 {{ await read() }}
         fn main() -> i32 {{
            ready = 2;
            let mut task = parent().schedule();
            task.poll(0);
            ready = 0;
            task.poll(1);
            0
         }}"
    );
    let check = Fixture::new(&source).check();
    let failure = diagnostic(
        &check,
        "HUE-M009",
        "Call violates the callee's precondition",
    );
    assert_eq!(
        check.sources.location(failure.span)["source_line"]
            .as_str()
            .unwrap()
            .trim(),
        "task.poll(1);"
    );
}

#[test]
fn editing_a_child_contract_rechecks_an_unchanged_parent_and_poll_caller() {
    let source = include_str!("../examples/async_children/main.hue");
    let fixture = Fixture::new(source);
    let path = fixture.0.join("main.hue");
    let settings = Settings::default();
    let mut session = Session::default();
    assert!(session.check(&path, settings).diagnostics.is_empty());
    let edit = source.replace("req: [value < 100]", "req: [value < 10]");
    let warm = session.check_edited_entry(&path, settings, &Default::default(), edit.clone());
    let clean = Session::check_entry_text(&path, settings, &Default::default(), edit);
    assert_eq!(warm.diagnostics, clean.diagnostics);
    diagnostic(&warm, "HUE-M009", "Call violates the callee's precondition");
}

#[test]
fn task_requirements_are_deferred_and_rechecked_on_poll() {
    let cold = format!(
        "{GLOBAL_REQUIREMENT} fn main() -> i32 {{ let cold = read(); let pending = cold.schedule(); 0 }}"
    );
    let check = Fixture::new(&cold).check();
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);

    for (main, failed_call) in [
        (
            r#"
                ready = 2;
                let cold = read();
                ready = 0;
                let mut running = cold.schedule();
                running.poll(0);
            "#,
            "running.poll(0);",
        ),
        (
            r#"
                ready = 2;
                let mut running = read().schedule();
                running.poll(0);
                ready = 0;
                running.poll(1);
            "#,
            "running.poll(1);",
        ),
    ] {
        let check = Fixture::new(&format!(
            "{GLOBAL_REQUIREMENT} fn main() -> i32 {{ {main} 0 }}"
        ))
        .check();
        let failure = diagnostic(
            &check,
            "HUE-M009",
            "Call violates the callee's precondition",
        );
        assert_eq!(failure.status.as_deref(), Some("VIOLATION"));
        let location = check.sources.location(failure.span);
        assert_eq!(
            location["source_line"].as_str().unwrap().trim(),
            failed_call
        );
    }
}

#[test]
fn async_captures_reject_borrowed_storage() {
    for parameter in ["view: &u64", "view: &mut [u64]", "native: ^mut ()"] {
        let source = format!(
            "use std::task::sleep;
             async fn hold({parameter}) -> u64 {{ await sleep(1); 0 }}
             fn main() -> i32 {{ 0 }}"
        );
        let check = Fixture::new(&source).check();
        diagnostic(&check, "HUE-A002", "only immutable scalar values");
    }

    let check = Fixture::new(
        r#"
        use std::task::sleep;
        async fn hold(view: &i32) -> i32 { await sleep(1); *view }
        @fn main() {
            let owner = @7;
            let mut task = hold(&*owner).schedule();
            task.poll(0);
            task.cancel();
            ~owner;
        }
        "#,
    )
    .check();
    diagnostic(&check, "HUE-A002", "only immutable scalar values");
}

#[test]
fn timer_completion_cannot_use_a_stale_static_snapshot() {
    let check = Fixture::new(
        r#"
use std::task::sleep;
static mut value: u64 = 1;

async fn record() -> u64
    ens: [result == old(value)]
{
    await sleep(1);
    value
}

fn main() -> i32 { 0 }
"#,
    )
    .check();
    diagnostic(&check, "HUE-A003", "cannot snapshot a mutable static");
}

#[test]
fn suspension_and_cancellation_invariants_are_proof_obligations() {
    for (clauses, message) in [
        (
            "req: [value >= 2] inv: [value < 2]",
            "Compile-time assertion cannot be proven",
        ),
        (
            "req: [value < 2] inv cancel: [value < 2]",
            "Postcondition cannot be proven",
        ),
    ] {
        let source = format!(
            "use std::task::sleep;
             async fn hold(value: u64) -> u64 {clauses} {{ await sleep(1); value }}
             fn main() -> i32 {{ let mut running = hold(2).schedule(); running.cancel(); 0 }}"
        );
        let check = Fixture::new(&source).check();
        diagnostic(&check, "HUE-M009", message);
    }
}

#[test]
fn async_completion_proves_outcomes_and_attributes_effects_to_polling() {
    let check = Fixture::new(LAZY_EFFECTS).check();
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);

    let bad_postcondition = PURE_TASK.replace("result == value + 1", "result == value");
    let check = Fixture::new(&bad_postcondition).check();
    diagnostic(&check, "HUE-M009", "Postcondition cannot be proven");

    let bad_error_outcome = CHILD_FAILURE.replace("result is Result::Err", "result is Result::Ok");
    let check = Fixture::new(&bad_error_outcome).check();
    diagnostic(&check, "HUE-M009", "Postcondition cannot be proven");

    let (declarations, _) = LAZY_EFFECTS.split_once("fn main()").unwrap();
    for (expression, writes) in [
        ("let recipe = publish();", false),
        ("let task = publish().schedule();", false),
        ("let mut task = publish().schedule(); task.cancel();", false),
        ("let mut task = publish().schedule(); task.poll(0);", true),
    ] {
        let check = Fixture::new(&format!("{declarations} fn main() {{ {expression} }}")).check();
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
        let main = check
            .functions
            .iter()
            .find(|function| function.signature.name == "main")
            .unwrap();
        let effects = &check.reports[main.id];
        assert!(!effects.unknown_static_effects());
        assert_eq!(
            effects
                .static_writes()
                .any(|name| name.ends_with("::counter")),
            writes,
            "{expression}"
        );
    }
}

#[test]
fn timer_expressions_cannot_access_external_storage() {
    let check = Fixture::new(
        r#"
        use std::task::sleep;
        static mut counter: u64 = 0;
        fn delay() -> u64 { counter = 7; 1 }
        async fn run() { await sleep(delay()); }
        fn main() { let mut task = run().schedule(); task.poll(0); }
        "#,
    )
    .check();
    diagnostic(
        &check,
        "HUE-M097",
        "Timer expression accesses static storage",
    );
}

#[test]
fn generic_copy_accepts_cold_recipes_but_rejects_scheduled_handles() {
    let source = r#"
        use std::task::sleep;
        use std::array::get;
        async fn read(value: u64) -> u64 { await sleep(1); value }
        fn duplicate<T: Copy>(value: &T) -> T { *value }
        fn main() -> i32 {
            let recipe = read(2);
            let copy = duplicate(&recipe);
            let mut job = copy.schedule();
            job.poll(0);
            0
        }
    "#;
    let good = Fixture::new(source).check();
    assert!(good.diagnostics.is_empty(), "{:#?}", good.diagnostics);
    for misuse in [
        "let mut other = duplicate(&job); other.poll(0); job.poll(1);",
        "let jobs = [job]; let mut other = get(&jobs, 0); other.poll(0);",
        "let jobs = [job]; let copies = duplicate(&jobs);",
    ] {
        let check = Fixture::new(&source.replace("job.poll(0);", misuse)).check();
        diagnostic(&check, "HUE-T015", "matching Copy type");
        assert!(hue::native::emit(&check).is_err());
    }
}

#[test]
fn a_scheduled_handle_cannot_be_used_after_a_move() {
    let check = Fixture::new(
        r#"
        use std::task::sleep;
        async fn read(value: u64) -> u64 { await sleep(1); value }
        fn main() -> i32 {
            let mut scheduled = read(2).schedule();
            let mut moved = scheduled;
            moved.poll(0);
            scheduled.poll(1);
            0
        }
        "#,
    )
    .check();
    let failure = diagnostic(&check, "HUE-M003", "Access to invalidated storage");
    assert_eq!(failure.status.as_deref(), Some("VIOLATION"));
    assert_eq!(
        check.sources.location(failure.span)["source_line"]
            .as_str()
            .unwrap()
            .trim(),
        "scheduled.poll(1);"
    );
}

#[test]
#[ignore = "requires the packaged Windows compiler or a Linux native C toolchain"]
fn async_timers_and_cancellation_run_on_both_backends() {
    let compiler = if cfg!(windows) {
        PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged hue.exe"))
    } else {
        PathBuf::from(env!("CARGO_BIN_EXE_hue"))
    };
    let compiler = fs::canonicalize(compiler).unwrap();
    for source in [
        PURE_TASK,
        LAZY_EFFECTS,
        TASK_PROTOCOL,
        CHILD_FAILURE,
        include_str!("../examples/async_timers/main.hue"),
        include_str!("../examples/async_children/main.hue"),
    ] {
        let fixture = Fixture::new(source);
        for backend in ["c", "cranelift"] {
            let output = Command::new(&compiler)
                .current_dir(&fixture.0)
                .args([
                    "build",
                    "main.hue",
                    "--backend",
                    backend,
                    "--out",
                    "async.exe",
                    "--release",
                    "--clean",
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{backend}: {}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let executable = fixture.0.join("async.exe");
            let status = Command::new(executable).status().unwrap();
            assert_eq!(status.code(), Some(0), "{backend}");
        }
    }
}
