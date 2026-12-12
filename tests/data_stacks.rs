use hue::{Session, Settings};
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("hue-data-stack-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("main.hue"), source).unwrap();
        Self(path)
    }

    fn entry(&self) -> PathBuf {
        self.0.join("main.hue")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn verifies_freestanding_storage_and_reports_source_budget() {
    let project = Fixture::new(
        r#"
        [#target: { freestanding }]
        static mut total: u32 = 0;
        fn main() {
            let mut vertices: [u32] = data_stack(5);
            let mut indices: [usize] = [];
            vertices.push(10);
            indices.push(0);
            total = vertices[indices[0]];
        }
    "#,
    );
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["check", "--memory", "--json"])
        .arg(project.entry())
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{report:#}");
    assert_eq!(report["configuration"]["target"], "freestanding");
    assert_eq!(report["configuration"]["allocator"], Value::Null);
    let memory = &report["memory"];
    assert_eq!(memory["scope"], "typed_source_declarations");
    assert_eq!(memory["data_stack_region_count"], 2);
    assert_eq!(memory["data_stack_reserved_bytes"], 5 * 4 + 64 * 8);
    assert_eq!(memory["scalar_static_payload_bytes"], 4);
    assert_eq!(memory["may_allocate_heap"], false);
    assert_eq!(memory["native_stack_bytes"], Value::Null);
    assert_eq!(memory["data_stacks"][0]["capacity_elements"], 5);
    assert_eq!(memory["data_stacks"][1]["alignment_bytes"], 8);
}

#[test]
fn rejects_region_reentry_from_recursion_and_transitive_worker_callbacks() {
    for source in [
        r#"
        fn recursive(n: usize) {
            let scratch: [usize] = [1];
            if n > 0 { recursive(n - scratch[0]); }
        }
        fn main() { recursive(2); }
        "#,
        r#"
        trusted ffi @fn launch(job: fn(u64) -> u64, value: u64) -> u64
            effects: [Spawn(job), Alloc, Dealloc];
        fn compute(value: u64) -> u64 {
            let local: [u64] = [value];
            return local[0];
        }
        fn worker(value: u64) -> u64 { compute(value) }
        @fn main() { launch@(worker, 1); }
        "#,
    ] {
        let project = Fixture::new(source);
        let check = Session::default().check(&project.entry(), Settings::default());
        assert!(
            check
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "HUE-M041"),
            "{source}\n{:#?}",
            check.diagnostics
        );
    }
}

#[test]
fn adding_an_indirect_entry_invalidates_the_storage_plan_on_a_warm_check() {
    let source = r#"
        fn compute(value: u64) -> u64 {
            let local: [u64] = [value];
            local[0]
        }
        fn relay(value: u64) -> u64 { compute(value) }
        fn main() { relay(1); }
    "#;
    let project = Fixture::new(source);
    let mut warm = Session::default();
    let initial = warm.check(&project.entry(), Settings::default());
    assert!(initial.diagnostics.is_empty(), "{:#?}", initial.diagnostics);

    let edited = source.replace("relay(1)", "let callback = relay; callback(1)");
    fs::write(project.entry(), edited).unwrap();
    let cached = warm.check(&project.entry(), Settings::default());
    let clean = Session::one_shot().check(&project.entry(), Settings::default());
    assert_eq!(
        cached
            .diagnostics
            .iter()
            .map(|d| d.json(&cached.sources))
            .collect::<Vec<_>>(),
        clean
            .diagnostics
            .iter()
            .map(|d| d.json(&clean.sources))
            .collect::<Vec<_>>(),
    );
    assert!(cached.diagnostics.iter().any(|d| d.code == "HUE-M041"));
    assert!(cached.cache.hits > 0);
}

#[test]
fn rejects_returned_and_embedded_regions_and_invalid_capacity() {
    for source in [
        "fn build() -> [i32] { let values: [i32] = []; values }",
        "struct Boxed { values: [i32] } fn main() {}",
        "fn main() { let mut values: [i32] = data_stack(0); }",
        "fn main() { let mut values: [i32] = data_stack(4097); }",
        "fn main() { let mut values: [i32] = []; let copied = values; }",
        "fn main() { let mut values: [i32] = []; let whole = &values; }",
    ] {
        let project = Fixture::new(source);
        let check = Session::default().check(&project.entry(), Settings::default());
        assert!(
            check
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "HUE-T048"),
            "{source}\n{:#?}",
            check.diagnostics
        );
    }
}

#[test]
#[ignore = "requires the packaged Windows CLI or host C compiler"]
fn mesh_storage_runs_on_both_backends_and_profiles() {
    let compiler = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI to packaged hue.exe"),
    };
    let fixture = Fixture::new("");
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/data_stacks");
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let executable = fixture.0.join(format!("{backend}-{release}.exe"));
            let mut build = Command::new(&compiler);
            build
                .current_dir(&fixture.0)
                .arg("build")
                .arg(&example)
                .args(["--backend", backend, "--deny-trusted-c", "--out"])
                .arg(&executable);
            if release {
                build.arg("--release");
            }
            let output = build.output().unwrap();
            assert!(output.status.success(), "{backend}: {output:?}");
            assert_eq!(Command::new(&executable).status().unwrap().code(), Some(0));
        }
    }
}
