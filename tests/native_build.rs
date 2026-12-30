use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = env::temp_dir().join(format!("hue-build-{}-{nonce}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("main.hue"), source).unwrap();
        Self(dir)
    }

    fn command(&self) -> Command {
        self.command_at(Path::new(env!("CARGO_BIN_EXE_hue")))
    }

    fn command_at(&self, executable: &Path) -> Command {
        let mut cli = Command::new(executable);
        cli.current_dir(&self.0);
        cli
    }

    fn build(&self, options: &[&str]) -> (Output, Value) {
        Self::build_with(self.command(), options)
    }

    fn build_with(mut command: Command, options: &[&str]) -> (Output, Value) {
        let result = command
            .args([
                "build",
                "main.hue",
                "--out",
                "app.exe",
                "--json",
                "--timings",
            ])
            .args(options)
            .output()
            .unwrap();
        let json = serde_json::from_slice(&result.stdout).unwrap_or_else(|_| {
            panic!("expected JSON: {}", String::from_utf8_lossy(&result.stderr))
        });
        (result, json)
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn isolated_cli(&self) -> PathBuf {
        let install = self.0.join("isolated compiler");
        fs::create_dir(&install).unwrap();
        let executable = install.join("hue.exe");
        fs::copy(env!("CARGO_BIN_EXE_hue"), &executable).unwrap();
        executable
    }

    #[cfg(any(not(windows), target_arch = "x86_64"))]
    fn broken_toolchain(&self) -> (PathBuf, &'static [&'static str]) {
        #[cfg(windows)]
        {
            let executable = self.isolated_cli();
            let tools = executable.parent().unwrap().join("libexec/llvm-mingw/bin");
            fs::create_dir_all(&tools).unwrap();
            for name in ["clang.exe", "ld.lld.exe"] {
                fs::write(tools.join(name), b"broken bundled executable").unwrap();
            }
            // Exercise failure to launch the C compiler, not Cranelift's direct linker.
            (executable, &["--backend", "c"])
        }
        #[cfg(not(windows))]
        {
            (
                PathBuf::from(env!("CARGO_BIN_EXE_hue")),
                &["--backend", "c", "--cc", "not-a-real-hue-compiler"],
            )
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn linker_option_requires_a_build() {
    let project = Fixture::new("fn main() -> i32 { 0 }");
    let result = project
        .command()
        .args(["check", "main.hue", "--linker", "some-linker"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    let diagnostic = String::from_utf8_lossy(&result.stderr);
    assert!(diagnostic.contains("--linker") && diagnostic.contains("require build"));
}

#[test]
fn artifact_paths_cannot_overwrite_sources_outputs_or_caches() {
    let project = Fixture::new("fn main() -> i32 { 0 }");
    let original = fs::read(project.0.join("main.hue")).unwrap();
    for arguments in [
        &["--link-map", "main.hue"][..],
        &["--release", "--debug-artifact", "app.exe"][..],
        &[
            "--release",
            "--debug-artifact",
            "shared",
            "--link-map",
            "shared",
        ][..],
        &["--link-map", "shared", "--proof-cache", "shared"][..],
    ] {
        let result = project
            .command()
            .args(["build", "main.hue", "--out", "app.exe", "--json"])
            .args(arguments)
            .output()
            .unwrap();
        assert!(!result.status.success(), "{arguments:?}");
        assert_eq!(fs::read(project.0.join("main.hue")).unwrap(), original);
        assert!(!project.0.join("app.exe").exists());
        assert!(!project.0.join("shared").exists());
    }
}

#[test]
#[cfg(any(
    all(windows, target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
#[ignore = "requires HUE_TEST_PORTABLE_CLI on Windows or the host C toolchain on Linux"]
fn release_strips_symbols_and_collects_foreign_sections_with_a_matching_debug_image() {
    use object::{Object, ObjectSection, ObjectSymbol};

    let compiler = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")), PathBuf::from);
    let project = Fixture::new(include_str!("../examples/ffi_round_trip/main.hue"));
    fs::write(
        project.0.join("bridge.h"),
        include_str!("../examples/ffi_round_trip/bridge.h"),
    )
    .unwrap();
    let bridge = include_str!("../examples/ffi_round_trip/bridge.c")
        .replace("int32_t hue_on_ready(int32_t value);", r#"
            int32_t hue_on_ready(int32_t value);
            const unsigned char c_dead_data[8192] = "Hue links do not need this distinct unused marker!";
            int c_dead_function(void) { return c_dead_data[4000]; }
            static int32_t first(int32_t value) { return value; }
            static int32_t second(int32_t value) { return value; }
            static ReadyCallback volatile identity[] = { first, second };
        "#)
        .replace("return callback(value);", "return identity[0] != identity[1] ? callback(value) : -1;");
    fs::write(project.0.join("bridge.c"), bridge).unwrap();

    for backend in ["c", "cranelift"] {
        let (cli, report) = Fixture::build_with(
            project.command_at(&compiler),
            &[
                "--backend",
                backend,
                "--release",
                "--debug-artifact",
                "app.debug",
                "--link-map",
                "app.map",
            ],
        );
        assert!(cli.status.success(), "{report}");
        assert!(
            Command::new(project.0.join("app.exe"))
                .status()
                .unwrap()
                .success()
        );
        let executable = fs::read(project.0.join("app.exe")).unwrap();
        let debug_artifact = fs::read(project.0.join("app.debug")).unwrap();
        let map = fs::read_to_string(project.0.join("app.map")).unwrap();
        assert!(executable.len() < debug_artifact.len());
        let marker = b"Hue links do not need this distinct unused marker!";
        assert!(
            !executable
                .windows(marker.len())
                .any(|bytes| bytes == marker)
        );
        assert!(map.contains("hue_on_ready"));

        let stripped = object::File::parse(&*executable).unwrap();
        let debug = object::File::parse(&*debug_artifact).unwrap();
        assert_eq!(stripped.symbols().count(), 0);
        assert!(debug.symbols().any(|s| s.name() == Ok("hue_on_ready")));
        assert!(!debug.symbols().any(|s| s.name() == Ok("c_dead_function")));
        if cfg!(windows) {
            let stripped_id = stripped.pdb_info().unwrap().unwrap();
            let debug_id = debug.pdb_info().unwrap().unwrap();
            assert_eq!(stripped_id.guid(), debug_id.guid());
            assert_eq!(stripped_id.age(), debug_id.age());
        } else {
            let stripped_id = stripped.build_id().unwrap().unwrap();
            assert_eq!(stripped_id, debug.build_id().unwrap().unwrap());
        }
        for name in [
            ".text",
            ".rdata",
            ".rodata",
            ".data",
            ".pdata",
            ".reloc",
            ".eh_frame",
        ] {
            if let Some(section) = stripped.section_by_name(name) {
                let debug_section = debug.section_by_name(name).unwrap();
                assert_eq!(
                    section.address(),
                    debug_section.address(),
                    "{name} on {backend}"
                );
                assert_eq!(
                    section.data().unwrap(),
                    debug_section.data().unwrap(),
                    "{name} on {backend}"
                );
            }
        }
        assert_eq!(
            fs::read_dir(project.0.join(".hue-native")).unwrap().count(),
            1
        );
    }
}

#[test]
fn proof_failure_preserves_previous_output_in_every_profile() {
    let project = Fixture::new("fn main() -> i32 { let a = [7]; a[3] }");
    let output = project.0.join("app.exe");
    fs::write(&output, "last valid output").unwrap();
    for arguments in [&[][..], &["--release", "--proof-cache", "proof.json"][..]] {
        let (cli, json) = project.build(arguments);
        assert!(!cli.status.success());
        assert!(
            json["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "HUE-M001")
        );
        assert_eq!(fs::read_to_string(&output).unwrap(), "last valid output");
        assert!(!project.0.join(".hue-native").exists());
    }
}

#[test]
#[cfg(any(not(windows), target_arch = "x86_64"))]
fn failed_tool_does_not_leave_intermediate_files_or_overwrite_output() {
    let project = Fixture::new("fn main() -> i32 { 17 }");
    let output = project.0.join("app.exe");
    fs::write(&output, "last valid output").unwrap();
    let (executable, flags) = project.broken_toolchain();
    let (cli, json) = Fixture::build_with(project.command_at(&executable), flags);
    assert!(!cli.status.success());
    assert_eq!(json["diagnostics"][0]["code"], "HUE-B006");
    assert_eq!(fs::read_to_string(&output).unwrap(), "last valid output");
    let work = project.0.join(".hue-native");
    assert_eq!(fs::read_dir(work).unwrap().count(), 1);
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn windows_build_requires_the_bundled_tools() {
    let project = Fixture::new("fn main() -> i32 { 17 }");
    let executable = project.isolated_cli();
    let mut command = project.command_at(&executable);
    command.env("HUE_CC", "not-a-real-hue-compiler");
    let (cli, json) = Fixture::build_with(command, &[]);
    assert!(!cli.status.success());
    assert_eq!(json["diagnostics"][0]["code"], "HUE-B006");
    let message = json["diagnostics"][0]["message"].as_str().unwrap();
    assert!(message.contains("bundled"), "{message}");
    assert!(!message.contains("not-a-real-hue-compiler"), "{message}");
    assert!(!project.0.join("app.exe").exists());
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn incomplete_portable_install_does_not_borrow_a_standard_library() {
    let project =
        Fixture::new("use std::array::len_i32; fn main() { let values = [1]; len_i32(&values); }");
    let executable = project.isolated_cli();
    let install = executable.parent().unwrap();
    fs::write(install.join("hue-portable.json"), "{}").unwrap();
    let external_std = Path::new(env!("CARGO_MANIFEST_DIR")).join("std/src/lib.hue");
    let result = project
        .command_at(&executable)
        .env("HUE_STD_PATH", external_std)
        .args(["check", "main.hue", "--json"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    let json: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        json["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                diagnostic["code"] == "HUE-R011"
                    && diagnostic["message"]
                        .as_str()
                        .unwrap()
                        .contains("bundled standard library is missing")
            }),
        "{json}"
    );
}

#[test]
#[cfg(any(not(windows), target_arch = "x86_64"))]
fn workspace_lock_protects_active_and_recovers_interrupted_outputs() {
    let project = Fixture::new("fn main() -> i32 { 17 }");
    let (executable, flags) = project.broken_toolchain();
    let build = || Fixture::build_with(project.command_at(&executable), flags);
    let (failed, json) = build();
    assert!(!failed.status.success());
    assert_eq!(json["diagnostics"][0]["code"], "HUE-B006");
    let work = project.0.join(".hue-native");
    let previous_run = work.join("run-123-456");
    fs::create_dir(&previous_run).unwrap();
    let old_source = previous_run.join("unit0.c");
    fs::write(&old_source, "interrupted generation").unwrap();

    let owner = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(work.join("owner"))
        .unwrap();
    owner.try_lock().unwrap();
    let (blocked, json) = build();
    assert!(!blocked.status.success());
    assert!(
        json["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("lock")
    );
    assert!(old_source.exists());
    drop(owner);

    let (failure, json) = build();
    assert!(!failure.status.success());
    assert!(
        json["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("could not start")
    );
    assert!(!previous_run.exists());
}

#[test]
fn refused_cache_prune_preserves_unrelated_file() {
    let project = Fixture::new("fn main() {}");
    let external = project.0.join("notes.txt");
    fs::write(&external, "owned by the user").unwrap();
    let stats = project
        .command()
        .args(["cache", "stats", "notes.txt", "--json"])
        .output()
        .unwrap();
    assert!(stats.status.success());
    let stats: Value = serde_json::from_slice(&stats.stdout).unwrap();
    assert_eq!(stats["status"], "invalid");
    let pruned = project
        .command()
        .args(["cache", "prune", "notes.txt"])
        .output()
        .unwrap();
    assert!(!pruned.status.success());
    assert_eq!(fs::read_to_string(&external).unwrap(), "owned by the user");
}

#[test]
fn clean_and_session_checks_agree() {
    let project = Fixture::new(
        "fn get(items: &[i32], i: usize) -> i32 { items[i] }
         fn main() -> i32 { let items = [5, 6]; let i = #index[]; get(&items, i) }
         fn index() -> usize { 1 }",
    );
    let check = |flags: &[&str]| {
        let result = project
            .command()
            .args(["verify", "main.hue", "--json", "--timings"])
            .args(flags)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let clean = check(&["--clean"]);
    let warm = check(&["--repeat", "2"]);
    assert_eq!(clean["verification"], warm["verification"]);
    assert_eq!(clean["diagnostics"], warm["diagnostics"]);
    assert_eq!(clean["timings"][0]["cache_inventory"]["typed_bodies"], 0);
    assert!(warm["timings"][1]["type_cache_hits"].as_u64().unwrap() > 0);
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to the packaged Windows hue.exe or provide a Unix host C toolchain"]
fn executable_agrees_in_dev_release_and_with_reused_proofs() {
    let executable = env::var_os("HUE_TEST_PORTABLE_CLI").map_or_else(
        || {
            assert!(
                !cfg!(windows),
                "set HUE_TEST_PORTABLE_CLI to the packaged hue.exe"
            );
            PathBuf::from(env!("CARGO_BIN_EXE_hue"))
        },
        PathBuf::from,
    );
    assert!(executable.is_absolute());
    let build = |project: &Fixture, flags: &[&str]| {
        let mut command = project.command_at(&executable);
        if cfg!(windows) {
            let windows = PathBuf::from(env::var_os("SystemRoot").unwrap());
            command.env(
                "PATH",
                env::join_paths([windows.join("System32"), windows]).unwrap(),
            );
            for variable in [
                "HUE_CC",
                "HUE_STD_PATH",
                "INCLUDE",
                "LIB",
                "LIBPATH",
                "VCINSTALLDIR",
                "WindowsSdkDir",
            ] {
                command.env_remove(variable);
            }
        }
        Fixture::build_with(command, flags)
    };
    let project = Fixture::new(include_str!("../examples/native/main.hue"));
    let output = project.0.join("app.exe");
    let mut last = None;
    for arguments in [
        &["--clean"][..],
        &[
            "--release",
            "--proof-cache",
            "proof.json",
            "--proof-cache-budget",
            "1500",
        ][..],
        &[
            "--release",
            "--proof-cache",
            "proof.json",
            "--proof-cache-budget",
            "1500",
        ][..],
    ] {
        let (cli, json) = build(&project, arguments);
        assert!(cli.status.success(), "{json}");
        if cfg!(windows) {
            assert_eq!(json["native"]["toolchain"], "bundled");
        }
        assert!(Command::new(&output).status().unwrap().success());
        assert_eq!(
            fs::read_dir(project.0.join(".hue-native")).unwrap().count(),
            1
        );
        last = Some(json);
    }
    let last = last.unwrap();
    let cache = &last["verification_cache"]["persistent"];
    assert!(cache["hits"].as_u64().unwrap() > 0);
    assert!(cache["bytes_after"].as_u64().unwrap() <= 1500);

    let ordering = Fixture::new(include_str!("pass/native_ordering.hue"));
    for arguments in [&[][..], &["--release"][..]] {
        let (cli, json) = build(&ordering, arguments);
        assert!(cli.status.success(), "{json}");
        let result = Command::new(ordering.0.join("app.exe")).status().unwrap();
        assert_eq!(result.code(), Some(2));
    }
}

#[test]
#[ignore = "requires the packaged candidate CLI or a Unix host C toolchain"]
fn exact_static_archive_links_and_relinks_without_name_lookup() {
    let cli = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let project = Fixture::new("");
    let archive_dir = project.0.join("archive with spaces");
    fs::create_dir(&archive_dir).unwrap();
    let archive = archive_dir.join("engine library.a");
    let object = archive_dir.join("value.o");
    let source_file = archive_dir.join("value.c");
    let (cc, ar) = if cfg!(windows) {
        let bin = cli.parent().unwrap().join("libexec/llvm-mingw/bin");
        (bin.join("clang.exe"), bin.join("llvm-ar.exe"))
    } else {
        (PathBuf::from("cc"), PathBuf::from("ar"))
    };
    let make_archive = |increment: i32| {
        fs::write(&source_file, format!("int linked_value(int x) {{ return x + {increment}; }}")).unwrap();
        let mut compile = Command::new(&cc);
        if cfg!(windows) { compile.arg("--target=x86_64-w64-windows-gnu"); }
        assert!(compile.arg("-c").arg(&source_file).arg("-o").arg(&object).status().unwrap().success());
        assert!(Command::new(&ar).arg("rcs").arg(&archive).arg(&object).status().unwrap().success());
    };
    let source = |kind: &str, path: &Path| {
        let path = path.to_str().unwrap().replace('\\', "/");
        format!("#[link({kind}(\"{path}\"))]\ntrusted ffi fn linked_value(x: i32) -> i32 effects: [];\nfn main() -> i32 {{ linked_value(41) }}")
    };
    fs::write(project.0.join("main.hue"), source("static", &archive)).unwrap();
    for increment in [1, 2] {
        make_archive(increment);
        for backend in ["c", "cranelift"] {
            for profile in [None, Some("--release")] {
                let mut flags = vec!["--backend", backend];
                if let Some(profile) = profile { flags.push(profile); }
                let (result, json) = Fixture::build_with(project.command_at(&cli), &flags);
                assert!(result.status.success(), "{json}");
                assert_eq!(Command::new(project.0.join("app.exe")).status().unwrap().code(), Some(41 + increment));
            }
        }
    }
    let bad_magic = archive_dir.join("bad.a");
    fs::write(&bad_magic, b"!<thin>\n").unwrap();
    for (kind, path) in [
        ("dynamic", archive.clone()),
        ("static", archive_dir.join("missing.a")),
        ("static", bad_magic),
        ("static", source_file.clone()),
    ] {
        fs::write(project.0.join("main.hue"), source(kind, &path)).unwrap();
        let (result, json) = Fixture::build_with(project.command_at(&cli), &["--backend", "c"]);
        assert!(!result.status.success(), "{json}");
        assert!(json.to_string().contains("archive"), "{json}");
    }
}
