use serde_json::Value;
use std::{env, fs, path::PathBuf, process::Command, time::UNIX_EPOCH};

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        let stamp = UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = env::temp_dir().join(format!("hue-desktop-{}-{stamp}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("src")).unwrap();
        Self(dir)
    }

    fn build(&self, manifest: &str, extra: &[&str]) -> Value {
        fs::write(
            self.0.join("hue.toml"),
            format!("name = \"desktop\"\n{manifest}"),
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&self.0)
            .args(["build", "--json"])
            .args(extra)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn hosted_default_respects_the_platform_and_both_explicit_overrides() {
    let project = Project::new();
    // A library without native exports needs no host linker or packaged SDK.
    fs::write(
        project.0.join("src/lib.hue"),
        "pub fn answer() -> i32 { 42 }",
    )
    .unwrap();
    let direct = cfg!(all(
        target_arch = "x86_64",
        any(windows, target_os = "linux")
    ));
    let default = if direct { "cranelift" } else { "c" };
    assert_eq!(project.build("", &[])["native"]["backend"], default);
    assert_eq!(
        project.build("", &["--release"])["native"]["backend"],
        default
    );
    assert_eq!(
        project.build("[build]\nprofile = \"release\"\n", &[])["native"]["backend"],
        default
    );
    assert_eq!(
        project.build("", &["--backend", "c"])["native"]["backend"],
        "c"
    );
    let c = "[build]\nbackend = \"c\"\n";
    assert_eq!(project.build(c, &[])["native"]["backend"], "c");
    if direct {
        assert_eq!(
            project.build(c, &["--release", "--backend", "cranelift"])["native"]["backend"],
            "cranelift"
        );
    }
}
