use std::{
    env, fs,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::UNIX_EPOCH,
};

const MANIFEST: &str = "name = \"demo\"\n";
const SAMPLE: &str = include_str!("../examples/ape_cli/main.hue");

struct Project(PathBuf);

impl Project {
    fn new(source: &str) -> Self {
        Self::at_stamp(source, UNIX_EPOCH.elapsed().unwrap().as_nanos())
    }

    fn at_stamp(source: &str, stamp: u128) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("hue-bundle-{}-{stamp}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("hue.toml"), MANIFEST).unwrap();
        fs::write(dir.join("main.hue"), source).unwrap();
        Self(dir)
    }

    fn bundle(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_hue"));
        cmd.current_dir(&self.0)
            .arg("bundle")
            .args(args)
            .stdin(Stdio::null())
            // A fresh, nonexistent Linux path also isolates the cache under WSL.
            .env(
                "HUE_APE_CACHE",
                format!("/tmp/{}", self.0.file_name().unwrap().to_string_lossy()),
            )
            .env_remove("HUE_APE_ARCHIVE");
        cmd
    }

    fn rejection(&self, args: &[&str]) -> String {
        let out = self
            .bundle(args)
            .env_remove("HUE_COSMOCC")
            .output()
            .unwrap();
        assert!(!out.status.success(), "{out:?}");
        diagnostic(&out).to_ascii_lowercase()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn diagnostic(out: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn projects_created_in_one_clock_tick_are_isolated() {
    let stamp = UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let a = Project::at_stamp("first", stamp);
    let b = Project::at_stamp("second", stamp);
    assert_ne!(a.0, b.0);
    drop(a);
    assert_eq!(fs::read_to_string(b.0.join("main.hue")).unwrap(), "second");
}

#[test]
fn missing_sdk_is_actionable_and_noninteractive_without_writing_project_files() {
    let p = Project::new(SAMPLE);
    let message = p.rejection(&[]);
    assert!(message.contains("--install-ape"), "{message}");
    assert_eq!(fs::read_to_string(p.0.join("hue.toml")).unwrap(), MANIFEST);
    assert_eq!(fs::read_dir(&p.0).unwrap().count(), 2);
}

#[test]
fn bundle_rejects_conflicting_build_choices_before_installation() {
    let p = Project::new("fn main() -> i32 { 0 }");
    let message = p.rejection(&["--all"]);
    assert!(message.contains("--all"), "{message}");
    let message = p.rejection(&["--backend", "cranelift"]);
    assert!(
        message.contains("ape") && message.contains("c backend"),
        "{message}"
    );
    for option in ["target = \"x86_64-qemu\"", "backend = \"cranelift\""] {
        fs::write(
            p.0.join("hue.toml"),
            format!("{MANIFEST}[build]\n{option}\n"),
        )
        .unwrap();
        let message = p.rejection(&[]);
        assert!(
            message.contains("incompatible") && message.contains("ape"),
            "{option}: {message}"
        );
    }
}

#[test]
fn bundle_checks_the_ape_abi_and_native_boundaries_before_linking() {
    for (declaration, expected) in [
        ("#[c_abi(win64)]", "sysv64"),
        ("ffi fn rand() -> i32;", "ffi"),
    ] {
        let p = Project::new(&format!("{declaration}\nfn main() -> i32 {{ 0 }}"));
        let message = p.rejection(&[]);
        assert!(
            message.contains("ape") && message.contains(expected),
            "{message}"
        );
    }
}

#[test]
fn configured_bundle_selects_ape_without_persisting_a_target_override() {
    if env::var_os("HUE_COSMOCC").is_none() {
        eprintln!("skipping real bundle: set HUE_COSMOCC to the x86-64 Cosmopolitan driver");
        return;
    }
    let p = Project::new(SAMPLE);
    for args in [&["--json"][..], &[".", "--backend", "c", "--json"]] {
        let out = p.bundle(args).output().unwrap();
        assert!(out.status.success(), "{}", diagnostic(&out));
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["native"]["target"], "ape");
        assert_eq!(report["native"]["backend"], "c");
        assert_eq!(report["native"]["c_abi"], "sysv64");
        let bytes = fs::read(p.0.join("target/hue/dev/demo.com")).unwrap();
        assert!(bytes.starts_with(b"MZqFpD='"));
        assert_eq!(report["native"]["output_bytes"], bytes.len());
        assert_eq!(fs::read_to_string(p.0.join("hue.toml")).unwrap(), MANIFEST);
    }
}

#[cfg(any(windows, target_os = "linux"))]
mod hosts {
    use super::*;

    fn host_pair() -> (&'static str, &'static str) {
        if cfg!(windows) {
            ("Windows", "Linux")
        } else {
            ("Linux", "Windows")
        }
    }

    fn invoke(project: &Project, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&project.0)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    #[test]
    fn dependency_filter_is_strict_and_precedes_filesystem_resolution() {
        let (here, other) = host_pair();
        let p = Project::new(&format!(
            "#[target({other})]\nuse missing::lib::value;\n#[target({other})]\nfn main() -> i32 {{ missing::lib::value() }}\n#[target({here})]\nfn main() -> i32 {{ 0 }}"
        ));
        let manifest = |field: &str| {
            fs::write(
                p.0.join("hue.toml"),
                format!("{MANIFEST}[dependencies]\nmissing = {{ path = \"absent\", {field} }}\n"),
            )
            .unwrap()
        };
        manifest(&format!("target = [\"{}\"]", other.to_lowercase()));
        let checked = invoke(&p, &["check"]);
        assert!(checked.status.success(), "{}", diagnostic(&checked));
        let message = p.rejection(&[]);
        assert!(
            message.contains(&other.to_lowercase())
                && message.contains("missing")
                && message.contains("absent"),
            "{message}"
        );
        manifest("target = [\"macos\"]");
        let checked = invoke(&p, &["check"]);
        assert!(checked.status.success(), "{}", diagnostic(&checked));
        for bad in [
            "target = []",
            "target = \"linux\"",
            "targets = [\"linux\"]",
            "target = [\"Windows\"]",
            "target = [\"freebsd\"]",
            "target = [\"linux\", \"linux\"]",
        ] {
            manifest(bad);
            let out = invoke(&p, &["check"]);
            assert!(
                !out.status.success() && diagnostic(&out).contains("HUE-PKG001"),
                "{bad}: {}",
                diagnostic(&out)
            );
        }
    }

    #[test]
    fn projections_cannot_see_each_others_dependencies_or_reuse_their_proofs() {
        let (here, other) = host_pair();
        let p = Project::new(&format!(
            "#[target({here})]\nuse platform::lib::value;\nfn main() -> i32 {{ value() }}"
        ));
        let child = p.0.join("platform");
        fs::create_dir(&child).unwrap();
        fs::write(child.join("hue.toml"), "name = \"platform\"").unwrap();
        fs::write(child.join("lib.hue"), "pub fn value() -> i32 { 10 }").unwrap();
        fs::write(p.0.join("hue.toml"), format!("{MANIFEST}[dependencies]\nplatform = {{ path = \"platform\", target = [\"{}\"] }}\n", other.to_lowercase())).unwrap();
        let message = p.rejection(&[]);
        assert!(
            message.contains(&here.to_lowercase()) && message.contains("platform::lib::value"),
            "{message}"
        );
        fs::write(p.0.join("main.hue"), format!("#[target({other})]\nuse platform::lib::value;\n#[target({here})]\nfn value() -> i32 {{ 0 }}\nfn main() -> i32 {{ value() }}")).unwrap();
        assert!(invoke(&p, &["lock"]).status.success());
        let lock = fs::read(p.0.join("hue.lock")).unwrap();
        let message = p.rejection(&["--locked"]);
        assert!(
            message.contains(&other.to_lowercase()) && message.contains("multi-host locks"),
            "{message}"
        );
        let args = ["check", "--proof-cache", "shared.proof", "--json"];
        let hits = || {
            let output = invoke(&p, &args);
            assert!(output.status.success(), "{}", diagnostic(&output));
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["verification_cache"]["persistent"]["hits"].as_u64().unwrap()
        };
        assert_eq!(hits(), 0);
        assert!(hits() > 0);
        fs::write(child.join("lib.hue"), "trusted ffi fn native_only() -> i32 effects: []; pub fn value() -> i32 { native_only() }").unwrap();
        for flags in [
            &["--clean", "--json"][..],
            &["--proof-cache", "shared.proof", "--json"][..],
        ] {
            let message = p.rejection(flags);
            for part in [
                other.to_lowercase().as_str(),
                "hue-pkg004",
                "main references platform::lib::value",
                "value references platform::lib::native_only",
            ] {
                assert!(message.contains(part), "{part}: {message}");
            }
        }
        assert_eq!(fs::read(p.0.join("hue.lock")).unwrap(), lock);
    }

    #[test]
    fn grouped_selectors_share_scope_and_nested_selectors_intersect() {
        let p = Project::new(
            r#"
            #[target(Windows)] {
                #[target(Linux)] use absent::lib::missing;
                fn answer() -> i32 { 1 }
                struct Host { n: i32 }
            }
            #[target(Linux)] {
                #[target(Windows)] { fn bad() -> i32 { absent::lib::missing() } }
                fn answer() -> i32 { 2 }
                struct Host { n: i32 }
            }
            trait Open {
                #[target(Windows)] { fn open(&self) -> i32; fn extra(&self) -> i32; }
                #[target(Linux)] fn open(&self) -> i32;
            }
            impl Open for Host {
                #[target(Windows)] {
                    fn open(&self) -> i32 { self.n }
                    fn extra(&self) -> i32 { answer() }
                }
                #[target(Linux)] fn open(&self) -> i32 { self.n }
            }
            impl Host {
                #[target(Windows)] {
                    fn platform(&self) -> i32 { self.open() }
                    #[target(Linux)] fn bad(&self) -> i32 { missing::lib::value() }
                }
                #[target(Linux)] fn platform(&self) -> i32 { self.open() }
                fn shared(&self) -> i32 { self.platform() }
            }
            fn main() -> i32 { let host = Host { n: answer() }; host.shared() }
        "#,
        );
        fs::write(
            p.0.join("hue.toml"),
            format!("{MANIFEST}[build]\ntarget = \"ape\"\n"),
        )
        .unwrap();
        let checked = invoke(&p, &["check", "--clean", "--json"]);
        assert!(checked.status.success(), "{}", diagnostic(&checked));
    }

    #[test]
    fn matching_duplicates_and_missing_trait_methods_are_host_specific() {
        let (here, other) = host_pair();
        for (source, cause) in [
            (
                format!(
                    "struct Host {{ n:i32 }}\nimpl Host {{\n#[target({other}: {{\nfn open(&self) -> i32 {{ 1 }}\nfn open(&self) -> i32 {{ 2 }}\n}})]\n}}\nfn main() {{}}"
                ),
                "overlapping inherent method 'open'",
            ),
            (
                format!(
                    "struct Host {{ n:i32 }}\ntrait Open {{ fn open(&self) -> i32; }}\nimpl Open for Host {{\n#[target({here})] fn open(&self) -> i32 {{ self.n }}\n}}\nfn main() {{}}"
                ),
                "missing required method 'open'",
            ),
        ] {
            let p = Project::new(&source);
            let native = invoke(&p, &["check", "--clean"]);
            assert!(native.status.success(), "{}", diagnostic(&native));
            let message = p.rejection(&["--clean", "--json"]);
            assert!(
                message.contains(&other.to_lowercase()) && message.contains(cause),
                "{message}"
            );
            if cause.starts_with("overlapping") {
                let report: serde_json::Value = serde_json::from_str(message.trim()).unwrap();
                assert_eq!(report["diagnostics"][0]["location"]["line"], 5);
                assert_eq!(
                    report["diagnostics"][0]["related"][0]["location"]["line"],
                    4
                );
            }
        }
    }

    #[test]
    fn gated_ffi_signatures_variants_and_legacy_profiles() {
        let p = Project::new(
            r#"
            ffi {
                #[target(Windows)] { fn sample() -> i32; fn windows_extra() -> i32; }
                #[target(Linux)] fn sample() -> i32;
            }
            enum Event { Quit }
            impl Event::Quit {
                #[target(Windows)] fn code(&self) -> i32 { 1 }
                #[target(Linux)] { fn code(&self) -> i32 { 2 } }
            }
            fn main() -> i32 { let quit: Event::Quit = Event::Quit; quit.code() }
        "#,
        );
        let checked = invoke(&p, &["check", "--clean"]);
        assert!(checked.status.success(), "{}", diagnostic(&checked));
        for directive in ["#[target(freestanding)]", "#[target(freestanding)]"] {
            fs::write(p.0.join("main.hue"), format!("#[target(Windows)] fn no() {{ missing::lib::value(); }}\n#[target(Linux)] fn no() {{ missing::lib::value(); }}\n{directive}\nfn main() {{}}")).unwrap();
            let checked = invoke(&p, &["check", "--repeat", "2"]);
            assert!(checked.status.success(), "{}", diagnostic(&checked));
        }
    }

    #[test]
    fn target_blocks_reject_invalid_contents_even_when_inactive() {
        for (source, reason) in [
            ("#[target(Mac)] { fn main() {} }", "Windows, Linux, or MacOS"),
            (
                "#[target(Windows)] { #[target(freestanding)] } fn main() {}",
                "outside target and feature selectors",
            ),
            (
                "#[target(Linux)] { let x = 1; } fn main() {}",
                "Expected a function",
            ),
            (
                "fn main() { #[target(Windows)] { let x = 1; } }",
                "not executable statements",
            ),
            (
                "#[target(Windows)] #[target(Linux)] fn main() {}",
                "one selector per declaration",
            ),
            ("#[target(Linux)] {} fn main() {}", "Expected a declaration"),
        ] {
            let p = Project::new(source);
            let output = invoke(&p, &["check"]);
            let message = diagnostic(&output);
            assert!(
                !output.status.success() && message.contains(reason),
                "{source}: {message}"
            );
        }
    }

    #[test]
    fn bundled_example_selects_host_marker() {
        if env::var_os("HUE_COSMOCC").is_none() {
            return;
        }
        let p = Project::new("fn main() {}");
        let sample =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/bundle_hosts/app");
        let out = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&p.0)
            .arg("bundle")
            .arg(sample)
            .args(["--clean", "--out", "marker.com", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", diagnostic(&out));
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            report["native"]["hosts"],
            serde_json::json!(["windows", "linux"])
        );
        let artifact = p.0.join("marker.com");
        #[cfg(windows)]
        let mut command = Command::new(&artifact);
        #[cfg(target_os = "linux")]
        let mut command = {
            let mut shell = Command::new("/bin/bash");
            shell.arg(&artifact);
            shell
        };
        let ran = command.current_dir(&p.0).output().unwrap();
        assert!(ran.status.success(), "{}", diagnostic(&ran));
        assert_eq!(
            fs::read(p.0.join("hue-host.txt")).unwrap(),
            if cfg!(windows) { b"W" } else { b"L" }
        );
    }
}

#[test]
fn bundle_keeps_untrusted_and_host_abi_imports_out() {
    for declaration in [
        "ffi fn bridge() -> i32;",
        "trusted ffi fn bridge() -> i32 abi: System effects: [];",
    ] {
        let p = Project::new(&format!(
            "use C \"bridge.c\";\n{declaration}\nfn main() -> i32 {{ bridge() }}"
        ));
        fs::write(p.0.join("bridge.c"), "int bridge(void) { return 0; }").unwrap();
        let message = p.rejection(&[]);
        assert!(
            message.contains("ffi") && !message.contains("hue_cosmocc"),
            "{message}"
        );
    }
    let p = Project::new("use C \"bridge.h\";\nfn main() {}");
    fs::write(p.0.join("bridge.h"), "int bridge(void);").unwrap();
    assert!(p.rejection(&[]).contains("not c header imports"));
}

#[test]
fn bundle_compiles_shared_and_host_gated_c_sources() {
    if env::var_os("HUE_COSMOCC").is_none() {
        return;
    }
    let p = Project::new(
        r#"
use C "shared.c";
trusted ffi fn shared() -> i32 effects: [];
#[target(Windows)] {
    use C "win.c";
    trusted ffi fn win() -> i32 effects: [];
    fn host() -> i32 { win() }
}
#[target(Linux)] {
    use C "linux.c";
    trusted ffi fn linux_value() -> i32 effects: [];
    fn host() -> i32 { linux_value() }
}
fn main() -> i32 {
    if shared() != 42 || host() != 17 { return 7; }
    0
}
"#,
    );
    for (name, code) in [
        ("shared.c", "int shared(void) { return 42; }"),
        ("win.c", "int win(void) { return 17; }"),
        ("linux.c", "int linux_value(void) { return 17; }"),
    ] {
        fs::write(p.0.join(name), code).unwrap();
    }
    let built = p
        .bundle(&["--release", "--out", "native.com"])
        .output()
        .unwrap();
    assert!(built.status.success(), "{}", diagnostic(&built));
    #[cfg(windows)]
    let mut command = Command::new(p.0.join("native.com"));
    #[cfg(not(windows))]
    let mut command = {
        let mut shell = Command::new("/bin/bash");
        shell.arg("./native.com");
        shell
    };
    let ran = command.current_dir(&p.0).output().unwrap();
    assert!(ran.status.success(), "{}", diagnostic(&ran));
}

#[test]
fn bundled_library_example_reports_a_missing_plugin() {
    if env::var_os("HUE_COSMOCC").is_none() {
        return;
    }
    let p = Project::new(include_str!("../examples/bundle_library/main.hue"));
    fs::write(
        p.0.join("bridge.c"),
        include_bytes!("../examples/bundle_library/bridge.c"),
    )
    .unwrap();
    let built = p
        .bundle(&["--release", "--out", "native.com"])
        .output()
        .unwrap();
    assert!(built.status.success(), "{}", diagnostic(&built));
    #[cfg(windows)]
    let mut command = Command::new(p.0.join("native.com"));
    #[cfg(not(windows))]
    let mut command = {
        let mut shell = Command::new("/bin/bash");
        shell.arg("./native.com");
        shell
    };
    let ran = command.current_dir(&p.0).output().unwrap();
    assert!(!ran.status.success(), "{}", diagnostic(&ran));
    let library = if cfg!(windows) {
        "plugin.dll"
    } else {
        "plugin.so"
    };
    assert!(diagnostic(&ran).contains(library), "{}", diagnostic(&ran));
}
