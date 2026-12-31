#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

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

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires Apple Clang"]
fn macos_pthread_mailbox_and_pool_source_free_native_c() {
    let compiler = Path::new(env!("CARGO_BIN_EXE_hue"));
    let parallel = include_str!("../examples/parallel_pool/main.hue");
    let serial = parallel.replace("pool_open@(4, 1)", "pool_open@(1, 1)");
    let automatic = parallel.replace("pool_open@(4, 1)", "pool_open@(0, 1)");
    for (name, source, repeats) in [
        ("join", include_str!("../examples/parallel/main.hue"), 3),
        ("thread", include_str!("../examples/thread/main.hue"), 3),
        ("mailbox", include_str!("../examples/worker_channel/main.hue"), 100),
        ("particles", include_str!("../examples/parallel_particles/main.hue"), 3),
        ("pool", parallel, 3),
        ("serial", &serial, 3),
        ("automatic", &automatic, 3),
        ("modular", MODULAR_PARTITIONS, 3),
    ] {
        let fixture = Fixture::new(source);
        let runtime = fixture.0.join("runtime");
        fs::create_dir(&runtime).unwrap();
        for release in [false, true] {
            let name = if release { "runtime/release" } else { "runtime/dev" };
            let mut args = vec!["build", "main.hue", "--backend", "c", "--clean", "--out", name];
            if release { args.push("--release"); }
            let (output, report) = fixture.run(compiler, &args);
            assert!(output.status.success(), "{name} {release}: {report:#}");
        }
        fs::remove_file(fixture.0.join("main.hue")).unwrap();
        for release in [false, true] {
            let exe = runtime.join(if release { "release" } else { "dev" });
            for repeat in 0..repeats {
                let run = Command::new(&exe).current_dir(&runtime)
                    .env_remove("HUE_STD_PATH").status().unwrap();
                assert_eq!(run.code(), Some(0), "{name} release={release} iteration={repeat}");
            }
        }
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fixture = Fixture::new("fn main(){}");
    for (i, unit) in ["parallel/pool.c", "thread/native.c", "thread/channel.c"].iter().enumerate() {
        let out = fixture.0.join(format!("strict-{i}.o"));
        let result = Command::new("xcrun").args(["clang", "-std=c11", "-Wall", "-Wextra", "-Werror", "-c"])
            .arg(root.join("std/src").join(unit)).arg("-o").arg(out).output().unwrap();
        assert!(result.status.success(), "{unit}: {}", String::from_utf8_lossy(&result.stderr));
    }
}
