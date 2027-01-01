// Native Darwin ld does not support GNU -Bstatic. A named static request must
// select an exact ar archive in declared order, never a same-name dylib.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::SystemTime,
};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn run(command: &mut Command) -> Output {
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}
fn archive(dir: &Path, value: i32) {
    fs::write(
        dir.join("value.c"),
        format!("int named_probe_value(void) {{ return {value}; }}"),
    )
    .unwrap();
    // Loading the entire archive rather than normal lazy extraction would fail
    // to link because this independent unused member has an unresolved dependency.
    fs::write(dir.join("unused.c"), "extern int never_linked_dependency(void); int unused_archive_member(void){return never_linked_dependency();}").unwrap();
    for name in ["value", "unused"] {
        run(Command::new("xcrun")
            .args(["clang", "-c"])
            .arg(dir.join(format!("{name}.c")))
            .arg("-o")
            .arg(dir.join(format!("{name}.o"))));
    }
    run(Command::new("xcrun")
        .args(["ar", "rcs"])
        .arg(dir.join("libhue_named_probe.a"))
        .arg(dir.join("value.o"))
        .arg(dir.join("unused.o")));
}
fn dylib(dir: &Path) {
    let source = dir.join("dynamic.c");
    let library = dir.join("libhue_named_probe.dylib");
    fs::write(&source, "int named_probe_value(void) { return 99; }").unwrap();
    run(Command::new("xcrun")
        .args(["clang", "-dynamiclib", "-install_name"])
        .arg(&library)
        .arg(&source)
        .arg("-o")
        .arg(&library));
}
fn source(project: &Path, kind: &str, dirs: &[&str]) {
    let mut s = String::new();
    for dir in dirs {
        s.push_str(&format!("#[c_library_path(\"{dir}\")]\n"));
    }
    s.push_str(&format!("#[link({kind}(\"hue_named_probe\"))]\ntrusted ffi fn named_probe_value()->i32 effects:[];\nfn main()->i32 {{ named_probe_value() }}\n"));
    fs::write(project.join("main.hue"), s).unwrap();
}
fn build(cli: &Path, root: &Path, output: &Path, cli_dirs: &[&Path], release: bool) -> Output {
    let mut command = Command::new(cli);
    command
        .arg("build")
        .arg(root.join("main.hue"))
        .args(["--backend", "c", "--out"])
        .arg(output);
    if release {
        command.arg("--release");
    }
    for dir in cli_dirs {
        command.arg("--c-library-path").arg(dir);
    }
    command.output().unwrap()
}
fn check(
    cli: &Path,
    root: &Path,
    output: &Path,
    cli_dirs: &[&Path],
    release: bool,
    code: i32,
    dynamic: bool,
) {
    let out = build(cli, root, output, cli_dirs, release);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(Command::new(output).status().unwrap().code(), Some(code));
    let libraries = run(Command::new("otool").arg("-L").arg(output));
    assert_eq!(
        String::from_utf8_lossy(&libraries.stdout).contains("libhue_named_probe.dylib"),
        dynamic
    );
    if !dynamic {
        let symbols = run(Command::new("nm").arg(output));
        let symbols = String::from_utf8_lossy(&symbols.stdout);
        assert!(
            symbols
                .lines()
                .any(|line| line.contains(" T _named_probe_value")),
            "{symbols}"
        );
        assert!(!symbols.contains("_unused_archive_member"), "{symbols}");
    }
}
#[test]
#[ignore = "requires Apple's installed SDK and native C linker"]
fn named_static_archives_are_exact_lazy_and_ordered() {
    let cli = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_hue").into());
    let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch =
        Scratch(env::temp_dir().join(format!("hue named static {} {nonce}", std::process::id())));
    let root = &scratch.0;
    let first = root.join("first library");
    let second = root.join("second library");
    let only_dynamic = root.join("dylib only");
    let invalid = root.join("invalid archive");
    for dir in [&first, &second, &only_dynamic, &invalid] {
        fs::create_dir_all(dir).unwrap();
    }
    archive(&first, 42);
    archive(&second, 43);
    dylib(&first);
    dylib(&only_dynamic);
    fs::write(invalid.join("libhue_named_probe.a"), b"not ar!!").unwrap();
    let output = root.join("app");
    for release in [false, true] {
        source(root, "static", &["first library", "second library"]);
        check(&cli, root, &output, &[], release, 42, false);
        source(root, "static", &["second library", "first library"]);
        check(&cli, root, &output, &[], release, 43, false);
        source(root, "static", &["first library"]);
        check(&cli, root, &output, &[&second], release, 42, false);
        source(root, "static", &[]);
        check(
            &cli,
            root,
            &output,
            &[&only_dynamic, &second, &first],
            release,
            43,
            false,
        );
        check(&cli, root, &output, &[&first, &second], release, 42, false);
        // Existing dynamic declaration still uses native dylib lookup.
        source(root, "dynamic", &["dylib only"]);
        check(&cli, root, &output, &[], release, 99, true);
    }
    source(root, "static", &[]);
    for dirs in [vec![], vec![only_dynamic.as_path()]] {
        let out = build(&cli, root, &output, &dirs, false);
        assert!(!out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("Static archive libhue_named_probe.a not found"),
            "{err}"
        );
    }
    let out = build(&cli, root, &output, &[&invalid, &second], false);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("not a regular ar archive") && err.contains("invalid archive"),
        "{err}"
    );
    // Rebuilding the same selected archive must not reuse an older linked value.
    archive(&first, 44);
    source(root, "static", &["first library"]);
    check(&cli, root, &output, &[], false, 44, false);
    check(&cli, root, &output, &[], true, 44, false);
    // Explicit archive path still follows the existing exact-path contract.
    fs::write(root.join("main.hue"), format!("#[link(static(\"{}\"))]\ntrusted ffi fn named_probe_value()->i32 effects:[];\nfn main()->i32{{named_probe_value()}}", first.join("libhue_named_probe.a").display())).unwrap();
    check(&cli, root, &output, &[], false, 44, false);
}

#[test]
fn target_scoped_native_archive_does_not_link_inactive_os_inputs() {
    let dir=env::temp_dir().join(format!("hue-darwin-target-links-{}-{}",std::process::id(),SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    fs::create_dir(&dir).unwrap();
    let scratch=Scratch(dir);
    let root=&scratch.0;
    let lib=root.join("library with spaces");
    fs::create_dir(&lib).unwrap();
    archive(&lib,37);
    let cli=PathBuf::from(env!("CARGO_BIN_EXE_hue"));
    let output=root.join("app");
    fs::write(root.join("main.hue"),r#"
#[target(MacOS)] {
    #[link(static("hue_named_probe"))]
    trusted ffi fn named_probe_value()->i32 effects:[];
    fn main()->i32 { named_probe_value() }
}
#[target(Windows)] {
    #[link(static("missing_windows_archive"))]
    trusted ffi fn missing_windows_symbol()->i32 effects:[];
    fn main()->i32 { missing_windows_symbol() }
}
#[target(Linux)] {
    #[link(dynamic("missing_linux_library"))]
    trusted ffi fn missing_linux_symbol()->i32 effects:[];
    fn main()->i32 { missing_linux_symbol() }
}
"#).unwrap();
    for release in [false,true] {
        check(&cli,root,&output,&[lib.as_path()],release,37,false);
    }
    // An active link cannot silently fall back to the inactive valid one.
    fs::write(root.join("main.hue"),r#"
#[target(Windows)] #[link(static("hue_named_probe"))]
#[target(MacOS)] #[link(static("missing_active_archive"))]
fn main()->i32{0}
"#).unwrap();
    let result=build(&cli,root,&output,&[lib.as_path()],false);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("missing_active_archive"),"{result:?}");
}
