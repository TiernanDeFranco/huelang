use hue::{DEFAULT_PROOF_CACHE_BYTES, cache_codec, inspect_proof_cache};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let t = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let p = std::env::temp_dir().join(format!(
            "hue-compression-{}-{t}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn fixture(path: &Path, delta: i32) {
    fs::create_dir_all(path).unwrap();
    let mut source = String::new();
    for i in 0..240 {
        source.push_str(&format!(
            "fn f_{i}(x:i32)->i32 req:[x>=0,x<100] {{ x+{} }}\n",
            i + delta
        ));
    }
    source.push_str("fn main()->i32 { f_0(1) }\n");
    fs::write(path.join("main.hue"), source).unwrap();
}
fn command(project: &Path, cache: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_hue"));
    c.arg("verify")
        .arg(project)
        .arg("--shared-cache")
        .arg(cache)
        .args(["--json", "--audit", "--deny-trust", "--deny-unchecked"]);
    c
}
fn verify(project: &Path, cache: &Path, budget: Option<usize>) -> Value {
    let mut c = command(project, cache);
    if let Some(b) = budget {
        c.arg("--proof-cache-budget").arg(b.to_string());
    }
    let out = c.output().unwrap();
    let report: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
    assert!(out.status.success(), "{report}");
    assert_eq!(report["status"], "VERIFIED");
    assert_eq!(report["audit"]["summary"]["unchecked_sites"], 0);
    report
}

#[test]
fn compressed_shared_snapshot_survives_parallel_variants_and_logical_budget() {
    let temp = Temp::new();
    let a = temp.0.join("a");
    let b = temp.0.join("b");
    let cache = temp.0.join("cache");
    fixture(&a, 1);
    fixture(&b, 2);
    verify(&a, &cache, None);
    let p = cache.join("proofs-v1.json");
    let raw = fs::read(&p).unwrap();
    assert!(raw.starts_with(b"HUE-LZ4-v1!!"));
    let initial = inspect_proof_cache(&p).unwrap();
    assert_eq!(initial.bytes, raw.len() as u64);
    assert!(initial.decoded_bytes > 2 * initial.bytes, "{initial:?}");
    let warm = verify(&a, &cache, None);
    assert!(
        warm["verification_cache"]["persistent"]["hits"]
            .as_u64()
            .unwrap()
            > 200
    );
    assert_eq!(fs::read(&p).unwrap(), raw);
    // Competing checkouts share only immutable verified inputs. Busy cache
    // readers may recheck rather than publish; neither run may misverify.
    let one = command(&a, &cache).stdout(Stdio::piped()).spawn().unwrap();
    let two = command(&b, &cache).stdout(Stdio::piped()).spawn().unwrap();
    let two_out = two.wait_with_output().unwrap();
    assert!(
        two_out.status.success(),
        "{}",
        String::from_utf8_lossy(&two_out.stdout)
    );
    let one_out = one.wait_with_output().unwrap();
    assert!(
        one_out.status.success(),
        "{}",
        String::from_utf8_lossy(&one_out.stdout)
    );
    verify(&b, &cache, None);
    let mixed = inspect_proof_cache(&p).unwrap();
    assert!(mixed.entries > initial.entries);
    for project in [&a, &b] {
        let r = verify(project, &cache, None);
        assert!(
            r["verification_cache"]["persistent"]["hits"]
                .as_u64()
                .unwrap()
                > 200
        );
    }
    // A compressed physical file smaller than this budget must still be
    // pruned if the logical decoded snapshot exceeds the requested limit.
    let budget = (mixed.decoded_bytes / 2) as usize;
    assert!(mixed.bytes < budget as u64);
    verify(&a, &cache, Some(budget));
    let trimmed = inspect_proof_cache(&p).unwrap();
    assert!(trimmed.decoded_bytes <= budget as u64, "{trimmed:?}");
    let data = fs::read(&p).unwrap();
    assert!(cache_codec::decode(data.clone(), DEFAULT_PROOF_CACHE_BYTES).is_ok());
    let mut bad = data;
    bad[13..21].copy_from_slice(&u64::MAX.to_le_bytes());
    fs::write(&p, &bad).unwrap();
    assert_eq!(inspect_proof_cache(&p).unwrap().status, "invalid");
    let checked = verify(&a, &cache, None);
    assert_eq!(checked["verification_cache"]["persistent"]["hits"], 0);
    assert_eq!(fs::read(&p).unwrap(), bad);
}

#[test]
#[ignore = "requires portable Windows native compiler and linker"]
fn concurrent_native_builds_keep_exact_distinct_outputs() {
    let temp = Temp::new();
    let a = temp.0.join("a");
    let b = temp.0.join("b");
    let cache = temp.0.join("cache");
    fixture(&a, 1);
    fixture(&b, 2);
    let cli = PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("portable compiler"));
    for backend in ["cranelift", "c"] {
        for _ in 0..3 {
            let target_a = a.join(format!("app{}", std::env::consts::EXE_SUFFIX));
            let target_b = b.join(format!("app{}", std::env::consts::EXE_SUFFIX));
            let build = |p: &Path, out: &Path| {
                Command::new(&cli)
                    .arg("build")
                    .arg(p)
                    .args(["--backend", backend, "--release", "--shared-cache"])
                    .arg(&cache)
                    .arg("--out")
                    .arg(out)
                    .args(["--json"])
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap()
            };
            let one = build(&a, &target_a);
            let two = build(&b, &target_b);
            let first = one.wait_with_output().unwrap();
            let second = two.wait_with_output().unwrap();
            assert!(
                first.status.success(),
                "{}",
                String::from_utf8_lossy(&first.stdout)
            );
            assert!(
                second.status.success(),
                "{}",
                String::from_utf8_lossy(&second.stdout)
            );
            assert_eq!(Command::new(&target_a).status().unwrap().code(), Some(2));
            assert_eq!(Command::new(&target_b).status().unwrap().code(), Some(3));
        }
    }
}
