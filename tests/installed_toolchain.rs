//! Actual local installation, activation and rollback on stock Apple Silicon.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};
#[path = "../crates/huec/std_bundle.rs"]
mod std_bundle;
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "hue-managed-test-{}-{}",
            std::process::id(),
            SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn cli() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_hue"))
}
fn version(p: &Path) -> Value {
    let out = Command::new(p)
        .args(["--version", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    serde_json::from_slice(&out.stdout).unwrap()
}
fn portable(p: &Path, tag: &str) {
    fs::create_dir(p).unwrap();
    fs::copy(cli(), p.join("hue")).unwrap();
    let mut v = version(&cli());
    let (digest, files) =
        std_bundle::snapshot(&Path::new(env!("CARGO_MANIFEST_DIR")).join("std/src")).unwrap();
    assert_eq!(v["std_sha256"], digest);
    v["format"] = json!(2);
    fs::write(p.join("hue-portable.json"), serde_json::to_vec(&v).unwrap()).unwrap();
    for (name, bytes) in files {
        let f = p.join("std").join(&digest).join("src").join(name);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(f, bytes).unwrap();
    }
    fs::write(p.join("README.txt"), tag).unwrap();
}
fn run(root: &Path, action: &str, package: Option<&Path>, expected: bool) -> Option<Value> {
    let mut c = Command::new(cli());
    c.args(["toolchain", action, "--data-root"])
        .arg(root)
        .arg("--json");
    if let Some(p) = package {
        c.arg(p);
    }
    let out = c.output().unwrap();
    assert_eq!(
        out.status.success(),
        expected,
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if expected {
        Some(serde_json::from_slice(&out.stdout).unwrap())
    } else {
        None
    }
}
#[test]
#[ignore = "actual Apple C native smoke and portable toolchain staging"]
fn local_package_install_update_rollback_and_fail_closed() {
    let s = Scratch::new();
    let a = s.0.join("a");
    let b = s.0.join("b");
    let root = s.0.join("data");
    portable(&a, "version-a");
    portable(&b, "version-b");
    let status = run(&root, "status", None, true).unwrap();
    assert!(status["managed_current"].is_null());
    assert!(!root.exists());
    let first = run(&root, "install", Some(&a), true).unwrap();
    let shim = root.join("bin/hue");
    let ptr = fs::read_link(&shim).unwrap();
    let id = first["version_id"].as_str().unwrap();
    assert!(!first["reused"].as_bool().unwrap());
    assert_eq!(version(&shim), version(&cli()));
    let work = s.0.join("normal-source");
    fs::create_dir(&work).unwrap();
    fs::write(
        work.join("main.hue"),
        "use std::array::get; fn main()->i32 { let a = [1,6,9]; get(&a,1) }",
    )
    .unwrap();
    let installed = Command::new(&shim)
        .current_dir(&work)
        .env("HUE_STD_PATH", work.join("absent-std"))
        .args(["verify", "main.hue", "--clean", "--audit", "--json"])
        .output()
        .unwrap();
    assert!(
        installed.status.success(),
        "{}",
        String::from_utf8_lossy(&installed.stdout)
    );
    let installed: Value = serde_json::from_slice(&installed.stdout).unwrap();
    let actual = installed["audit"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["function"] == "std::array::get")
        .unwrap();
    assert!(
        Path::new(actual["location"]["path"].as_str().unwrap())
            .starts_with(root.join("toolchains").join(id).join("std"))
    );

    assert_eq!(
        run(&root, "status", None, true).unwrap()["managed_current"],
        id
    );
    let again = run(&root, "install", Some(&a), true).unwrap();
    assert_eq!(again["version_id"], id);
    assert_eq!(again["reused"], true);
    assert_eq!(fs::read_link(&shim).unwrap(), ptr);
    let second = run(&root, "update", Some(&b), true).unwrap();
    assert_ne!(second["version_id"], id);
    assert_eq!(second["previous"], id);
    let ptr2 = fs::read_link(&shim).unwrap();
    assert_ne!(ptr2, ptr);
    let old = root.join("toolchains").join(id);
    assert_eq!(fs::read(old.join("README.txt")).unwrap(), b"version-a");
    // Reject incomplete and malformed metadata, not a silently borrowed std.
    let manifest = b.join("hue-portable.json");
    let orig = fs::read(&manifest).unwrap();
    let mut v: Value = serde_json::from_slice(&orig).unwrap();
    v["std_sha256"] = json!("0".repeat(64));
    fs::write(&manifest, serde_json::to_vec(&v).unwrap()).unwrap();
    run(&root, "update", Some(&b), false);
    fs::write(&manifest, &orig).unwrap();
    let std_path = b.join("std").join(v["std_sha256"].as_str().unwrap());
    assert!(!std_path.exists());
    let original: Value = serde_json::from_slice(&orig).unwrap();
    let std_file = b
        .join("std")
        .join(original["std_sha256"].as_str().unwrap())
        .join("src/lib.hue");
    let std_bytes = fs::read(&std_file).unwrap();
    let mut changed = std_bytes.clone();
    changed.push(b'\n');
    fs::write(&std_file, &changed).unwrap();
    run(&root, "update", Some(&b), false);
    fs::write(&std_file, &std_bytes).unwrap();
    let exe = b.join("hue");
    let exe_bytes = fs::read(&exe).unwrap();
    let mut wrong = exe_bytes.clone();
    wrong[4..8].copy_from_slice(&0x01000007u32.to_le_bytes());
    fs::write(&exe, &wrong).unwrap();
    run(&root, "update", Some(&b), false);
    fs::write(&exe, &exe_bytes).unwrap();
    let link = b.join("unexpected");
    std::os::unix::fs::symlink(&a, &link).unwrap();
    run(&root, "update", Some(&b), false);
    fs::remove_file(&link).unwrap();
    fs::write(b.join("bad:name"), b"x").unwrap();
    run(&root, "update", Some(&b), false);
    fs::remove_file(b.join("bad:name")).unwrap();
    // A malformed existing version or unrelated managed shim is never overwritten.
    fs::write(old.join("README.txt"), b"corrupt").unwrap();
    run(&root, "update", Some(&a), false);
    assert_eq!(fs::read(old.join("README.txt")).unwrap(), b"corrupt");
    fs::write(old.join("README.txt"), b"version-a").unwrap();
    let unrelated = s.0.join("other-data");
    fs::create_dir_all(unrelated.join("bin")).unwrap();
    fs::write(unrelated.join("bin/hue"), b"unrelated").unwrap();
    run(&unrelated, "install", Some(&a), false);
    assert_eq!(fs::read(unrelated.join("bin/hue")).unwrap(), b"unrelated");
    run(&root, "install", Some(&old), false);
    assert_eq!(fs::read_link(&shim).unwrap(), ptr2);
    let rollback = run(&root, "update", Some(&a), true).unwrap();
    assert_eq!(rollback["version_id"], id);
    assert_eq!(fs::read_link(&shim).unwrap(), ptr);
    assert_eq!(version(&shim), version(&cli()));
    assert_eq!(fs::read_dir(root.join("toolchains")).unwrap().count(), 2);
    assert!(!root.join(".hue-toolchain.lock").exists());
    assert_eq!(fs::read_dir(root.join("bin")).unwrap().count(), 1);
}

// A real child begins executable A through the activation symlink. The
// parent switches the symlink to executable B before the child queries its
// installation. Its actual running executable must remain A.
#[test]
fn retarget_does_not_change_running_executable() {
    use std::{
        env, thread,
        time::{Duration, Instant},
    };
    if let Some(folder) = env::var_os("HUE_TEST_RETARGET_CHILD") {
        let folder = PathBuf::from(folder);
        fs::write(folder.join("ready"), b"ready").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !folder.join("go").exists() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            hue::installation::executable_path().unwrap(),
            folder.join("a")
        );
        return;
    }
    let s = Scratch::new();
    let actual = hue::installation::executable_path().unwrap();
    fs::copy(&actual, s.0.join("a")).unwrap();
    fs::copy(&actual, s.0.join("b")).unwrap();
    let link = s.0.join("activate");
    std::os::unix::fs::symlink("a", &link).unwrap();
    let mut child = Command::new(&link)
        .args(["--exact", "retarget_does_not_change_running_executable"])
        .env("HUE_TEST_RETARGET_CHILD", &s.0)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !s.0.join("ready").exists() {
        assert!(Instant::now() < deadline);
        assert!(child.try_wait().unwrap().is_none());
        thread::sleep(Duration::from_millis(10));
    }
    std::os::unix::fs::symlink("b", s.0.join("next")).unwrap();
    fs::rename(s.0.join("next"), &link).unwrap();
    fs::write(s.0.join("go"), b"go").unwrap();
    assert!(child.wait().unwrap().success());
}
