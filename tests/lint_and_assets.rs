use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Project(PathBuf);

impl Project {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("hue-lint-assets-{}-{id}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let project = Self(root);
        project.write("main.hue", source);
        project
    }

    fn write(&self, name: &str, content: &str) {
        fs::write(self.0.join(name), content).unwrap();
    }

    fn run(&self, command: &str, options: &[&str]) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .arg(command)
            .arg(self.0.join("main.hue"))
            .arg("--json")
            .args(options)
            .output()
            .unwrap();
        assert!(
            matches!(output.status.code(), Some(0 | 1)),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stdout)))
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn lint_reuses_checked_implication_and_preserves_a_required_caller_guard() {
    let project = Project::new(
        r#"
contract Positive(n: i32) { n > 0 }
contract ValidCount(n: i32) { n > 0 && n <= 100 }
fn process(n: i32) req: [ValidCount(n), Positive(n)] {}
fn get(a: &[u32], i: usize) -> u32 req: [i < a.len()] {
    if i < a.len() { return a[i]; }
    0
}
fn lookup(a: &[u32], i: usize) -> u32 {
    if i < a.len() { return get(a, i); }
    0
}
fn local() {
    let mut x = 1;
    x = x;
    if false { x = 2; }
}
"#,
    );
    let checked = project.run("lint", &[]);
    assert_eq!(checked["ok"], true, "{checked:#}");
    let warnings = checked["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 4, "{checked:#}");
    assert_eq!(warnings[0]["code"], "HUE-L001");
    assert_eq!(warnings[0]["severity"], "warning");
    assert!(warnings[0]["fix"].is_object());
    assert_eq!(warnings[1]["code"], "HUE-L003");
    assert_eq!(warnings[1]["location"]["line"], 6);
    assert_eq!(warnings[1]["related"][0]["location"]["line"], 5);
    assert_eq!(warnings[2]["code"], "HUE-L004");
    assert_eq!(warnings[3]["code"], "HUE-L002");
    let fixed = project.run("lint", &["--fix"]);
    assert_eq!(fixed["fixed"], 1, "{fixed:#}");
    let source = fs::read_to_string(project.0.join("main.hue")).unwrap();
    assert!(source.contains("req: [ValidCount(n)]"));
    assert!(source.contains("if i < a.len() { return get(a, i); }"));
    assert_eq!(project.run("check", &["--clean"])["ok"], true);
}

#[test]
fn lint_only_removes_a_repeated_assertion_without_an_intervening_change() {
    let project = Project::new(
        r#"
fn main() -> i32 {
    let mut count = 1;
    #assert count > 0;
    #assert count > 0;
    count = 2;
    #assert count > 0;
    count
}
"#,
    );
    let result = project.run("lint", &[]);
    let warnings = result["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{result:#}");
    assert_eq!(warnings[0]["code"], "HUE-L008");
    assert_eq!(warnings[0]["related"][0]["location"]["line"], 4);
    let fixed = project.run("lint", &["--fix"]);
    assert_eq!(fixed["fixed"], 1, "{fixed:#}");
    let source = fs::read_to_string(project.0.join("main.hue")).unwrap();
    assert_eq!(source.matches("#assert count > 0;").count(), 2);
    assert_eq!(project.run("check", &["--clean"])["ok"], true);
}

#[test]
fn asset_edits_are_read_again_and_cannot_reuse_a_stale_success() {
    let project = Project::new(
        r#"
[#asset: { level = "level.txt" }]
fn main() -> i32 {
    let count = #std::syntax::asset_byte(level, 0);
    [#assert: { count >= 49 }]
    [#assert: { #std::syntax::asset_len(level) == 2 }]
    0
}
"#,
    );
    project.write("level.txt", "21");
    let cache_path = project.0.join("proofs.json");
    let with_cache = ["--proof-cache", cache_path.to_str().unwrap()];
    let first = project.run("verify", &with_cache);
    assert_eq!(first["ok"], true, "{first:#}");
    assert_eq!(first["configuration"]["assets"][0]["name"], "level");
    assert_eq!(first["configuration"]["assets"][0]["bytes"], 2);
    assert_eq!(
        first["configuration"]["assets"][0]["sha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    let warm = project.run("verify", &with_cache);
    assert!(warm["verification_cache"]["hits"].as_u64().unwrap() >= 1);

    project.write("level.txt", "29");
    let unobserved = project.run("verify", &with_cache);
    assert_eq!(unobserved["ok"], true);
    assert_ne!(
        unobserved["configuration"]["assets"][0]["sha256"],
        first["configuration"]["assets"][0]["sha256"]
    );
    // Trusted std interfaces are rechecked in both CLI processes. Editing
    // unobserved asset data should add no new verification misses.
    assert_eq!(
        unobserved["verification_cache"]["misses"],
        warm["verification_cache"]["misses"]
    );
    assert_eq!(
        unobserved["verification_cache"]["hits"],
        warm["verification_cache"]["hits"]
    );

    project.write("level.txt", "09");
    let changed = project.run("verify", &with_cache);
    let clean = project.run("verify", &["--clean"]);
    assert_eq!(changed["ok"], false);
    assert_eq!(changed["diagnostics"][0]["code"], "HUE-M009");
    assert_eq!(changed["diagnostics"][0]["status"], "VIOLATION");
    assert_eq!(changed["diagnostics"], clean["diagnostics"]);
    assert_ne!(
        changed["configuration"]["assets"][0]["sha256"],
        first["configuration"]["assets"][0]["sha256"]
    );
}

#[test]
fn assets_reject_out_of_range_reads_and_parent_paths() {
    let project = Project::new(
        r#"
[#asset: { level = "level.txt" }]
fn main() -> i32 { #std::syntax::asset_byte(level, 1) }
"#,
    );
    project.write("level.txt", "2");
    let bounds = project.run("verify", &[]);
    assert_eq!(bounds["diagnostics"][0]["code"], "HUE-X016", "{bounds:#}");
    assert_eq!(bounds["diagnostics"][0]["status"], "VIOLATION");
    assert_eq!(bounds["diagnostics"][0]["required"][0], "index < 1");
    assert!(
        bounds["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("outside")
    );
    project.write(
        "main.hue",
        "[#asset: { level = \"../outside.txt\" }] fn main() {}",
    );
    let path = project.run("verify", &[]);
    assert_eq!(path["diagnostics"][0]["code"], "HUE-X016");
    assert!(
        path["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("parent components")
    );
}
