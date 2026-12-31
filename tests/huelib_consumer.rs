use hue::huelib::{Kind, Package};
use std::{
    env, fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::UNIX_EPOCH,
};

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            env::temp_dir().join(format!("huelib consumer {} {id} {seq}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let project = Self(path);
        project.write(
            "hue.toml",
            "name = \"demo\"\n[dependencies]\nscore = { path = \"vendor/score.huelib\" }\n",
        );
        project.write("main.hue", "fn main() -> i32 { 0 }\n");
        project
    }

    fn write(&self, path: &str, contents: impl AsRef<[u8]>) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn run(&self, args: &[&str], success: bool) -> String {
        let cli = env::var_os("HUE_TEST_PORTABLE_CLI")
            .map(|p| fs::canonicalize(p).unwrap())
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
        let out = Command::new(cli)
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        let message = output(&out);
        assert_eq!(out.status.success(), success, "{args:?}: {message}");
        message
    }

    fn install(&self, kind: Kind) {
        let fixture = PathBuf::from(
            env::var_os("HUE_TEST_HUELIB_FIXTURES")
                .expect("set HUE_TEST_HUELIB_FIXTURES to the score fixture directory"),
        );
        let read = |name: &str| fs::read(fixture.join(name)).unwrap();
        let dynamic = kind == Kind::Dynamic;
        let package = Package {
            name: "score".into(),
            kind,
            header: fs::read_to_string(fixture.join("score.h")).unwrap(),
            windows: read(if dynamic {
                "windows/dynamic/score.dll"
            } else {
                "windows/static/score.lib"
            }),
            linux: read(if dynamic {
                "linux/dynamic/libscore.so"
            } else {
                "linux/static/libscore.a"
            }),
            macos: read(if dynamic {
                "macos/dynamic/libscore.dylib"
            } else {
                "macos/static/libscore.a"
            }),
            contracts: None,
            import_lib: dynamic.then(|| read("windows/dynamic/score.lib")),
        };
        self.write("vendor/score.huelib", package.encode().unwrap());
        self.write("main.hue", "trusted ffi fn score(n:i32) -> i32 effects: [];\nfn main() -> i32 { if score(42) == 42 { 0 } else { 7 } }\n");
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn output(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn rejects_malformed_archive_before_linking_or_writing_lock() {
    let p = Project::new();
    p.write("vendor/score.huelib", b"bad archive");
    for args in [
        &["check", "--json"][..],
        &["build", "--json"],
        &["lock", "--json"],
    ] {
        let msg = p.run(args, false);
        assert!(
            msg.contains("HUE-PKG001") && msg.contains("invalid .huelib"),
            "{msg}"
        );
    }
    assert!(!p.0.join("hue.lock").exists());
    assert!(!p.0.join("target").exists());
}

#[test]
fn filters_inactive_binary_before_reading_it() {
    let p = Project::new();
    let other = if cfg!(windows) { "linux" } else { "windows" };
    p.write("hue.toml", format!("name = \"demo\"\n[dependencies]\nscore = {{ path = \"missing.huelib\", target = [\"{other}\"] }}\n"));
    p.run(&["check"], true);
    p.run(&["bundle"], false);
}

#[test]
#[ignore = "requires score target fixtures and a native Hue toolchain"]
fn both_kinds_link_from_manifest_with_both_native_backends() {
    for kind in [Kind::Static, Kind::Dynamic] {
        let p = Project::new();
        p.install(kind);
        p.run(&["lock"], true);
        let lock: serde_json::Value =
            serde_json::from_slice(&fs::read(p.0.join("hue.lock")).unwrap()).unwrap();
        let binary = &lock["packages"]["demo"]["huelibs"]["score"];
        assert_eq!(binary["path"], "vendor/score.huelib");
        let bytes = fs::read(p.0.join("vendor/score.huelib")).unwrap();
        assert_eq!(binary["blake3"], blake3::hash(&bytes).to_hex().to_string());
        for backend in ["cranelift", "c"] {
            p.run(&["run", "--backend", backend, "--locked"], true);
        }
        let lib = if cfg!(windows) {
            "score.dll"
        } else if cfg!(target_os = "macos") {
            "libscore.dylib"
        } else {
            "libscore.so"
        };
        let runtime = p.0.join(".output/dev").join(lib);
        assert_eq!(runtime.is_file(), kind == Kind::Dynamic);
        if kind == Kind::Dynamic {
            fs::write(&runtime, b"unrelated").unwrap();
            let msg = p.run(&["build"], false);
            assert!(msg.contains("refusing to overwrite"), "{msg}");
            assert_eq!(fs::read(&runtime).unwrap(), b"unrelated");
        } else {
            let msg = p.run(&["bundle"], false);
            assert!(msg.contains("hosted static .huelib"), "{msg}");
        }
        let mut changed = Package::decode(&bytes).unwrap();
        changed.header.push('\n');
        p.write("vendor/score.huelib", changed.encode().unwrap());
        assert!(
            p.run(&["check", "--locked"], false)
                .contains("locked dependency graph differs")
        );
    }
}

#[test]
#[ignore = "requires score target fixtures and a native Hue toolchain"]
fn transitive_binary_closure_is_linked_and_host_boundary_checked() {
    let p = Project::new();
    p.install(Kind::Static);
    p.write(
        "hue.toml",
        "name = \"demo\"\n[dependencies]\nhelper = \"helper\"\n",
    );
    p.write(
        "helper/hue.toml",
        "name = \"helper\"\n[dependencies]\nscore = \"../vendor/score.huelib\"\n",
    );
    p.write(
        "helper/lib.hue",
        "trusted ffi fn score(n:i32) -> i32 effects: [];\npub fn answer() -> i32 { score(42) }\n",
    );
    p.write(
        "main.hue",
        "fn main() -> i32 { if helper::lib::answer() == 42 { 0 } else { 9 } }\n",
    );
    p.run(&["run"], true);
    p.write(
        "main.hue",
        "#[target(freestanding)]\nfn main() -> i32 { 0 }\n",
    );
    assert!(p.run(&["check"], false).contains("freestanding"));
    p.write(
        "hue.toml",
        "name = \"demo\"\n[dependencies]\nother = \"vendor/score.huelib\"\n",
    );
    assert!(
        p.run(&["check"], false)
            .contains("must match .huelib package name")
    );
}

const TRUSTED: &str =
    "name = \"demo\"\n[dependencies]\nscore = { path = \"vendor/score.huelib\", trusted = true }\n";
const IMPORT: &str =
    "use dep::score::lib::score;\nfn main() -> i32 { if score(42) == 42 { 0 } else { 9 } }\n";

#[test]
fn cannot_enable_native_trust_on_source_dependencies() {
    let p = Project::new();
    p.write("hue.toml", TRUSTED.replace("score.huelib", "score"));
    assert!(
        p.run(&["check"], false)
            .contains("trusted applies only to .huelib")
    );
}

#[test]
fn interface_virtual_source_is_an_export_visible_to_the_analyzer() {
    use hue::resolve::{ExportedItem, PackageGraph, PackageKind, SourcePackage};
    let p = Project::new();
    p.write("main.hue", IMPORT);
    let archive = p.0.join("vendor/score.huelib");
    let entry = archive.join("lib.hue");
    let mut graph = PackageGraph {
        name: "demo".into(),
        root: SourcePackage {
            entry: p.0.join("main.hue"),
            source_root: p.0.clone(),
            kind: PackageKind::Exe,
            dependencies: ["score".into()].into(),
        },
        dependencies: [(
            "score".into(),
            SourcePackage {
                entry: entry.clone(),
                source_root: archive,
                kind: PackageKind::Lib,
                dependencies: Default::default(),
            },
        )]
        .into(),
        native_interfaces: [(
            "score".into(),
            "pub trusted ffi fn score(n: i32) -> i32 effects: [];\n".into(),
        )]
        .into(),
        target: None,
        firmware: None,
        ape: false,
        forbid_heap: false,
        asset_limits: Default::default(),
        package_dirs: [p.0.clone()].into(),
    };
    let mut session = hue::Session::default();
    let check = session.check_package(&graph, Default::default());
    assert!(check.diagnostics.is_empty(), "{:?}", check.diagnostics);
    let id = check
        .project
        .modules
        .iter()
        .position(|m| m.path == entry)
        .unwrap();
    assert!(
        check
            .project
            .package_exports(id)
            .iter()
            .any(|e| e.path == ["lib", "score"]
                && e.defining_package == "score"
                && matches!(e.item, ExportedItem::Function { .. }))
    );
    assert!(!entry.exists());
    // An editor buffer and a cached package check both see the updated signature.
    graph
        .native_interfaces
        .get_mut("score")
        .unwrap()
        .replace_range(.., "pub trusted ffi fn score() -> i32 effects: [];\n");
    let bad = session.check_edited_package(&graph, Default::default(), IMPORT.into());
    assert!(!bad.diagnostics.is_empty());
    let fixed = session.check_edited_package(
        &graph,
        Default::default(),
        IMPORT.replace("score(42)", "score()"),
    );
    assert!(fixed.diagnostics.is_empty(), "{:?}", fixed.diagnostics);
}

#[test]
#[ignore = "requires score target fixtures and a native Hue toolchain"]
fn generated_bindings_link_and_surface_in_symbols_without_consumer_prototypes() {
    for kind in [Kind::Static, Kind::Dynamic] {
        let p = Project::new();
        p.install(kind);
        let path = "vendor/score.huelib";
        let mut lib = Package::read(&p.0.join(path)).unwrap();
        // Same int32_t score(int32_t) fixture. The handwritten header remains explicit.
        lib.header = "#include <stdint.h>\nint32_t score(int32_t n);\n".into();
        p.write(path, lib.encode().unwrap());
        p.write("hue.toml", TRUSTED);
        assert!(p.run(&["check"], false).contains("cannot generate lib.hue"));
        // Generate the public C header through the actual export path.
        p.write("score.hue", "ffi export fn score(n: i32) -> i32 { n }");
        let check = hue::Session::one_shot().check(&p.0.join("score.hue"), Default::default());
        lib.header = hue::native::c_library_header(&check).unwrap();
        p.write(path, lib.encode().unwrap());
        let inspect: serde_json::Value =
            serde_json::from_str(&p.run(&["lib", "inspect", path, "--json"], true)).unwrap();
        assert_eq!(
            inspect["bindings"]["symbols"]["score"],
            "pub trusted ffi fn score(n: i32) -> i32 effects: [];"
        );
        p.write("main.hue", IMPORT);
        p.run(&["lock"], true);
        let lock: serde_json::Value =
            serde_json::from_slice(&fs::read(p.0.join("hue.lock")).unwrap()).unwrap();
        assert_eq!(
            lock["packages"]["demo"]["huelibs"]["score"]["interface_blake3"],
            blake3::hash(inspect["bindings"]["source"].as_str().unwrap().as_bytes())
                .to_hex()
                .to_string()
        );
        let status: serde_json::Value =
            serde_json::from_str(&p.run(&["check", "--locked", "--json"], true)).unwrap();
        assert_eq!(status["status"], "CONDITIONAL");
        assert_eq!(status["assumes_foreign_contracts"], true);
        let symbols: serde_json::Value =
            serde_json::from_str(&p.run(&["symbols", "--locked", "--json"], true)).unwrap();
        assert!(
            symbols["symbols"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["name"] == "score::lib::score" && s["visibility"] == "export")
        );
        let query: serde_json::Value = serde_json::from_str(&p.run(
            &["query", ".", "score::lib::score", "--locked", "--json"],
            true,
        ))
        .unwrap();
        assert_eq!(query["item"]["parameters"][0]["type"], "i32");
        assert_eq!(query["item"]["ffi"]["abi"], "C");
        assert_eq!(query["item"]["callers"][0], "pkg::main::main");
        assert!(
            query["item"]["location"]["source_line"]
                .as_str()
                .unwrap()
                .starts_with("pub trusted ffi")
        );
        for backend in ["c", "cranelift"] {
            p.run(&["run", "--locked", "--backend", backend], true);
        }
        if kind == Kind::Static {
            let mut other = lib.clone();
            other.name = "other".into();
            p.write("vendor/other.huelib", other.encode().unwrap());
            p.write(
                "hue.toml",
                format!("{TRUSTED}other = \"vendor/other.huelib\"\n"),
            );
            assert!(
                p.run(&["check"], false)
                    .contains("native symbol 'score' is exported by both")
            );
            p.write("hue.toml", TRUSTED);
        }
        if kind == Kind::Dynamic {
            assert!(
                p.run(&["bundle"], false)
                    .contains("explicit dynamic bridge")
            );
        }
        p.write("main.hue", IMPORT.replace("score(42)", "score()"));
        p.run(&["check", "--locked"], false);
        p.write("main.hue", IMPORT);
        p.write("hue.toml", TRUSTED.replace(", trusted = true", ""));
        assert!(
            p.run(&["check", "--locked"], false)
                .contains("locked dependency graph differs")
        );
        assert!(p.run(&["check"], false).contains("cannot import"));
        p.write(
            "hue.toml",
            "name = \"demo\"\n[dependencies]\nthird = \"third\"\nscore = \"vendor/score.huelib\"\n",
        );
        p.write(
            "third/hue.toml",
            TRUSTED
                .replace("demo", "third")
                .replace("vendor/", "../vendor/"),
        );
        p.write(
            "third/lib.hue",
            "use dep::score::lib::score; pub fn answer() -> i32 { score(42) }",
        );
        assert!(p.run(&["check"], false).contains("not a direct dependency"));
        p.write(
            "main.hue",
            "fn main() -> i32 { if third::lib::answer() == 42 { 0 } else { 9 } }",
        );
        p.run(&["run"], true);
    }
}

#[test]
#[ignore = "requires score target fixtures"]
fn contract_manifests_round_trip_through_cli_and_require_a_reviewed_host_link() {
    use hue::huelib::contracts::{Cmp, Predicate, Table, Term};
    for kind in [Kind::Static, Kind::Dynamic] {
        let p = Project::new();
        p.install(kind);
        let path = "vendor/score.huelib";
        let mut lib = Package::read(&p.0.join(path)).unwrap();
        // These fixtures implement score(n) = n. Exercise the archive/CLI
        // layer separately from the producer, without executing the fixtures.
        let plain = "/* Generated by Hue. C11 public interface. */\n#pragma once\n#include <stdbool.h>\n#include <stddef.h>\n#include <stdint.h>\n\nint32_t score(int32_t n);\n";
        let mut table = Table::from_header(plain).unwrap();
        table.functions[0].req.push(Predicate {
            lhs: Term::Arg(0),
            op: Cmp::Lt,
            rhs: Term::Int(100),
        });
        table.functions[0].ens.push(Predicate {
            lhs: Term::Result,
            op: Cmp::Eq,
            rhs: Term::Arg(0),
        });
        lib.header = table.annotate_header(plain).unwrap();
        lib.contracts = Some(table);
        let expected = lib.encode().unwrap();
        p.write(path, &expected);
        let json: serde_json::Value =
            serde_json::from_str(&p.run(&["lib", "inspect", path, "--json"], true)).unwrap();
        assert_eq!(json["version"], 2);
        assert_eq!(json["contracts"]["functions"][0]["symbol"], "score");
        assert!(
            json["bindings"]["symbols"]["score"]
                .as_str()
                .unwrap()
                .contains("req: [n < 100]")
        );
        assert!(p.run(&["check"], false).contains("trusted = true"));
        p.write("hue.toml", TRUSTED);
        p.write("main.hue", IMPORT);
        assert!(
            p.run(&["bundle"], false)
                .contains("cannot enforce contract-bearing")
        );
        for (target, out) in [
            ("windows-x64", "win"),
            ("linux-x64", "linux"),
            ("macos-arm64", "mac"),
        ] {
            p.run(
                &["lib", "extract", path, "--target", target, "--out", out],
                true,
            );
        }
        let mut args = vec![
            "lib",
            "pack",
            "score",
            "--kind",
            kind.as_str(),
            "--header",
            "win/score.h",
            "--out",
            "new.huelib",
        ];
        let dynamic = kind == Kind::Dynamic;
        if dynamic {
            args.extend([
                "--windows",
                "win/score.dll",
                "--linux",
                "linux/libscore.so",
                "--macos",
                "mac/libscore.dylib",
                "--import-lib",
                "win/score.lib",
            ]);
        } else {
            args.extend([
                "--windows",
                "win/score.lib",
                "--linux",
                "linux/libscore.a",
                "--macos",
                "mac/libscore.a",
            ]);
        }
        p.run(&args, true);
        assert_eq!(fs::read(p.0.join("new.huelib")).unwrap(), expected);
        // A stale sidecar must fail before publication, even if the
        // substituted payload exports all the right symbols.
        let altered = if dynamic {
            "win/score.lib"
        } else {
            "linux/libscore.a"
        };
        let mut contents = fs::read(p.0.join(altered)).unwrap();
        contents.push(0);
        p.write(altered, contents);
        assert!(
            p.run(&args, false)
                .contains("contract sidecar does not match")
        );
        assert_eq!(fs::read(p.0.join("new.huelib")).unwrap(), expected);
    }
}
