//! Run with a real three-platform fixture tree from the hue-lib-fixtures developer tool.
//! HUE_COSMOCC selects the pinned SDK. Tests never install tools or download code.
use std::{
    env, fs,
    path::PathBuf,
    process::{Command, Output, Stdio},
    time::UNIX_EPOCH,
};

struct Fixture(PathBuf);

impl Fixture {
    fn new(kind: &str, filter: &str, symbol: &str) -> Self {
        let root = PathBuf::from(env::var_os("HUE_HUELIB_FIXTURES").expect("HUE_HUELIB_FIXTURES"));
        let stamp = UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = env::temp_dir().join(format!("hue-ape-package-{}-{stamp}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let project = Self(dir);
        let header = root.join("score.h");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_hue"));
        cmd.current_dir(&root)
            .args(["lib", "pack", "score", "--kind", kind, "--header"])
            .arg(header);
        if kind == "dynamic" {
            cmd.args([
                "--windows",
                "windows/dynamic/score.dll",
                "--linux",
                "linux/dynamic/libscore.so",
                "--macos",
                "macos/dynamic/libscore.dylib",
                "--import-lib",
                "windows/dynamic/score.lib",
            ]);
        } else {
            cmd.args([
                "--windows",
                "windows/static/score.lib",
                "--linux",
                "linux/static/libscore.a",
                "--macos",
                "macos/static/libscore.a",
            ]);
        }
        let built = cmd
            .arg("--out")
            .arg(project.0.join("score.huelib"))
            .output()
            .unwrap();
        assert!(built.status.success(), "{built:?}");
        let manifest = include_str!("../examples/ape_huelib/hue.toml.in").replace(
            " \"score.huelib\" }",
            &format!(" \"score.huelib\"{filter} }}"),
        );
        fs::write(project.0.join("hue.toml"), manifest).unwrap();
        fs::write(
            project.0.join("main.hue"),
            include_str!("../examples/ape_huelib/main.hue"),
        )
        .unwrap();
        let bridge = include_str!("../examples/ape_huelib/bridge.c").replace(
            "library.handle, \"score\"",
            &format!("library.handle, \"{symbol}\""),
        );
        fs::write(project.0.join("bridge.c"), bridge).unwrap();
        fs::create_dir(project.0.join("ship")).unwrap();
        project
    }

    fn bundle(&self) -> Output {
        Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&self.0)
            .args([
                "bundle",
                "--clean",
                "--release",
                "--out",
                "ship/app.com",
                "--json",
            ])
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn run(&self) -> Output {
        let dir = self.0.join("run");
        fs::create_dir(&dir).unwrap();
        fs::copy(self.0.join("ship/app.com"), dir.join("app.com")).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        #[cfg(windows)]
        let mut cmd = Command::new(dir.join("app.com"));
        #[cfg(not(windows))]
        let mut cmd = {
            let mut cmd = Command::new("/bin/bash");
            cmd.arg("./app.com");
            cmd
        };
        let result = cmd.current_dir(&dir).env("TMPDIR", &dir).output().unwrap();
        assert!(
            fs::read_dir(&dir).unwrap().all(|e| !e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("hue-"))
        );
        result
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "requires HUE_HUELIB_FIXTURES and HUE_COSMOCC"]
fn dynamic_bundle_contains_only_the_selected_hosts_and_runs_alone() {
    let p = Fixture::new("dynamic", "", "score");
    let out = p.bundle();
    assert!(out.status.success(), "{out:?}");
    let package = hue::huelib::Package::read(&p.0.join("score.huelib")).unwrap();
    let bytes = fs::read(p.0.join("ship/app.com")).unwrap();
    for (payload, expected) in [
        (&package.windows, true),
        (&package.linux, true),
        (&package.macos, false),
    ] {
        assert_eq!(
            bytes.windows(payload.len()).any(|window| window == payload),
            expected
        );
    }
    // Verify the loader source and embedded slices are cleaned between builds.
    let rebuilt = p.bundle();
    assert!(rebuilt.status.success(), "{rebuilt:?}");
    fs::remove_file(p.0.join("score.huelib")).unwrap();
    let ran = p.run();
    assert!(ran.status.success(), "{ran:?}");
}

#[test]
#[ignore = "requires HUE_HUELIB_FIXTURES and HUE_COSMOCC"]
fn dynamic_bundle_skips_filtered_slice_and_rejects_missing_symbols() {
    let selector = if cfg!(windows) { "windows" } else { "linux" };
    let p = Fixture::new("dynamic", &format!(", target = [\"{selector}\"]"), "absent");
    let out = p.bundle();
    assert!(out.status.success(), "{out:?}");
    let package = hue::huelib::Package::read(&p.0.join("score.huelib")).unwrap();
    let bytes = fs::read(p.0.join("ship/app.com")).unwrap();
    assert_eq!(
        bytes
            .windows(package.windows.len())
            .any(|w| w == package.windows),
        cfg!(windows)
    );
    assert_eq!(
        bytes
            .windows(package.linux.len())
            .any(|w| w == package.linux),
        !cfg!(windows)
    );
    let ran = p.run();
    assert!(!ran.status.success(), "{ran:?}");
    assert!(
        String::from_utf8_lossy(&ran.stderr).contains("absent"),
        "{ran:?}"
    );
}

#[test]
#[ignore = "requires HUE_HUELIB_FIXTURES"]
fn static_host_archives_are_not_cosmopolitan_archives() {
    let p = Fixture::new("static", "", "score");
    let out = p.bundle();
    assert!(!out.status.success(), "{out:?}");
    assert!(format!("{out:?}").contains("static .huelib"), "{out:?}");
    assert!(!p.0.join("ship/app.com").exists());
}
