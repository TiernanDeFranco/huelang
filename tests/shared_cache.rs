use serde_json::Value;
#[path = "../crates/huec/std_bundle.rs"]
mod std_bundle;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "hue-shared-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        for name in ["a", "b"] {
            fs::create_dir(path.join(name)).unwrap();
        }
        Self(path)
    }
    fn write(&self, project: &str, name: &str, source: &str) {
        fs::write(self.0.join(project).join(name), source).unwrap();
    }
    fn run(&self, cli: &Path, project: &str, args: &[&str], shared: bool) -> Value {
        let mut cmd = Command::new(cli);
        cmd.current_dir(self.0.join(project))
            .env_remove("HUE_CACHE_DIR")
            .env("LOCALAPPDATA", self.0.join("profile"))
            .env("HOME", self.0.join("profile"))
            .env("XDG_CACHE_HOME", self.0.join("profile"))
            .args(args)
            .arg("--json");
        if shared {
            cmd.arg("--shared-cache").arg(self.0.join("cache"));
        }
        let out = cmd.output().unwrap();
        assert!(
            matches!(out.status.code(), Some(0 | 1)),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "{e}: stdout={} stderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        })
    }
    fn verify(&self, project: &str, args: &[&str], shared: bool) -> Value {
        let mut flags = vec!["verify", "main.hue", "--cache-explain", "--audit"];
        flags.extend_from_slice(args);
        self.run(
            Path::new(env!("CARGO_BIN_EXE_hue")),
            project,
            &flags,
            shared,
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn decision<'a>(report: &'a Value, name: &str) -> &'a Value {
    &report["verification_cache"]["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["function"] == name)
        .unwrap()["decision"]
}
fn equivalent(actual: &Value, clean: &Value) {
    for key in ["ok", "status", "diagnostics", "verification", "audit"] {
        assert_eq!(actual[key], clean[key], "{key}");
    }
}

#[test]
fn shared_std_rebases_proofs_and_rechecks_the_new_caller() {
    let f = Fixture::new();
    f.write(
        "a",
        "main.hue",
        "use std::array::get_i32; fn main() -> i32 { let a = [1,2]; get_i32(&a, 1) }",
    );
    f.write("b", "main.hue", "use std::array::get_i32; fn extra() -> i32 { 3 } fn main() -> i32 { let b = [1,2]; get_i32(&b, helper::index()) }");
    f.write("b", "helper.hue", "pub fn index() -> usize { 1 }");
    let check = |project| {
        let report = f.verify(
            project,
            &["--timings", "--deny-trust", "--deny-unchecked"],
            true,
        );
        equivalent(
            &report,
            &f.verify(
                project,
                &["--clean", "--deny-trust", "--deny-unchecked"],
                true,
            ),
        );
        report
    };
    let seed = check("a");
    assert_eq!(seed["status"], "VERIFIED");
    let count = seed["timings"][0]["std_verify_misses"].as_u64().unwrap();
    assert!(count > 0);
    let changed = check("b");
    assert_eq!(changed["status"], "VERIFIED");
    assert_eq!(changed["timings"][0]["std_verify_hits"], count);
    assert_ne!(decision(&changed, "pkg::main::main"), "persistent_hit");
    f.write("b", "helper.hue", "pub fn index() -> usize { 2 }");
    let bad = check("b");
    assert_eq!(bad["status"], "REJECTED");
    assert_eq!(bad["timings"][0]["std_verify_hits"], count);
    assert_ne!(decision(&bad, "pkg::main::main"), "persistent_hit");
    assert_eq!(decision(&bad, "std::array::get_i32"), "persistent_hit");
    let policy = f.verify("a", &["--timings", "--assume-allocation-success"], true);
    assert_eq!(policy["timings"][0]["std_verify_hits"], 0);
    f.write("a", "main.hue", "#[target(freestanding)]\nuse std::array::get_i32; fn main() -> i32 { let a = [1,2]; get_i32(&a, 1) }");
    let firmware = check("a");
    assert_eq!(firmware["status"], "VERIFIED");
    assert_eq!(firmware["timings"][0]["std_verify_misses"], count);
    assert_eq!(check("a")["timings"][0]["std_verify_hits"], count);
}

#[test]
fn installed_std_rebases_reached_calls_and_invalidates_same_size_edits() {
    let f = Fixture::new();
    let install = f.0.join("install");
    let dir = install.join("std/src");
    fs::create_dir_all(&dir).unwrap();
    let cli = install.join(format!("hue{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_hue"), &cli).unwrap();
    fs::write(install.join("hue-portable.json"), r#"{"format":1}"#).unwrap();
    fs::write(dir.join("lib.hue"), "").unwrap();
    let library = "fn leaf(i: usize) -> usize req: [i < 4] { i } pub fn read(i: usize) -> usize req: [i < 4] { leaf(i) }";
    fs::write(dir.join("probe.hue"), library).unwrap();
    f.write(
        "a",
        "main.hue",
        "use std::probe::read; fn main() -> usize { read(1) }",
    );
    f.write("b", "main.hue", "use std::probe::read; fn extra() -> usize { 42 } fn main() -> usize { read(helper::index()) }");
    f.write("b", "helper.hue", "pub fn index() -> usize { 3 }");
    let check = |project| {
        let args = [
            "verify",
            "main.hue",
            "--cache-explain",
            "--timings",
            "--audit",
        ];
        let report = f.run(&cli, project, &args, false);
        let mut clean = args.to_vec();
        clean.push("--clean");
        equivalent(&report, &f.run(&cli, project, &clean, false));
        report
    };
    assert_eq!(check("a")["status"], "VERIFIED");
    let warm = check("b");
    assert_eq!(warm["status"], "VERIFIED");
    assert_eq!(warm["timings"][0]["std_verify_hits"], 2);
    fs::write(dir.join("probe.hue"), library.replacen("i < 4", "i < 3", 1)).unwrap();
    let bad = check("b");
    assert_eq!(bad["timings"][0]["std_verify_hits"], 0);
    assert_eq!(bad["status"], "REJECTED");
    assert_ne!(decision(&bad, "std::probe::read"), "persistent_hit");
    // An identical interface with a trusted implementation must never
    // publish an independent proof of either the leaf or its wrapper.
    let conditional = library.replace(
        "{ i }",
        r#"{ #[trust(i < 3, reason = "external limit")]; i }"#,
    );
    fs::write(dir.join("probe.hue"), conditional).unwrap();
    for _ in 0..2 {
        let report = check("a");
        assert_eq!(report["status"], "CONDITIONAL");
        assert_eq!(report["audit"]["summary"]["conditional_sites"], 1);
        assert_eq!(report["audit"]["summary"]["conditional_functions"], 3);
        assert_eq!(report["timings"][0]["std_verify_hits"], 0);
    }
    let denied = f.run(
        &cli,
        "a",
        &["verify", "main.hue", "--audit", "--deny-trust"],
        false,
    );
    assert_eq!(denied["ok"], false);
    fs::write(dir.join("probe.hue"), library).unwrap();
    assert_eq!(check("b")["timings"][0]["std_verify_hits"], 2);
}

#[test]
fn installed_std_upgrade_cannot_reuse_a_different_snapshot_or_legacy_tree() {
    let f = Fixture::new();
    let install = f.0.join("install");
    let legacy = install.join("std/src");
    fs::create_dir_all(&legacy).unwrap();
    let cli = install.join(format!("hue{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_hue"), &cli).unwrap();
    let identity = Command::new(&cli)
        .args(["--version", "--json"])
        .output()
        .unwrap();
    let mut manifest: Value = serde_json::from_slice(&identity.stdout).unwrap();
    manifest["format"] = 2.into();
    let (id, files) =
        std_bundle::snapshot(&Path::new(env!("CARGO_MANIFEST_DIR")).join("std/src")).unwrap();
    assert_eq!(manifest["std_sha256"], id);
    let dir = install.join("std").join(&id).join("src");
    for (name, bytes) in files {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let marker = install.join("hue-portable.json");
    let select = |meta: &Value| fs::write(&marker, meta.to_string()).unwrap();
    select(&manifest);
    let source = "use std::collections::sparse::Key; fn main() -> i32 { let k = Key { slot: 0, generation: 7 }; i32(k.generation) }";
    f.write("a", "main.hue", source);
    let check = || f.run(&cli, "a", &["verify", "main.hue", "--cache-explain"], true);
    let reject =
        |msg: &str| {
            let report = check();
            assert_eq!(report["ok"], false, "{report:#}");
            assert!(
                report["diagnostics"].as_array().unwrap().iter().any(
                    |d| d["code"] == "HUE-R011" && d["message"].as_str().unwrap().contains(msg)
                ),
                "{report:#}"
            );
        };
    assert_eq!(check()["status"], "VERIFIED");
    assert_eq!(decision(&check(), "pkg::main::main"), "persistent_hit");
    for field in ["version", "compiler_build", "std_sha256", "format"] {
        let mut wrong = manifest.clone();
        wrong[field] = "stale".into();
        select(&wrong);
        reject("does not match");
    }
    select(&manifest);
    fs::rename(&dir, legacy.join("old")).unwrap();
    fs::copy(legacy.join("old/lib.hue"), legacy.join("lib.hue")).unwrap();
    reject("bundled standard library is missing");
    fs::rename(legacy.join("old"), &dir).unwrap();
    assert_eq!(check()["status"], "VERIFIED");
    // A matching manifest never substitutes for checking the actual inputs.
    fs::write(
        dir.join("collections/sparse.hue"),
        "pub struct Key { pub slot: usize }",
    )
    .unwrap();
    assert_ne!(std_bundle::snapshot(&dir).unwrap().0, id);
    assert_eq!(check()["ok"], false);
}

#[test]
fn installed_compiler_discovers_a_private_cache_across_projects() {
    let f = Fixture::new();
    let install = f.0.join("install");
    fs::create_dir(&install).unwrap();
    let cli = install.join(format!("hue{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_hue"), &cli).unwrap();
    fs::write(install.join("hue-portable.json"), r#"{"format":1}"#).unwrap();
    let base = f.0.join("user");
    let cache = match std::env::consts::OS {
        "windows" => base.join("Hue/cache"),
        "macos" => base.join("Library/Caches/Hue"),
        "linux" => base.join("hue"),
        _ => return,
    };
    for project in ["a", "b"] {
        f.write(project, "main.hue", "fn main() -> i32 { 7 }");
    }
    let verify = |project: &str, extra: &[&str]| {
        let result = Command::new(&cli)
            .current_dir(f.0.join(project))
            .env_remove("HUE_CACHE_DIR")
            .env("LOCALAPPDATA", &base)
            .env("HOME", &base)
            .env("XDG_CACHE_HOME", &base)
            .args(["verify", "main.hue", "--json", "--cache-explain", "--audit"])
            .args(extra)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let clean = verify("a", &["--clean"]);
    verify("a", &["--proof-cache", "private.json"]);
    verify("b", &["--shared-cache", "other"]);
    assert!(f.0.join("a/private.json").is_file());
    assert!(f.0.join("b/other/proofs-v1.json").is_file());
    assert!(!cache.exists());
    let cold = verify("a", &[]);
    assert_ne!(decision(&cold, "pkg::main::main"), "persistent_hit");
    let snapshot = cache.join("proofs-v1.json");
    let saved = fs::read(&snapshot).unwrap();
    let warm = verify("b", &[]);
    assert_eq!(decision(&warm, "pkg::main::main"), "persistent_hit");
    equivalent(&warm, &clean);
    f.write("b", "main.hue", "fn main() -> i32 { 8 }");
    let changed = verify("b", &["--clean"]);
    assert_eq!(fs::read(&snapshot).unwrap(), saved);
    let edited = verify("b", &[]);
    assert_ne!(decision(&edited, "pkg::main::main"), "persistent_hit");
    equivalent(&edited, &changed);
    assert!(!cache.join("syntax-v1").exists());
    for project in ["a", "b"] {
        f.write(
            project,
            "main.hue",
            &format!("{}fn main() -> i32 {{ 7 }}", " ".repeat(132000)),
        );
    }
    verify("a", &["--proof-cache", "private.json"]);
    verify("b", &["--clean"]);
    assert!(!cache.join("syntax-v1").exists());
    let parsed = verify("a", &["--timings"]);
    let reused = verify("b", &["--timings"]);
    assert_eq!(parsed["timings"][0]["persistent_parse_hits"], 0);
    assert_eq!(reused["timings"][0]["persistent_parse_hits"], 1);
    equivalent(&reused, &verify("b", &["--clean"]));
    assert_eq!(fs::read_dir(&install).unwrap().count(), 2);
}

#[test]
fn warm_subset_keeps_other_projects_until_the_budget_shrinks() {
    let f = Fixture::new();
    f.write("a", "main.hue", "fn main() -> i32 { 7 }");
    f.write(
        "b",
        "main.hue",
        "fn other() -> i32 { 13 } fn main() -> i32 { other() }",
    );
    let snapshot = f.0.join("cache/proofs-v1.json");
    let verify = |project, budget: &str| {
        let report = f.verify(
            project,
            &["--timings", "--proof-cache-budget", budget],
            true,
        );
        equivalent(&report, &f.verify(project, &["--clean"], true));
        assert_eq!(report["status"], "VERIFIED");
        let stats = &report["timings"][0]["persistent_cache"];
        assert_eq!(stats["write_failed"], false);
        stats.clone()
    };
    let full = "16777216";
    assert_eq!(verify("a", full)["stored"], 1);
    let one = fs::read(&snapshot).unwrap();
    assert_eq!(verify("b", full)["retained"], 3);
    let both = fs::read(&snapshot).unwrap();
    let warm = verify("a", full);
    assert_eq!(warm["hits"], 1);
    assert_eq!(warm["stored"], 0);
    assert_eq!(warm["retained"], 3);
    assert_eq!(fs::read(&snapshot).unwrap(), both);
    let exact = one.len().to_string();
    let trim = verify("a", &exact);
    assert_eq!(trim["hits"], 1);
    assert_eq!(trim["skipped_for_budget"], 2);
    assert_eq!(fs::read(&snapshot).unwrap(), one);
    assert_eq!(verify("a", &exact)["stored"], 0);
    assert_eq!(verify("b", full)["misses"], 2);
    assert_eq!(fs::read(&snapshot).unwrap(), both);
}

#[test]
fn shared_proofs_reuse_relocated_sources_and_keep_edited_variants() {
    let f = Fixture::new();
    let src = "fn independent() -> i32 { 7 }\nfn main() -> i32 { independent() }";
    for p in ["a", "b"] {
        f.write(p, "main.hue", src);
    }
    let cold = f.verify("a", &[], true);
    assert_eq!(cold["ok"], true, "{cold:#}");
    assert_ne!(decision(&cold, "pkg::main::independent"), "persistent_hit");
    let relocated = f.verify("b", &[], true);
    assert_eq!(
        decision(&relocated, "pkg::main::independent"),
        "persistent_hit",
        "{relocated:#}"
    );
    equivalent(&relocated, &f.verify("b", &["--clean"], false));
    let stats=&relocated["verification_cache"]["persistent"];
    assert_eq!(stats["reused_without_reencode"],stats["hits"]);
    assert_eq!(stats["stored"],0);
    f.write("b", "main.hue", &src.replace("7", "8"));
    let edit = f.verify("b", &[], true);
    assert_ne!(decision(&edit, "pkg::main::independent"), "persistent_hit");
    equivalent(&edit, &f.verify("b", &["--clean"], false));
    // Both worktrees keep their independent version without ping-pong invalidation.
    for p in ["a", "b"] {
        let warm = f.verify(p, &[], true);
        assert_eq!(decision(&warm, "pkg::main::independent"), "persistent_hit");
    }
    let snapshot = f.0.join("cache/proofs-v1.json");
    let prior = fs::read(&snapshot).unwrap();
    f.verify("b", &["--clean"], true);
    assert_eq!(fs::read(&snapshot).unwrap(), prior);
    fs::write(&snapshot, b"corrupt cache").unwrap();
    let corrupt = f.verify("a", &[], true);
    assert_ne!(
        decision(&corrupt, "pkg::main::independent"),
        "persistent_hit"
    );
    equivalent(&corrupt, &f.verify("a", &["--clean"], false));
}

// Use real generic call resolution to cross the admission threshold.
fn call_heavy_module(source: &mut String) {
    source.push_str("fn keep<T: Copy>(x: T) -> T { x }\n");
    for i in 0..128 {
        source.push_str(&format!("fn h_{i}(n: i32) -> i32 {{ "));
        for j in 0..16 {
            source.push_str(&format!("let v{j} = keep(n); "));
        }
        source.push_str("v15 }\n");
    }
}

#[test]
fn persistent_bodies_recheck_imported_types_calls_and_verification() {
    let f = Fixture::new();
    let mut source = String::from(
        "use model::{Meter, limit};\nfn main() -> i32 { limit(2) }\n\
         fn construct() { let m = Meter { used: 2, total: 2 }; }\n",
    );
    call_heavy_module(&mut source);
    let dep = "#[invariant(used <= total)]\npub struct Meter { pub used: usize, pub total: usize }\n\
               pub fn limit(n: i32) -> i32 req: [n <= 2] { n }";
    for project in ["a", "b"] {
        f.write(project, "main.hue", &source);
        f.write(project, "model.hue", dep);
    }
    let check = |project, hits: usize, ok: bool| {
        let flags = ["--timings", "--deny-trust", "--deny-unchecked"];
        let report = f.verify(project, &flags, true);
        let clean = f.verify(
            project,
            &["--clean", "--timings", "--deny-trust", "--deny-unchecked"],
            true,
        );
        equivalent(&report, &clean);
        assert_eq!(clean["timings"][0]["persistent_type_hits"], 0);
        assert_eq!(report["ok"], ok, "{}", report["diagnostics"]);
        assert_eq!(
            report["timings"][0]["persistent_type_hits"], hits,
            "{}",
            report["diagnostics"]
        );
        report
    };
    check("a", 0, true);
    check("b", 131, true);
    // The caller is still well typed. Its proof must depend on the new req.
    f.write("b", "model.hue", &dep.replace("n <= 2", "n <  2"));
    let invalid = check("b", 131, false);
    assert_ne!(decision(&invalid, "pkg::main::main"), "persistent_hit");
    f.write(
        "b",
        "model.hue",
        &dep.replace("used <= total", "used <  total"),
    );
    check("b", 130, false);
    f.write(
        "b",
        "model.hue",
        &dep.replace("-> i32 req: [n <= 2] { n }", "-> bool { true }"),
    );
    check("b", 130, false);
    f.write("b", "model.hue", dep);
    check("b", 131, true);
    f.write("b", "main.hue", &source.replace("limit(2)", "limit(3)"));
    check("b", 0, false);
    f.write("b", "main.hue", &source);
    check("b", 131, true);
    let dir = f.0.join("cache/typed-v1");
    for entry in fs::read_dir(&dir).unwrap() {
        let file = entry.unwrap().path();
        if file.extension().is_some_and(|ext| ext == "ir") {
            let mut bytes = fs::read(&file).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            fs::write(file, bytes).unwrap();
        }
    }
    check("b", 0, true);
    check("b", 131, true);
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(dir.join("lock"))
        .unwrap();
    lock.try_lock().unwrap();
    check("b", 0, true);
    drop(lock);
    check("b", 131, true);
}

#[test]
fn persistent_bodies_preserve_sparse_store_contracts_after_relocation() {
    let f = Fixture::new();
    let model = include_str!("../examples/sparse_store/model.hue");
    let mut ops = include_str!("../examples/sparse_store/ops.hue").to_owned();
    ops.push('\n');
    call_heavy_module(&mut ops);
    for project in ["a", "b"] {
        f.write(
            project,
            "main.hue",
            include_str!("../examples/sparse_store/main.hue"),
        );
        f.write(
            project,
            "issue.hue",
            include_str!("../examples/sparse_store/issue.hue"),
        );
        f.write(project, "model.hue", model);
        f.write(project, "ops.hue", &ops);
    }
    let verify = |project: &str, clean| {
        let mut flags = vec!["--timings", "--deny-trust", "--deny-unchecked"];
        if clean {
            flags.push("--clean");
        }
        f.verify(project, &flags, true)
    };
    assert_eq!(verify("a", false)["ok"], true);
    let warm = verify("b", false);
    assert_eq!(warm["ok"], true);
    // 129 generated functions plus the four generic store methods.
    assert_eq!(warm["timings"][0]["persistent_type_hits"], 133);
    equivalent(&warm, &verify("b", true));
    f.write(
        "b",
        "model.hue",
        &model.replace(
            "entities.len == components.len",
            "entities.len <= components.len",
        ),
    );
    let weakened = verify("b", false);
    assert_eq!(weakened["ok"], false);
    assert_eq!(weakened["timings"][0]["persistent_type_hits"], 0);
    equivalent(&weakened, &verify("b", true));
}

#[test]
fn cached_sparse_observer_needs_the_current_component_write_limit() {
    let f = Fixture::new();
    let mut main = include_str!("fixtures/std_stress_sparse_survival.hue").replace(
        "let previous = (*p).components.data[row];",
        "let previous = #snapshot[(*p).components.data[row]];",
    );
    main.push_str("\nmacro snapshot { ($x:expr) => { $x } }\n");
    // Exercise both persistent frontend layers in the observer's module.
    call_heavy_module(&mut main);
    let main = main.replace("v15 }", "#snapshot[v15] }");
    let ops = include_str!("../examples/sparse_store/ops.hue");
    for project in ["a", "b"] {
        f.write(project, "main.hue", &main);
        f.write(
            project,
            "model.hue",
            include_str!("../examples/sparse_store/model.hue"),
        );
        f.write(project, "ops.hue", ops);
    }
    let verify = |project| {
        f.verify(
            project,
            &["--timings", "--deny-trust", "--deny-unchecked"],
            true,
        )
    };
    let cold = verify("a");
    assert_eq!(cold["status"], "VERIFIED", "{}", cold["diagnostics"]);
    let warm = verify("b");
    let observer = "pkg::main::preserve";
    assert_eq!(decision(&warm, observer), "persistent_hit");
    assert_eq!(warm["timings"][0]["persistent_expansion_hits"], 129);
    let bodies = warm["timings"][0]["persistent_type_hits"].as_u64().unwrap();
    assert!(bodies > 129, "{bodies}");
    // Preserve every coordinate. Only the callee's guarantee changes.
    let limit = "WritesOnly((*self).components.data, index),";
    let edited = ops.replace(limit, &" ".repeat(limit.len()));
    assert_ne!(ops, edited);
    f.write("b", "ops.hue", &edited);
    for hits in [0, 129] {
        let bad = verify("b");
        assert_eq!(bad["timings"][0]["persistent_expansion_hits"], hits);
        assert_eq!(bad["timings"][0]["persistent_type_hits"], bodies);
        assert_ne!(decision(&bad, observer), "persistent_hit");
        assert_eq!(bad["status"], "REJECTED");
        assert!(
            bad["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "HUE-M009"
                    && d["location"]["source_line"]
                        .as_str()
                        .is_some_and(|line| line.contains("components.data[row] == previous"))),
            "{}",
            bad["diagnostics"]
        );
        equivalent(
            &bad,
            &f.verify("b", &["--clean", "--deny-trust", "--deny-unchecked"], true),
        );
    }
}

#[test]
fn persistent_bodies_never_import_a_policy_decision() {
    let f = Fixture::new();
    let mut source =
        String::from("fn main(i: usize) { #[trust(i < 4, reason = \"external input\")]; }\n");
    call_heavy_module(&mut source);
    f.write("a", "main.hue", &source);
    let accepted = f.verify("a", &["--timings"], true);
    assert_eq!(accepted["ok"], true);
    assert_eq!(accepted["timings"][0]["persistent_type_hits"], 0);
    let warm = f.verify("a", &["--timings"], true);
    assert_eq!(warm["timings"][0]["persistent_type_hits"], 130);
    equivalent(&warm, &accepted);
    let denied = f.verify("a", &["--timings", "--deny-trust"], true);
    assert_eq!(denied["ok"], false);
    assert_eq!(denied["timings"][0]["persistent_type_hits"], 130);
    equivalent(&denied, &f.verify("a", &["--clean", "--deny-trust"], true));
    let unchecked = source.replace(
        "#[trust(i < 4, reason = \"external input\")];",
        "let a: [i32; 2] = [0,1]; #[unchecked(bounds, reason = \"probe\")] let x = a[i];",
    );
    assert_ne!(source, unchecked);
    f.write("a", "main.hue", &unchecked);
    let changed = f.verify("a", &["--timings"], true);
    assert_eq!(changed["timings"][0]["persistent_type_hits"], 0);
    assert_eq!(changed["audit"]["summary"]["unchecked_sites"], 1);
    let denied = f.verify("a", &["--timings", "--deny-unchecked"], true);
    assert_eq!(denied["ok"], false);
    assert_eq!(denied["timings"][0]["persistent_type_hits"], 130);
    equivalent(
        &denied,
        &f.verify("a", &["--clean", "--deny-unchecked"], true),
    );
}

#[test]
fn pattern_cache_rechecks_expanded_code_and_preserves_origins() {
    let f = Fixture::new();
    let definition = "pub macro score { ($a:expr, $b:expr) => { $a + $b } }";
    let mut source = String::from("use model::score;\n");
    for i in 0..150 {
        source.push_str(&format!(
            "fn f_{i}() -> i32 ens: [result == 10] {{ #score[1+2,3+4] }}\n"
        ));
    }
    source.push_str("fn main() -> i32 { f_0() }");
    for project in ["a", "b"] {
        f.write(project, "main.hue", &source);
        f.write(project, "model.hue", definition);
    }
    let check = |project, hits: usize, ok: bool| {
        let report = f.verify(
            project,
            &["--timings", "--deny-trust", "--deny-unchecked"],
            true,
        );
        let clean = f.verify(
            project,
            &["--timings", "--deny-trust", "--deny-unchecked", "--clean"],
            true,
        );
        equivalent(&report, &clean);
        assert_eq!(report["ok"], ok);
        assert_eq!(clean["timings"][0]["persistent_expansion_hits"], 0);
        assert_eq!(report["timings"][0]["persistent_expansion_hits"], hits);
        report
    };
    check("a", 0, true);
    check("b", 150, true);
    // A captured zero creates a rejected division inside generated code.
    // Replaying the spelling and origin map must reproduce its diagnostic.
    let invalid = source.replacen("1+2,3+4", "1/0,3+4", 1);
    f.write("b", "main.hue", &invalid);
    check("b", 0, false);
    let bad = check("b", 150, false);
    assert!(bad["diagnostics"].as_array().unwrap().iter().any(|d| {
        let trace = &d["expansion_trace"][0];
        d["code"] == "HUE-M007"
            && trace["invocation"]["source_line"]
                .as_str()
                .is_some_and(|line| line.contains("#score[1/0,3+4]"))
            && trace["definition"]["path"]
                .as_str()
                .is_some_and(|path| path.ends_with("model.hue"))
    }));
    f.write("b", "main.hue", &source);
    f.write("b", "model.hue", &definition.replace("$a + $b", "$a - $b"));
    check("b", 0, false);
    check("b", 150, false);
    f.write(
        "b",
        "model.hue",
        &definition.replace("$a:expr", "$a:invalid"),
    );
    check("b", 0, false);
    f.write("b", "model.hue", definition);
    check("b", 150, true);
    let dir = f.0.join("cache/patterns-v1");
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "mac") {
            fs::write(path, [0u8; 64]).unwrap();
        }
    }
    check("b", 0, true);
    check("b", 150, true);
    let nested = source
        .replace("model::score", "model::twice")
        .replace("#score[1+2,3+4]", "#twice[2+3]");
    f.write("b", "main.hue", &nested);
    f.write(
        "b",
        "model.hue",
        &format!("pub macro twice {{ ($n:expr) => {{ #score[$n, $n] }} }} {definition}"),
    );
    check("b", 0, true);
    check("b", 300, true);
}

#[test]
fn persistent_syntax_rebinds_imports_and_rechecks_policy_and_source() {
    let f = Fixture::new();
    let source = format!(
        "{}\nuse helper::Meter; fn main() {{ let m = Meter {{used: 2, total: 2}}; }}",
        "// padding\n".repeat(12500)
    );
    let helper =
        "#[invariant(used <= total)]\npub struct Meter { pub used: usize, pub total: usize }";
    for project in ["a", "b"] {
        f.write(project, "main.hue", &source);
        f.write(project, "helper.hue", helper);
    }
    let check = |project, hits, flags: &[&str]| {
        let mut args = vec!["--timings"];
        args.extend_from_slice(flags);
        let report = f.verify(project, &args, true);
        assert_eq!(
            report["timings"][0]["persistent_parse_hits"], hits,
            "{}",
            report["diagnostics"]
        );
        args.push("--clean");
        let clean = f.verify(project, &args, true);
        assert_eq!(clean["timings"][0]["persistent_parse_hits"], 0);
        equivalent(&report, &clean);
        report
    };
    assert_eq!(check("a", 0, &[])["ok"], true);
    assert_eq!(check("b", 1, &[])["ok"], true);
    f.write("b", "helper.hue", &helper.replace("<=", "< "));
    assert_eq!(check("b", 1, &[])["ok"], false);
    f.write("b", "helper.hue", helper);
    f.write("b", "main.hue", &source.replace("used: 2", "used: 3"));
    assert_eq!(check("b", 0, &[])["ok"], false);
    let trusted =
        format!("{source}\nfn gate(i: usize) {{ #[trust(i < 4, reason = \"external input\")]; }}");
    f.write("b", "main.hue", &trusted);
    assert_eq!(check("b", 0, &[])["ok"], true);
    assert_eq!(check("b", 1, &["--deny-trust"])["ok"], false);
    f.write("b", "main.hue", &source.replace("used: 2", "used: )"));
    for _ in 0..2 {
        assert_eq!(check("b", 0, &[])["ok"], false);
    }
}

#[test]
fn persistent_syntax_keys_the_entry_projection_and_source_index() {
    let f = Fixture::new();
    let child = format!(
        "{}#[target(Windows)] pub fn win() -> i32 {{ 7 }}
        #[target(Linux)] pub fn linux() -> i32 {{ 9 }}
        pub fn common() -> i32 {{ 1 }}",
        " ".repeat(132000)
    );
    f.write("a", "child.hue", &child);
    // Force a different source index by making the import transitive.
    // Adding a sibling alone need not change traversal order.
    f.write(
        "a",
        "extra.hue",
        "use pkg::child::common; pub fn other() -> i32 { common() }",
    );
    let host_inactive = usize::from(!cfg!(any(windows, target_os = "linux")));
    for (target, path, hits) in [
        ("hosted", "child::common", 0),
        ("hosted", "child::common", 1),
        ("freestanding", "child::common", host_inactive),
        ("freestanding", "child::common", 1),
        ("hosted", "extra::other", 0),
        ("hosted", "extra::other", 1),
    ] {
        f.write(
            "a",
            "main.hue",
            &format!("#[target({target})] use {path}; fn main() -> i32 {{ 0 }}"),
        );
        let report = f.verify("a", &["--timings"], true);
        assert_eq!(report["ok"], true, "{}", report["diagnostics"]);
        assert_eq!(
            report["timings"][0]["persistent_parse_hits"], hits,
            "{target} {path}"
        );
        equivalent(&report, &f.verify("a", &["--clean"], true));
    }
}

#[test]
fn persistent_syntax_handles_deep_expression_chains() {
    let f = Fixture::new();
    let source = format!(
        "{}fn main() -> i32 {{ {}0 }}",
        " ".repeat(132000),
        "0 + ".repeat(100)
    );
    f.write("a", "main.hue", &source);
    let clean = f.verify("a", &["--clean"], true);
    assert_eq!(clean["ok"], true);
    for expected in [0, 1] {
        let report = f.verify("a", &["--timings"], true);
        assert_eq!(report["timings"][0]["persistent_parse_hits"], expected);
        equivalent(&report, &clean);
    }
}

#[test]
fn persistent_syntax_ignores_corruption_and_contention() {
    let f = Fixture::new();
    let source = format!("{}fn main() -> i32 {{ 0 }}", " ".repeat(132000));
    f.write("a", "main.hue", &source);
    let check = |hits| {
        let report = f.verify("a", &["--timings"], true);
        assert_eq!(report["ok"], true);
        assert_eq!(report["timings"][0]["persistent_parse_hits"], hits);
    };
    check(0);
    check(1);
    let dir = f.0.join("cache/syntax-v1");
    let file = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|ext| ext == "ast"))
        .unwrap();
    let mut bytes = fs::read(&file).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&file, &bytes).unwrap();
    let clean = f.verify("a", &["--clean", "--timings"], true);
    assert_eq!(clean["ok"], true);
    assert_eq!(fs::read(&file).unwrap(), bytes);
    check(0);
    check(1);
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(dir.join("lock"))
        .unwrap();
    lock.try_lock().unwrap();
    check(0);
    drop(lock);
    check(1);
}

#[test]
fn shared_proof_checks_changed_contracts_and_trust_policy() {
    let f = Fixture::new();
    let source = "use helper::Meter;\nfn main() { let meter = Meter {used: 2, total: 2}; }\nfn unrelated() -> i32 { 9 }";
    let helper = "contract Fits(a: usize, b: usize) { a <= b }\n#[invariant(Fits(used, total))]\npub struct Meter { pub used: usize, pub total: usize }";
    for p in ["a", "b"] {
        f.write(p, "main.hue", source);
        f.write(p, "helper.hue", helper);
    }
    assert_eq!(f.verify("a", &[], true)["ok"], true);
    let warm = f.verify("b", &[], true);
    assert_eq!(decision(&warm, "pkg::main::main"), "persistent_hit");
    f.write("b", "helper.hue", &helper.replace("a <= b", "a <  b"));
    let invalid = f.verify("b", &[], true);
    assert_eq!(invalid["ok"], false);
    assert_ne!(decision(&invalid, "pkg::main::main"), "persistent_hit");
    assert_eq!(decision(&invalid, "pkg::main::unrelated"), "persistent_hit");
    equivalent(&invalid, &f.verify("b", &["--clean"], false));
    f.write(
        "b",
        "main.hue",
        "fn main(i: usize) { #[trust(i < 4, reason = \"external input\")]; }",
    );
    let denied = f.verify("b", &["--deny-trust"], true);
    assert_eq!(denied["ok"], false);
    equivalent(&denied, &f.verify("b", &["--deny-trust", "--clean"], false));
}

#[test]
#[ignore = "requires bundled Windows C compiler and Cranelift"]
fn restored_bodies_generate_current_native_code() {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        return;
    }
    let f = Fixture::new();
    let cli = PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").unwrap());
    let mut source = String::from("use model::value; fn main() -> i32 { h_127(value()) }\n");
    call_heavy_module(&mut source);
    for project in ["a", "b"] {
        f.write(project, "main.hue", &source);
        f.write(project, "model.hue", "pub fn value() -> i32 { 13 }");
    }
    // Seed only frontend and proof entries. Both backends must lower
    // the restored caller and observe the current out-of-module body.
    let cold = f.run(&cli, "a", &["verify", "main.hue", "--timings"], true);
    assert_eq!(cold["ok"], true);
    for expected in [13, 29] {
        f.write(
            "b",
            "model.hue",
            &format!("pub fn value() -> i32 {{ {expected} }}"),
        );
        for backend in ["c", "cranelift"] {
            let report = f.run(
                &cli,
                "b",
                &[
                    "build",
                    "main.hue",
                    "--backend",
                    backend,
                    "--timings",
                    "--out",
                    "app.exe",
                ],
                true,
            );
            assert_eq!(report["ok"], true, "{}", report["diagnostics"]);
            assert_eq!(report["timings"][0]["persistent_type_hits"], 130);
            let status = Command::new(f.0.join("b/app.exe")).status().unwrap();
            assert_eq!(status.code(), Some(expected));
        }
    }
}

#[test]
#[ignore = "requires bundled Windows C compiler"]
fn shared_generated_c_objects_cross_project_and_invalidate() {
    if !cfg!(windows) {
        return;
    }
    let f = Fixture::new();
    let cli = PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let src = "fn main() -> i32 { 0 }";
    for p in ["a", "b"] {
        f.write(p, "main.hue", src);
    }
    let flags = ["build", "main.hue", "--backend", "c", "--out", "app.exe"];
    let cold = f.run(&cli, "a", &flags, true);
    assert_eq!(cold["ok"], true, "{cold:#}");
    let warm = f.run(&cli, "b", &flags, true);
    assert_eq!(warm["ok"], true, "{warm:#}");
    assert!(
        warm["native"]["c_cache_hits"].as_u64().unwrap() > 0,
        "{warm:#}"
    );
    let run = |p: &str| {
        Command::new(f.0.join(p).join("app.exe"))
            .status()
            .unwrap()
            .code()
    };
    assert_eq!(run("a"), Some(0));
    assert_eq!(run("b"), Some(0));
    f.write("b", "main.hue", &src.replace("0", "7"));
    let changed = f.run(&cli, "b", &flags, true);
    assert_eq!(changed["ok"], true, "{changed:#}");
    assert_eq!(run("b"), Some(7));
    let mut release = flags.to_vec();
    release.push("--release");
    let changed_profile = f.run(&cli, "a", &release, true);
    assert_eq!(changed_profile["native"]["c_cache_hits"], 0);
    assert_eq!(run("a"), Some(0));
    release.push("--clean");
    let clean = f.run(&cli, "a", &release, true);
    assert_eq!(clean["native"]["c_cache_hits"], 0);
    assert_eq!(run("a"), Some(0));
}

#[test]
#[ignore = "requires the native Windows or Linux x64 toolchain"]
fn cranelift_cache_reuses_objects_but_freshly_checks_and_links() {
    if !cfg!(all(
        target_arch = "x86_64",
        any(windows, target_os = "linux")
    )) {
        return;
    }
    let f = Fixture::new();
    let cli = PathBuf::from(
        std::env::var_os("HUE_TEST_PORTABLE_CLI")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_hue").into()),
    );
    let src = "fn main() -> i32 { 0 }";
    for p in ["a", "b"] {
        f.write(p, "main.hue", src);
    }
    let flags = [
        "build",
        "main.hue",
        "--backend",
        "cranelift",
        "--out",
        "app.exe",
    ];
    let run = |p: &str| {
        Command::new(f.0.join(p).join("app.exe"))
            .status()
            .unwrap()
            .code()
    };
    let cold = f.run(&cli, "a", &flags, true);
    assert_eq!(cold["ok"], true, "{cold:#}");
    assert_eq!(cold["native"]["cranelift_cache_hit"], false);
    let warm = f.run(&cli, "b", &flags, true);
    assert_eq!(warm["ok"], true, "{warm:#}");
    assert_eq!(warm["native"]["cranelift_cache_hit"], true, "{warm:#}");
    assert_eq!(warm["native"]["machine_codegen_ms"], 0.0);
    assert_eq!(run("b"), Some(0));
    let mut clean = flags.to_vec();
    clean.push("--clean");
    assert_eq!(
        f.run(&cli, "b", &clean, true)["native"]["cranelift_cache_hit"],
        false
    );
    assert_eq!(run("b"), Some(0));
    f.write("b", "main.hue", &src.replace("0", "7"));
    assert_eq!(
        f.run(&cli, "b", &flags, true)["native"]["cranelift_cache_hit"],
        false
    );
    assert_eq!(run("b"), Some(7));
    assert_eq!(
        f.run(&cli, "a", &flags, true)["native"]["cranelift_cache_hit"],
        true
    );
    let mut release = flags.to_vec();
    release.push("--release");
    assert_eq!(
        f.run(&cli, "a", &release, true)["native"]["cranelift_cache_hit"],
        false
    );
    let mut instrument = flags.to_vec();
    instrument.push("--instrument-trust");
    assert_eq!(
        f.run(&cli, "a", &instrument, true)["native"]["cranelift_cache_hit"],
        false
    );
    for entry in fs::read_dir(f.0.join("cache/cranelift-objects-v1")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "obj") {
            fs::write(path, vec![0; 42]).unwrap();
        }
    }
    assert_eq!(
        f.run(&cli, "a", &flags, true)["native"]["cranelift_cache_hit"],
        false
    );
    assert_eq!(run("a"), Some(0));
    f.write("b", "main.hue", "fn main() -> i32 { #[assert(false)]; 0 }");
    let invalid = f.run(&cli, "b", &flags, true);
    assert_eq!(invalid["ok"], false, "{invalid:#}");
    assert_eq!(run("b"), Some(7)); // failed build leaves the prior executable intact
}

#[test]
#[ignore = "requires a packaged Windows x64 compiler with std and both backends"]
fn installed_builds_reuse_native_objects_without_configuration() {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        return;
    }
    let cli = PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    for backend in ["cranelift", "c"] {
        let f = Fixture::new();
        let source = "use std::collections::sparse::Key; fn main() -> i32 { let k = Key { slot: 3, generation: 7 }; i32(k.generation) }";
        for p in ["a", "b"] {
            f.write(p, "main.hue", source);
        }
        let build = |p: &str, clean: bool, hit: bool, expected: i32| {
            let mut args = vec![
                "build",
                "main.hue",
                "--backend",
                backend,
                "--out",
                "app.exe",
            ];
            if clean {
                args.push("--clean");
            }
            let report = f.run(&cli, p, &args, false);
            assert_eq!(report["ok"], true, "{report:#}");
            let actual = if backend == "c" {
                report["native"]["c_cache_hits"].as_u64().unwrap() > 0
            } else {
                report["native"]["cranelift_cache_hit"].as_bool().unwrap()
            };
            assert_eq!(actual, hit, "{report:#}");
            assert_eq!(
                Command::new(f.0.join(p).join("app.exe"))
                    .status()
                    .unwrap()
                    .code(),
                Some(expected)
            );
        };
        build("a", false, false, 7);
        build("b", false, true, 7);
        build("b", true, false, 7);
        f.write(
            "b",
            "main.hue",
            &source.replace("generation: 7", "generation: 8"),
        );
        build("b", false, false, 8);
    }
}

#[test]
fn shared_cache_environment_respects_clean_and_explicit_local_cache() {
    let f = Fixture::new();
    f.write("a", "main.hue", "fn main() -> i32 { 0 }");
    let do_verify = |flags: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(f.0.join("a"))
            .env("HUE_CACHE_DIR", f.0.join("cache"))
            .args(["verify", "main.hue", "--json", "--cache-explain"])
            .args(flags)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    do_verify(&["--clean"]);
    assert!(!f.0.join("cache").exists());
    do_verify(&[]);
    assert_eq!(
        decision(&do_verify(&[]), "pkg::main::main"),
        "persistent_hit"
    );
    let local = do_verify(&["--proof-cache", "local.proof"]);
    assert_ne!(decision(&local, "pkg::main::main"), "persistent_hit");
    assert!(f.0.join("a/local.proof").is_file());
}

fn relative_leaf_fixture(source:&str)->String{
    let mut src=source.to_owned();
    for i in 0..128{
        src.push_str(&format!("fn padding_{i}()->i32 {{ 0 }}\n"));
    }
    src
}

#[test]
fn shared_leaf_proof_rebases_byte_coordinates_after_unrelated_edits() {
    let f=Fixture::new();
    let src=relative_leaf_fixture("fn first()->i32 { 7 }\nfn get(a:&[i32], i:usize)->i32 req:[i<a.len()] { a[i] }\nfn main()->i32 { let a=[8]; if first()!=7 {return 1;} get(&a,0) }\n");
    f.write("a","main.hue",&src);
    let cold=f.verify("a",&["--deny-trust","--deny-unchecked"],true);
    assert_eq!(cold["ok"],true,"{cold:#}");
    let shifted=src.replace("7 }","7 + 0 } // shifted by \u{1f642}");
    f.write("a","main.hue",&shifted);
    let cached=f.verify("a",&["--deny-trust","--deny-unchecked"],true);
    assert_eq!(cached["ok"],true,"{cached:#}");
    assert_eq!(decision(&cached,"pkg::main::get"),"persistent_hit","{cached:#}");
    equivalent(&cached,&f.verify("a",&["--clean","--deny-trust","--deny-unchecked"],false));
    let bad=shifted.replace("i<a.len()","i<=a.len()");
    f.write("a","main.hue",&bad);
    let invalid=f.verify("a",&["--deny-trust","--deny-unchecked"],true);
    assert_eq!(invalid["ok"],false,"{invalid:#}");
    assert_ne!(decision(&invalid,"pkg::main::get"),"persistent_hit");
    equivalent(&invalid,&f.verify("a",&["--clean","--deny-trust","--deny-unchecked"],false));
    f.write("a","main.hue",&src);
    let undo=f.verify("a",&["--deny-trust","--deny-unchecked"],true);
    assert_eq!(decision(&undo,"pkg::main::get"),"persistent_hit");
    equivalent(&undo,&f.verify("a",&["--clean","--deny-trust","--deny-unchecked"],false));
}

#[test]
fn shared_relative_projection_distinguishes_literal_operands_cfg_and_type_contracts() {
    let f=Fixture::new();
    let src=relative_leaf_fixture("fn read(a:&[i32], i:usize)->i32 req:[i<a.len()] { a[i] }\nfn main()->i32 { let a=[8]; read(&a,0) }\n");
    f.write("a","main.hue",&src);
    let cold=f.verify("a",&["--deny-trust","--deny-unchecked"],true);
    assert_eq!(cold["ok"],true,"{cold:#}");
    for replacement in [
        src.replace("a[i] }","if i==0 {return 17;} a[i] }"),
        src.replace("a[i] }","if i==0 {return 18;} a[i] }"),
        src.replace("a[i] }","a[i] + 0 }"),
        src.replace("a[i] }","a[i] - 0 }"),
        src.replace("i<a.len()","i==0 && i<a.len()"),
    ] {
        f.write("a","main.hue",&replacement);
        let cached=f.verify("a",&["--deny-trust","--deny-unchecked"],true);
        assert_eq!(cached["ok"],true,"{cached:#}");
        assert_ne!(decision(&cached,"pkg::main::read"),"persistent_hit","{cached:#}");
        equivalent(&cached,&f.verify("a",&["--clean","--deny-trust","--deny-unchecked"],false));
    }
}

#[test]
fn small_shared_modules_keep_exact_coordinate_keys() {
    let f=Fixture::new();
    let src="fn first()->i32 { 7 }\nfn get(a:&[i32], i:usize)->i32 req:[i<a.len()] { a[i] }\nfn main()->i32 { let a=[8]; if first()!=7 {return 1;} get(&a,0) }\n";
    f.write("a","main.hue",src);
    let cold=f.verify("a",&["--deny-trust","--deny-unchecked"],true);
    assert_eq!(cold["ok"],true,"{cold:#}");
    f.write("a","main.hue",&src.replace("7 }","7 + 0 }"));
    let shifted=f.verify("a",&["--deny-trust","--deny-unchecked"],true);
    assert_eq!(shifted["ok"],true,"{shifted:#}");
    assert_ne!(decision(&shifted,"pkg::main::get"),"persistent_hit");
    equivalent(&shifted,&f.verify("a",&["--clean","--deny-trust","--deny-unchecked"],false));
}

#[test]
fn parallel_fingerprints_preserve_shared_keys_rebasing_and_dependencies() {
    let f = Fixture::new();
    let mut src = String::from("fn first()->i32 { 7 }\nfn read(a:&[i32], i:usize)->i32 req:[i<a.len()] { a[i] }\n");
    // Two wide dependency layers: eligible source-relative leaves and
    // absolute keys incorporating completed callee signatures.
    for i in 0..320 {
        src.push_str(&format!("fn leaf_{i}(n:i32)->i32 req:[n>=0,n<=100] {{ n+{i} }}\n"));
        src.push_str(&format!("fn caller_{i}(n:i32)->i32 req:[n>=0,n<=100] {{ leaf_{i}(n) }}\n"));
    }
    src.push_str("fn main()->i32 { let a=[8]; if first()!=7 {return 1;} read(&a,0) }\n");
    f.write("a", "main.hue", &src);
    f.write("b", "main.hue", &src);
    let check = |project: &str, jobs: usize, clean: bool| {
        let mut session = hue::Session::one_shot();
        session.set_verification_jobs(jobs);
        session.explain_cache(true);
        if !clean {
            session.set_shared_proof_cache_path(f.0.join("proofs.json"));
        }
        session.check(&f.0.join(project), hue::Settings::default())
    };
    let same = |a: &hue::Check, b: &hue::Check| {
        assert_eq!(a.functions,b.functions);
        assert_eq!(a.summaries,b.summaries);
        assert_eq!(a.diagnostics,b.diagnostics);
        assert_eq!(a.inferred_contracts,b.inferred_contracts);
        assert_eq!(a.inferred_requirements,b.inferred_requirements);
        // All report fields, including sites, effects and rebased coordinates.
        assert_eq!(format!("{:?}",a.reports),format!("{:?}",b.reports));
    };
    let cached = |r: &hue::Check, name: &str| {
        let id = r.functions.iter().position(|f|f.signature.name==name).unwrap();
        r.cache_decisions[id] == "persistent_hit"
    };
    let cold = check("a", 1, false);
    assert!(cold.diagnostics.is_empty(), "{:#?}", cold.diagnostics);
    let warm = check("b", 8, false);
    same(&warm, &cold);
    assert_eq!(warm.persistent_cache.unwrap().misses, 0);
    assert_eq!(cold.persistent_cache.unwrap().fingerprint_workers, 1);
    assert_eq!(
        warm.persistent_cache.unwrap().fingerprint_workers > 1,
        std::thread::available_parallelism().map_or(1, usize::from) > 1
    );
    assert!(cached(&warm, "leaf_319"));
    assert!(cached(&warm, "caller_319"));

    let shifted = src.replace("7 }", "7 + 0 } // shifted by \\u{1f642}");
    f.write("b", "main.hue", &shifted);
    let relocated = check("b", 8, false);
    assert!(relocated.diagnostics.is_empty(), "{:#?}", relocated.diagnostics);
    assert!(cached(&relocated, "read"));
    assert!(cached(&relocated, "leaf_319"));
    same(&relocated, &check("b", 1, true));

    // Proof of read is invalid after the precondition is weakened.
    let bad = shifted.replace("i<a.len()", "i<=a.len()");
    f.write("b", "main.hue", &bad);
    let rejected = check("b", 8, false);
    assert!(!rejected.diagnostics.is_empty());
    assert!(!cached(&rejected, "read"));
    same(&rejected, &check("b", 1, true));
    f.write("b", "main.hue", &src);
    let undo = check("b", 1, false);
    assert_eq!(undo.persistent_cache.unwrap().misses, 0);
    same(&undo, &cold);

    // Project-local caches always use absolute paths and coordinates.
    let local = |jobs| {
        let mut session = hue::Session::one_shot();
        session.set_verification_jobs(jobs);
        session.set_proof_cache_path(f.0.join("local.proofs"));
        session.explain_cache(true);
        session.check(&f.0.join("a"), hue::Settings::default())
    };
    let local_parallel = local(8);
    assert!(local_parallel.diagnostics.is_empty());
    let local_serial = local(1);
    assert_eq!(local_serial.persistent_cache.unwrap().misses, 0);
    assert!(cached(&local_serial, "leaf_319"));
    assert!(cached(&local_serial, "caller_319"));
    same(&local_serial, &local_parallel);
}

#[test]
fn persistent_structural_field_queries_recheck_accessibility_and_existence(){
    let f=Fixture::new();
    let mut source=String::from("use model::Item; fn main(){#[assert(has_field::<Item>(shown))]; #[assert(!has_field::<Item>(hidden))];}\n");
    call_heavy_module(&mut source);
    let initial="pub struct Item{pub shown:i32,hidden:i32}";
    for project in ["a","b"]{f.write(project,"main.hue",&source);f.write(project,"model.hue",initial);}
    let check=|project,ok|{let report=f.verify(project,&["--timings","--deny-trust","--deny-unchecked"],true);let clean=f.verify(project,&["--clean","--timings","--deny-trust","--deny-unchecked"],true);equivalent(&report,&clean);assert_eq!(report["ok"],ok,"{}",report["diagnostics"]);report};
    check("a",true);let hit=check("b",true);assert!(hit["timings"][0]["persistent_type_hits"].as_u64().unwrap()>100);
    for altered in ["pub struct Item{pub shown:i32,pub hidden:i32}","pub struct Item{pub other:i32,hidden:i32}"] {f.write("b","model.hue",altered);let changed=check("b",false);assert!(changed["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-M009"));}
    f.write("b","model.hue",initial);check("b",true);
}

#[test]
fn persistent_exact_type_queries_track_second_type_dependencies(){
    let f=Fixture::new();let mut source=String::from("use model::Expected; struct Item{value:i32} fn main(){#[assert(same_type::<i32,Expected>())]; #[assert(field_is::<Item,Expected>(value))];}\n");call_heavy_module(&mut source);
    for project in ["a","b"] {f.write(project,"main.hue",&source);f.write(project,"model.hue","pub type Expected=i32;");}
    let check=|project,ok|{let report=f.verify(project,&["--timings","--deny-trust","--deny-unchecked"],true);let clean=f.verify(project,&["--clean","--timings","--deny-trust","--deny-unchecked"],true);equivalent(&report,&clean);assert_eq!(report["ok"],ok,"{}",report["diagnostics"]);report};
    check("a",true);let hit=check("b",true);assert!(hit["timings"][0]["persistent_type_hits"].as_u64().unwrap()>100);
    f.write("b","model.hue","pub type Expected=u32;");let changed=check("b",false);assert!(changed["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-M009"));
    f.write("b","model.hue","pub type Expected=i32;");check("b",true);
}

#[test]
fn persistent_shape_queries_track_array_and_lane_type_dependencies(){
    let f=Fixture::new();
    let mut source=String::from("use model::{Shape,Lane}; use std::simd::Simd; fn main(){#[assert(array_len::<Shape>()==3)]; #[assert(array_element_is::<Shape,Lane>())]; #[assert(simd_lane_is::<Simd<Lane;4>,i32>())];}\n");
    call_heavy_module(&mut source);
    for project in ["a","b"]{f.write(project,"main.hue",&source);f.write(project,"model.hue","pub type Shape=[i32;3]; pub type Lane=i32;");}
    let check=|project,ok|{let report=f.verify(project,&["--timings","--deny-trust","--deny-unchecked"],true);let clean=f.verify(project,&["--clean","--timings","--deny-trust","--deny-unchecked"],true);equivalent(&report,&clean);assert_eq!(report["ok"],ok,"{}",report["diagnostics"]);report};
    check("a",true);let hit=check("b",true);assert!(hit["timings"][0]["persistent_type_hits"].as_u64().unwrap()>100);
    for changed in ["pub type Shape=[i32;4]; pub type Lane=i32;","pub type Shape=[i32;3]; pub type Lane=u32;"]{
        f.write("b","model.hue",changed);let report=check("b",false);assert!(report["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-M009"));
    }
}

#[test]
fn persistent_trait_queries_revalidate_positive_and_negative_lookup(){
    let f=Fixture::new();
    let mut source=String::from("use model::{Marker,Payload}; fn main(){#[assert(implements::<Payload>(Marker<i32>))];#[assert(!implements::<Payload>(Marker<bool>))];}\n");
    call_heavy_module(&mut source);
    let initial="pub trait Marker<T>{} pub struct Payload{pub value:i32} impl Marker<i32> for Payload {}";
    for project in ["a","b"]{f.write(project,"main.hue",&source);f.write(project,"model.hue",initial);}
    let check=|project,ok|{let report=f.verify(project,&["--timings","--deny-trust","--deny-unchecked"],true);let clean=f.verify(project,&["--clean","--timings","--deny-trust","--deny-unchecked"],true);equivalent(&report,&clean);assert_eq!(report["ok"],ok,"{}",report["diagnostics"]);report};
    check("a",true);let hit=check("b",true);assert!(hit["timings"][0]["persistent_type_hits"].as_u64().unwrap()>100);
    for changed in [initial.replace("impl Marker<i32> for Payload {}",""),format!("{initial} impl Marker<bool> for Payload {{}}")]{
        f.write("b","model.hue",&changed);let result=check("b",false);assert!(result["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-M009"));
    }
}
