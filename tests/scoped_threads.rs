use hue::{Session, Settings};
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

const MODULAR_PARTITIONS: &str = r#"
use std::parallel::{for_each_pair_u64_mut, pool_open, pool_close};

fn replace(value: &mut u64, next: u64) { *value = next; }

@fn dispatch(first: &mut [u64], second: &mut [u64]) -> i32
    req: [Disjoint(first, first.len(), second, second.len())]
{
    let pool = pool_open@(2, 1);
    if pool.is_null() { return 1; }
    for_each_pair_u64_mut@(pool, first, replace, second, replace, 9);
    pool_close(pool);
    0
}

@fn main() -> i32 {
    let mut items: [u64; 4] = [0, 0, 0, 0];
    let status = dispatch@(items[0..2], items[2..4]);
    if status == 0 && items[0] == 9 && items[3] == 9 { 0 } else { 1 }
}
"#;

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let time = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = env::temp_dir().join(format!(
            "hue-scoped-workers-{}-{time}-{id}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("main.hue"), source).unwrap();
        Self(path)
    }

    fn run(&self, compiler: &Path, arguments: &[&str]) -> (Output, Value) {
        let output = Command::new(compiler)
            .current_dir(&self.0)
            .args(arguments)
            .arg("--json")
            .output()
            .unwrap();
        let report = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}\n{output:?}"));
        (output, report)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn rejects_worker_preconditions_foreign_code_and_pointer_payloads() {
    let compiler = Path::new(env!("CARGO_BIN_EXE_hue"));
    let launch = "trusted ffi @fn launch(worker: fn(u64) -> u64, input: u64) -> u64
        effects: [Spawn(worker), Alloc, Dealloc];";
    for (source, expected) in [
        (
            format!(
                "{launch}
                fn worker(n: u64) -> u64 req: [n > 0] {{ n }}
                @fn main() {{ launch@(worker, 1); }}"
            ),
            "HUE-F018",
        ),
        (
            format!(
                "{launch}
                fn helper(n: u64) -> u64 {{ trusted C(n) -> u64 effects: [] {{ return n; }} }}
                fn worker(n: u64) -> u64 {{ helper(n) }}
                @fn main() {{ launch@(worker, 1); }}"
            ),
            "HUE-F018",
        ),
        (
            "trusted ffi @fn launch(worker: fn(&mut u64) -> u64) -> u64
                effects: [Spawn(worker), Alloc, Dealloc];"
                .into(),
            "HUE-F002",
        ),
        (
            "trusted ffi @fn launch(worker: fn(^mut u64))
                effects: [Spawn(worker), Alloc, Dealloc];"
                .into(),
            "HUE-T041",
        ),
        (
            "trusted ffi @fn launch(worker: fn(u64) -> u64) -> u64
                effects: [Spawn(worker), Alloc];"
                .into(),
            "HUE-F017",
        ),
        (
            "trusted ffi @fn launch(worker: fn(u64) -> u64) -> u64
                effects: [Call(worker), Spawn(worker), Alloc, Dealloc];"
                .into(),
            "HUE-T041",
        ),
    ] {
        let fixture = Fixture::new(&source);
        let (output, report) = fixture.run(compiler, &["verify", "main.hue", "--clean"]);
        assert_eq!(output.status.code(), Some(1), "{report:#}");
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|diagnostic| diagnostic["code"] == expected),
            "{source}\n{report:#}"
        );
    }
}

#[test]
fn worker_proofs_and_runtime_assumptions_are_separate() {
    let compiler = Path::new(env!("CARGO_BIN_EXE_hue"));
    let fixture = Fixture::new(include_str!("../examples/parallel/main.hue"));
    let (output, report) = fixture.run(compiler, &["verify", "main.hue", "--clean"]);
    assert!(output.status.success(), "{report:#}");
    assert_eq!(report["status"], "CONDITIONAL", "{report:#}");
    let functions = report["verification"].as_array().unwrap();
    let worker = functions
        .iter()
        .find(|f| f["function"] == "pkg::main::squared")
        .unwrap();
    assert_eq!(worker["summary"]["assumes_foreign_contracts"], false);
    let interface = functions
        .iter()
        .find(|f| f["function"] == "std::parallel::hue_std_parallel_join_u64")
        .unwrap();
    assert_eq!(
        interface["foreign_effects"]["spawned_callbacks"],
        serde_json::json!([0])
    );
    assert_eq!(
        interface["foreign_effects"]["callbacks"],
        serde_json::json!([2])
    );
    let caller = functions
        .iter()
        .find(|f| f["function"] == "pkg::main::main")
        .unwrap();
    assert_eq!(caller["summary"]["assumes_foreign_contracts"], true);
}

#[test]
fn cached_worker_proof_is_invalidated_when_its_callee_becomes_trusted() {
    let fixture = Fixture::new(
        "trusted ffi @fn launch(worker: fn(u64) -> u64, input: u64) -> u64
            effects: [Spawn(worker), Alloc, Dealloc];
        fn worker(n: u64) -> u64 { jobs::process(n) }
        @fn main() { launch@(worker, 1); }",
    );
    let entry = fixture.0.join("main.hue");
    let jobs = fixture.0.join("jobs.hue");
    let pure = "pub fn process(n: u64) -> u64 { n }\n";
    fs::write(&jobs, pure).unwrap();
    let settings = Settings::default();
    let mut session = Session::default();
    assert!(session.check(&entry, settings).diagnostics.is_empty());
    let warm = session.check(&entry, settings);
    assert!(warm.diagnostics.is_empty());
    assert!(warm.cache.hits > 0);

    fs::write(
        &jobs,
        "pub fn process(n: u64) -> u64 { trusted C(n) -> u64 effects: [] { return n; } }\n",
    )
    .unwrap();
    let changed = session.check(&entry, settings);
    let clean = Session::default().check(&entry, settings);
    assert_eq!(changed.diagnostics, clean.diagnostics);
    assert!(changed.diagnostics.iter().any(|d| d.code == "HUE-F018"));

    fs::write(&jobs, pure).unwrap();
    assert!(session.check(&entry, settings).diagnostics.is_empty());
}

#[test]
fn rejects_overlapping_worker_views_and_unproved_workers() {
    let compiler = Path::new(env!("CARGO_BIN_EXE_hue"));
    let example = include_str!("../examples/parallel_particles/main.hue");
    for (source, code, message) in [
        (
            example.replace("counters[2..4]", "counters[1..4]"),
            "HUE-F021",
            "Concurrent mutable partitions must be disjoint",
        ),
        (
            example.replace(
                "fn update_left(value: &mut u64, delta: u64) {",
                "fn update_left(value: &mut u64, delta: u64) req: [delta > 0] {",
            ),
            "HUE-F018",
            "Partitioned worker lacks an independent isolation proof",
        ),
        (
            example.replace(
                "*value = (*value % 1000) + delta % 100;",
                "trusted C(value, delta) effects: [Write(value)] { *value = delta; }",
            ),
            "HUE-F018",
            "Partitioned worker lacks an independent isolation proof",
        ),
    ] {
        let fixture = Fixture::new(&source);
        let (output, report) = fixture.run(compiler, &["verify", "main.hue", "--clean"]);
        assert_eq!(output.status.code(), Some(1), "{report:#}");
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|diagnostic| {
                    diagnostic["code"] == code && diagnostic["message"] == message
                }),
            "{report:#}"
        );
    }
}

#[test]
fn modular_partition_contracts_require_disjoint_actual_views() {
    let compiler = Path::new(env!("CARGO_BIN_EXE_hue"));
    let fixture = Fixture::new(MODULAR_PARTITIONS);
    let (output, report) = fixture.run(compiler, &["verify", "main.hue", "--clean"]);
    assert!(output.status.success(), "{report:#}");

    let fixture = Fixture::new(&MODULAR_PARTITIONS.replace("items[2..4]", "items[1..4]"));
    let (output, report) = fixture.run(compiler, &["verify", "main.hue", "--clean"]);
    assert_eq!(output.status.code(), Some(1), "{report:#}");
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-M009"),
        "{report:#}"
    );
}

#[test]
fn async_threads_enforce_the_handle_lifetime_and_reject_borrowed_callbacks() {
    let compiler = Path::new(env!("CARGO_BIN_EXE_hue"));
    let example = include_str!("../examples/thread/main.hue");
    let fixture = Fixture::new(example);
    let (output, report) = fixture.run(compiler, &["verify", "main.hue", "--clean"]);
    assert!(output.status.success(), "{report:#}");
    let functions = report["verification"].as_array().unwrap();
    assert_eq!(
        functions
            .iter()
            .find(|function| function["function"] == "std::thread::hue_std_thread_start_u64")
            .unwrap()["foreign_effects"]["started_callbacks"],
        serde_json::json!([0])
    );

    for (source, code) in [
        (example.replace("close(discarded);", ""), "HUE-F015"),
        (
            "trusted ffi @fn launch(worker: fn(&mut u64), input: u64) -> ^mut ()
                effects: [Start(worker), Alloc, Acquire(close)];
             trusted ffi fn close(handle: ^mut ()) effects: [Release(handle)];"
                .into(),
            "HUE-T041",
        ),
        (
            "trusted ffi @fn launch(worker: fn(u64) -> u64, input: &u64) -> ^mut ()
                effects: [Start(worker), Alloc, Read(input), Acquire(close)];
             trusted ffi fn close(handle: ^mut ()) effects: [Release(handle)];"
                .into(),
            "HUE-F022",
        ),
    ] {
        let fixture = Fixture::new(&source);
        let (output, report) = fixture.run(compiler, &["verify", "main.hue", "--clean"]);
        assert_eq!(output.status.code(), Some(1), "{report:#}");
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|diagnostic| diagnostic["code"] == code),
            "{report:#}"
        );
    }
}

#[test]
#[ignore = "requires the packaged Windows compiler or a Linux native C toolchain"]
fn joined_native_workers_run_on_both_backends() {
    let compiler = if cfg!(windows) {
        PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged hue.exe"))
    } else {
        PathBuf::from(env!("CARGO_BIN_EXE_hue"))
    };
    let compiler = fs::canonicalize(compiler).unwrap();
    let fixture = Fixture::new(include_str!("../examples/parallel/main.hue"));
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let mut arguments = vec![
                "build",
                "main.hue",
                "--backend",
                backend,
                "--out",
                "parallel.exe",
                "--clean",
            ];
            if release {
                arguments.push("--release");
            }
            let (output, report) = fixture.run(&compiler, &arguments);
            assert!(
                output.status.success(),
                "{backend}, release {release}\n{report:#}"
            );
            let run = Command::new(fixture.0.join("parallel.exe"))
                .status()
                .unwrap();
            assert_eq!(run.code(), Some(0), "{backend}, release {release}");
        }
    }
}

#[test]
#[ignore = "requires the packaged Windows compiler or a Linux native C toolchain"]
fn partitioned_and_async_workers_run_on_both_backends() {
    let compiler = if cfg!(windows) {
        PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged hue.exe"))
    } else {
        PathBuf::from(env!("CARGO_BIN_EXE_hue"))
    };
    let compiler = fs::canonicalize(compiler).unwrap();
    let parallel = include_str!("../examples/parallel_pool/main.hue");
    let serial_pool = parallel.replace("pool_open@(4, 1)", "pool_open@(1, 1)");
    for source in [
        include_str!("../examples/thread/main.hue"),
        include_str!("../examples/threaded/main.hue"),
        include_str!("../examples/threaded_struct/main.hue"),
        include_str!("../examples/parallel_particles/main.hue"),
        include_str!("../examples/worker_channel/main.hue"),
        parallel,
        &serial_pool,
        MODULAR_PARTITIONS,
    ] {
        let fixture = Fixture::new(source);
        for backend in ["c", "cranelift"] {
            let (output, report) = fixture.run(
                &compiler,
                &[
                    "build",
                    "main.hue",
                    "--backend",
                    backend,
                    "--out",
                    "workers.exe",
                    "--release",
                    "--clean",
                ],
            );
            assert!(output.status.success(), "{backend}\n{report:#}");
            assert_eq!(
                Command::new(fixture.0.join("workers.exe"))
                    .status()
                    .unwrap()
                    .code(),
                Some(0)
            );
        }
    }
}

#[test]
#[ignore = "requires the packaged Windows compiler or a Linux native C toolchain"]
fn partitioned_record_callback_uses_the_native_layout() {
    let compiler = if cfg!(windows) {
        PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged hue.exe"))
    } else {
        PathBuf::from(env!("CARGO_BIN_EXE_hue"))
    };
    let compiler = fs::canonicalize(compiler).unwrap();
    let fixture = Fixture::new(
        r#"
use C "particles.c";

#[abi(C)]
struct Particle { position: f32, velocity: f32 }

trusted ffi @fn pass(items: &mut [Particle], job: fn(&mut Particle, f32), dt: f32)
    effects: [Read(items), Write(items), Spawn(job, items), Alloc, Dealloc];

fn advance(particle: &mut Particle, dt: f32) {
    (*particle).position = (*particle).position + (*particle).velocity * dt;
}

@fn main() -> i32 {
    let mut particles = [
        Particle { position: 1.0, velocity: 2.0 },
        Particle { position: 2.0, velocity: -2.0 },
    ];
    pass@(&mut particles, advance, 0.5);
    if particles[0].position == 2.0 && particles[1].position == 1.0 { 0 } else { 1 }
}
"#,
    );
    fs::write(
        fixture.0.join("particles.c"),
        r#"
#include <stdint.h>
struct particle { float position, velocity; };
void pass(struct particle *items, uint64_t length, void (*job)(struct particle *, float), float dt) {
    for (uint64_t i = 0; i < length; ++i) job(&items[i], dt);
}
"#,
    ).unwrap();
    for backend in ["c", "cranelift"] {
        let (output, report) = fixture.run(
            &compiler,
            &[
                "build",
                "main.hue",
                "--backend",
                backend,
                "--out",
                "particles.exe",
                "--release",
                "--clean",
            ],
        );
        assert!(output.status.success(), "{backend}\n{report:#}");
        assert_eq!(
            Command::new(fixture.0.join("particles.exe"))
                .status()
                .unwrap()
                .code(),
            Some(0)
        );
    }
}

#[test]
fn threaded_blocks_lift_verified_workers_and_reject_implicit_captures() {
    let compiler = Path::new(env!("CARGO_BIN_EXE_hue"));
    let fixture = Fixture::new(
        r#"fn main() -> i32 {
            let value: u64 = 5;
            #threaded["Physics", value] { value % 3 }
            #threaded[Thread::Main] { let local = 42; }
            0
        }"#,
    );
    for args in [["verify", "main.hue", "--clean"], ["verify", "main.hue", "--audit"]] {
        let (output, report) = fixture.run(compiler, &args);
        assert!(output.status.success(), "{report:#}");
        let functions = report["verification"].as_array().unwrap();
        assert_eq!(
            functions
                .iter()
                .filter(|f| f["function"].as_str().unwrap().contains("::$threaded_"))
                .count(),
            2
        );
        assert!(functions.iter().any(|f| {
            f["foreign_effects"]["dispatched_callbacks"] == serde_json::json!([1])
        }));
    }

    for (source, code) in [
        (r#"struct Body { name: string }
struct Batch { body: Body }
fn main() {
    let data = Batch { body: Body { name: "no" } };
    #threaded["Physics", data] { 42 }
}"#, "HUE-T041"),
        (r#"use std::thread::Thread;
struct Large { a: [u64; 24] }
fn main() -> i32 {
    let data = Large { a: [7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7] };
    let queued = #threaded[Thread::Main, data] { data.a[23] };
    let main = Thread::main();
    if queued != 1 || Thread::pump(1) != 1 || (main.latest() ?? 0) != 7 { return 1; }
    0
}"#, "HUE-M018"),
        (r#"fn main() { let x: u64 = 1; #threaded["P"] { x } }"#, "HUE-T002"),
        (r#"fn main() { let x: i32 = 1; #threaded["P", x] { x } }"#, "HUE-T004"),
        (r#"fn main() { #threaded["P"] { std::thread::current_id() } }"#, "HUE-F018"),
        (r#"trusted ffi fn bad(f: fn(u64) -> u64, p: &u64) -> u8
            effects: [Dispatch(f), Read(p)];
            fn main() {}"#, "HUE-F022"),
    ] {
        let fixture = Fixture::new(source);
        let (output, report) = fixture.run(compiler, &["verify", "main.hue", "--clean"]);
        assert!(!output.status.success(), "{report:#}");
        assert!(report["diagnostics"].as_array().unwrap().iter().any(|d| d["code"] == code),
                "{report:#}");
    }
}
