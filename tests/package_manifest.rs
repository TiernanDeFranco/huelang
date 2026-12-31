use serde_json::{Value, json};
use std::{
    env,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let time = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = env::temp_dir().join(format!("hue-package-{}-{time}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, path: &str, source: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }

    fn manifest(&self, path: &str, name: &str, entry: &str, dependencies: &[(&str, &str)]) {
        let mut source = format!("name = {name:?}\nentry = {entry:?}\n");
        if !dependencies.is_empty() {
            source.push_str("\n[dependencies]\n");
            for (name, path) in dependencies {
                writeln!(source, "{name} = {path:?}").unwrap();
            }
        }
        self.write(path, &source);
    }

    fn diamond() -> Self {
        let fixture = Self::new();
        fixture.manifest(
            "hue.toml",
            "app",
            "src/program.hue",
            &[("left", "deps/left"), ("right", "deps/right")],
        );
        fixture.manifest(
            "deps/left/hue.toml",
            "left",
            "lib.hue",
            &[("shared", "../shared/hue.toml")],
        );
        fixture.manifest(
            "deps/right/hue.toml",
            "right",
            "lib.hue",
            &[("shared", "../shared")],
        );
        fixture.manifest("deps/shared/hue.toml", "shared", "lib.hue", &[]);
        fixture.write("src/program.hue", "fn main() -> i32 { let a = left::lib::answer(); let b = right::lib::answer(); #[assert(a + b == 42)]; a + b - 42 }");
        for adapter in ["left", "right"] {
            fixture.write(
                &format!("deps/{adapter}/lib.hue"),
                "pub fn answer() -> i32 ens: [result == 21] { shared::lib::value() }",
            );
        }
        fixture.write(
            "deps/shared/lib.hue",
            "pub fn value() -> i32 ens: [result == 21] { 21 }",
        );
        fixture
    }

    fn command(&self, args: &[&str]) -> Output {
        self.command_with(Path::new(env!("CARGO_BIN_EXE_hue")), args)
    }

    fn command_with(&self, compiler: &Path, args: &[&str]) -> Output {
        Command::new(compiler)
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }

    fn json(&self, args: &[&str], success: bool) -> Value {
        json_output(self.command(args), success)
    }
}

fn json_output(output: Output, success: bool) -> Value {
    assert_eq!(
        output.status.success(),
        success,
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)))
}

fn native_compiler() -> PathBuf {
    match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI"),
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn manifest_diamond_uses_one_package_and_lock_is_stable_and_checked() {
    let fixture = Fixture::diamond();
    let plain = fixture.json(&["verify", ".", "--json"], true);
    assert_eq!(plain["status"], "VERIFIED", "{plain:#}");
    let lock_path = fixture.0.join("hue.lock");
    assert!(!lock_path.exists());
    let missing = fixture.json(&["check", ".", "--locked", "--json"], false);
    assert_eq!(missing["diagnostics"][0]["code"], "HUE-PKG001");
    assert_eq!(fixture.json(&["lock", ".", "--json"], true)["packages"], 4);
    let lock_bytes = fs::read(&lock_path).unwrap();
    let lock: Value = serde_json::from_slice(&lock_bytes).unwrap();
    assert_eq!(lock["packages"]["shared"]["entry"], "deps/shared/lib.hue");
    assert_eq!(lock["packages"]["left"]["dependencies"], json!(["shared"]));
    assert_eq!(lock["packages"]["right"]["dependencies"], json!(["shared"]));
    fixture.write(
        "hue.toml",
        r#"
        # TOML comments and dependency ordering do not change the lockfile.
        name = "app"
        entry = "./src/program.hue"
        [dependencies]
        right = "./deps/right"
        left = "deps/left/hue.toml"
        "#,
    );
    fixture.json(&["lock", "hue.toml", "--json"], true);
    assert_eq!(fs::read(&lock_path).unwrap(), lock_bytes);

    fixture.write("src/another.hue", "fn main() -> i32 { 0 }");
    fixture.manifest(
        "hue.toml",
        "app",
        "src/another.hue",
        &[("left", "deps/left"), ("right", "deps/right")],
    );
    let rejected = fixture.json(&["check", ".", "--locked", "--json"], false);
    assert!(
        rejected["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("graph differs")
    );
    assert_eq!(fs::read(&lock_path).unwrap(), lock_bytes);
    fixture.json(&["lock", ".", "--json"], true);
    fixture.json(&["check", "hue.toml", "--locked", "--json"], true);
}

#[test]
fn locked_source_edits_invalidate_proofs_like_a_clean_check() {
    let fixture = Fixture::diamond();
    fixture.json(&["lock", ".", "--json"], true);
    let cached = [
        "verify",
        ".",
        "--locked",
        "--proof-cache",
        "proofs.json",
        "--cache-explain",
        "--json",
    ];
    fixture.json(&cached, true);
    let warm = fixture.json(&cached, true);
    assert!(
        warm["verification_cache"]["persistent"]["hits"]
            .as_u64()
            .unwrap()
            >= 4,
        "{warm:#}"
    );

    fixture.write(
        "deps/shared/lib.hue",
        "pub fn value() -> i32 ens: [result == 22] { 22 }",
    );
    let edited = fixture.json(&cached, false);
    let clean = fixture.json(&["verify", ".", "--locked", "--clean", "--json"], false);
    assert_eq!(edited["status"], "REJECTED");
    assert_eq!(edited["diagnostics"], clean["diagnostics"]);
    assert!(
        !edited["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-PKG001")
    );
}

#[test]
fn malformed_cyclic_or_conflicting_manifests_fail_before_checking() {
    let fixture = Fixture::diamond();
    fixture.manifest(
        "deps/shared/hue.toml",
        "shared",
        "lib.hue",
        &[("left", "../left")],
    );
    let check = fixture.json(&["check", ".", "--json"], false);
    assert!(
        check["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("dependency cycle")
    );
    fixture.manifest("deps/shared/hue.toml", "shared", "lib.hue", &[]);
    fixture.manifest("deps/duplicate/hue.toml", "shared", "lib.hue", &[]);
    fixture.write("deps/duplicate/lib.hue", "pub fn value() -> i32 { 1 }");
    fixture.manifest(
        "deps/right/hue.toml",
        "right",
        "lib.hue",
        &[("shared", "../duplicate")],
    );
    let check = fixture.json(&["check", ".", "--json"], false);
    assert!(
        check["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("'shared' also names")
    );
    fixture.write(
        "hue.toml",
        r#"name = "app"
entry = "src/program.hue"
[dependencies]
left = "deps/left"
left = "deps/right"
"#,
    );
    let check = fixture.json(&["check", ".", "--json"], false);
    let diagnostic = &check["diagnostics"][0];
    assert_eq!(diagnostic["code"], "HUE-PKG001");
    assert!(diagnostic["path"].as_str().unwrap().ends_with("hue.toml"));
    let message = diagnostic["message"].as_str().unwrap();
    assert!(
        message.contains("duplicate key") && message.contains("line 5"),
        "{message}"
    );
}

#[test]
fn package_configuration_cannot_be_a_compiler_output() {
    let fixture = Fixture::diamond();
    let original = fs::read(fixture.0.join("hue.toml")).unwrap();
    fixture.json(
        &["check", ".", "--proof-cache", "hue.toml", "--json"],
        false,
    );
    fixture.json(&["build", ".", "--out", "hue.toml", "--json"], false);
    assert_eq!(fs::read(fixture.0.join("hue.toml")).unwrap(), original);
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang and host C compiler"]
fn locked_manifest_builds_a_c_source_dependency_on_both_backends() {
    let compiler = native_compiler();
    let fixture = Fixture::new();
    fixture.manifest(
        "hue.toml",
        "app",
        "src/program.hue",
        &[("vendor", "vendor")],
    );
    fixture.manifest("vendor/hue.toml", "vendor", "lib.hue", &[]);
    fixture.write(
        "src/program.hue",
        "fn main() -> i32 { vendor::lib::verify_answer() }",
    );
    fixture.write(
        "vendor/lib.hue",
        r#"
        use C "vendor_answer.h";
        use C "vendor_answer.c";
        trusted ffi fn hue_vendor_answer() -> i32 ens: [result == 42] effects: [];
        pub fn verify_answer() -> i32 ens: [result == 42] { hue_vendor_answer() }
    "#,
    );
    fixture.write(
        "vendor/vendor_answer.h",
        "#include <stdint.h>\nint32_t hue_vendor_answer(void);\n",
    );
    fixture.write(
        "vendor/vendor_answer.c",
        "#include \"vendor_answer.h\"\nint32_t hue_vendor_answer(void) { return 42; }\n",
    );
    fixture.json(&["lock", ".", "--json"], true);
    let verification = Command::new(&compiler)
        .current_dir(&fixture.0)
        .args(["verify", ".", "--locked", "--json"])
        .output()
        .unwrap();
    assert!(verification.status.success());
    let result: Value = serde_json::from_slice(&verification.stdout).unwrap();
    assert_eq!(result["status"], "CONDITIONAL", "{result:#}");
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let name = Path::new("build.exe");
            let mut command = Command::new(&compiler);
            command.current_dir(&fixture.0).args([
                "build",
                ".",
                "--locked",
                "--out",
                "build.exe",
                "--backend",
                backend,
                "--json",
            ]);
            if release {
                command.arg("--release");
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{backend}: {}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let result: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(result["status"], "BUILT", "{result:#}");
            assert_eq!(
                result["trusted_c_interfaces"][0]["name"],
                "vendor::lib::hue_vendor_answer"
            );
            assert_eq!(
                Command::new(fixture.0.join(name)).status().unwrap().code(),
                Some(42)
            );
        }
    }
}

#[test]
fn filesystem_modules_and_reexports_keep_cross_package_types_and_contracts() {
    let f = Fixture::new();
    f.write(
        "hue.toml",
        r#"
        name = "app"
        source_root = "src"
        entry = "src/app/start.hue"
        [dependencies]
        drawing = "deps/drawing"
        "#,
    );
    f.manifest("deps/drawing/hue.toml", "drawing", "src/lib.hue", &[]);
    f.write(
        "deps/drawing/src/lib.hue",
        r#"
        pub use model::{Vec2 as Point, Shade::{self, Light}, Coordinate, LIMIT, Small};
        pub use model::at;
        pub fn shade() -> Shade { Light }
    "#,
    );
    f.write(
        "deps/drawing/src/model.hue",
        r#"
        pub type Coordinate = usize;
        pub const LIMIT: Coordinate = 2;
        pub enum Shade { Light, Dark, pkg Internal }
        pub struct Vec2 { pub x: Coordinate, pkg y: Coordinate, secret: i32 }
        pub contract Small(i: usize) { i < LIMIT }
        pub fn at(v: &[usize], i: usize) -> usize
            req: [Small(i), v.len() >= LIMIT]
            ens: [result == v[i]]
        { v[i] }
    "#,
    );
    f.write("src/math.hue", "pkg use self::vector::twice as doubled;");
    f.write(
        "src/math/vector.hue",
        r#"
        pkg fn twice(n: usize) -> usize req: [n == 1] ens: [result == 2] { add(n) }
        fn add(n: usize) -> usize req: [n == 1] ens: [result == 2] { n + n }
    "#,
    );
    f.write(
        "src/app/start.hue",
        r#"
        use drawing::lib::{self as Draw, Point, Shade, Light, Coordinate as Index, LIMIT, Small};
        use super::super::math::{self as Math, doubled};
        use pkg::math::vector as Vector;
        fn get_x(point: &Point) -> Index { (*point).x }
        fn main() {
            let n = doubled(1);
            let from_vector = Vector::twice(1);
            let from_math = Math::doubled(1);
            #[assert(n == from_vector && n == from_math)];
            let values: [usize; 2] = [5, 7];
            #[assert(Small(1))];
            let score = Draw::at(&values, 1);
            #[assert(score == 7)];
            #[assert(LIMIT == 2)];
            let shade: Shade = Light;
            #[assert(shade != Shade::Dark)];
            if Draw::shade() == Shade::Dark { return; }
        }
    "#,
    );
    let verified = f.json(
        &["verify", ".", "--repeat", "2", "--timings", "--json"],
        true,
    );
    assert_eq!(verified["status"], "VERIFIED");
    assert_eq!(verified["timings"][1]["parse_cache_misses"], 0);
    assert!(verified["timings"][1]["cache_hits"].as_u64().unwrap() >= 4);

    f.write(
        "src/app/start.hue",
        "fn bad(values: &[usize]) { drawing::lib::at(values, 2); }",
    );
    let rejected = f.json(&["verify", ".", "--json"], false);
    assert!(
        rejected["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"]
                .as_str()
                .is_some_and(|code| code.starts_with("HUE-M"))
                && diagnostic["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("precondition")
                        || message.contains("requirement")))
    );
}

#[test]
fn visibility_is_enforced_for_each_item_kind_and_ffi_stays_separate() {
    let f = Fixture::new();
    f.manifest("hue.toml", "app", "src/main.hue", &[("drawing", "drawing")]);
    f.manifest("drawing/hue.toml", "drawing", "api.hue", &[]);
    f.write(
        "drawing/api.hue",
        r#"
        fn hidden() -> i32 { 1 }
        pkg fn package_only() -> i32 { hidden() }
        pkg struct HiddenRecord { x: i32 }
        pkg enum HiddenEnum { One }
        pkg type HiddenAlias = i32;
        pkg const HIDDEN_CONST: i32 = 1;
        pkg contract HiddenProof(n: i32) { n == 1 }
        pkg trait HiddenTrait { fn get(self: &Self) -> i32; }
        pub struct Record { pkg member: i32, hidden: i32 }
        pub trait Reader {
            pkg fn read(self: &Self) -> i32;
            fn private_read(self: &Self) -> i32;
        }
        impl Reader for Record {
            fn read(self: &Self) -> i32 { (*self).member }
            fn private_read(self: &Self) -> i32 { (*self).hidden }
        }
        ffi export fn callback() -> i32 symbol: "hue_visibility_callback" { 7 }
        pub fn hue_only() -> i32 { 8 }
    "#,
    );
    for (source, expected) in [
        ("use drawing::api::hidden;", "private to its file"),
        ("use drawing::api::package_only;", "package-visible"),
        ("use drawing::api::HiddenRecord;", "package-visible"),
        ("use drawing::api::HiddenEnum;", "package-visible"),
        ("use drawing::api::HiddenAlias;", "package-visible"),
        ("use drawing::api::HIDDEN_CONST;", "package-visible"),
        ("use drawing::api::HiddenProof;", "package-visible"),
        ("use drawing::api::HiddenTrait;", "package-visible"),
        (
            "fn probe(x: &drawing::api::Record) -> i32 { (*x).member }",
            "package-visible",
        ),
        (
            "fn probe(x: &drawing::api::Record) -> i32 { (*x).hidden }",
            "private to its file",
        ),
        (
            "fn probe(x: &drawing::api::Record) -> i32 { x.read() }",
            "package-visible",
        ),
        (
            "fn probe(x: &drawing::api::Reader) -> i32 { x.private_read() }",
            "private to its file",
        ),
        ("use drawing::api::callback;", "private to its file"),
    ] {
        f.write("src/main.hue", source);
        let result = f.json(&["check", ".", "--json"], false);
        assert!(
            result["diagnostics"].to_string().contains(expected),
            "{source}: {result:#}"
        );
    }
    f.write(
        "src/main.hue",
        "fn main() -> i32 { drawing::api::hue_only() }",
    );
    f.json(&["verify", ".", "--json"], true);
}

#[test]
fn ambiguous_paths_and_overbroad_reexports_report_the_cause() {
    let f = Fixture::diamond();
    f.write("src/program.hue", "use shared::lib::value; fn main() {}");
    let result = f.json(&["check", ".", "--json"], false);
    assert!(
        result["diagnostics"]
            .to_string()
            .contains("not a direct dependency")
    );
    f.write("src/left.hue", "pkg fn local() {}");
    f.write("src/program.hue", "use left::lib::answer; fn main() {}");
    let result = f.json(&["check", ".", "--json"], false);
    assert!(
        result["diagnostics"]
            .to_string()
            .contains("ambiguous module path")
    );

    f.write(
        "src/program.hue",
        "use pkg::left::local; use dep::left::lib::answer; fn main() { local(); answer(); }",
    );
    f.json(&["check", ".", "--json"], true);
    f.write("src/program.hue", "pub use pkg::left::local;");
    let result = f.json(&["check", ".", "--json"], false);
    assert!(
        result["diagnostics"]
            .to_string()
            .contains("cannot re-export")
    );

    f.write("src/program.hue", "use pkg::left::{local, local};");
    let result = f.json(&["check", ".", "--json"], false);
    assert_eq!(result["diagnostics"][0]["code"], "HUE-R003");
    assert!(result["diagnostics"][0]["related"].is_array());

    f.write("src/api.hue", "pkg fn part() {}");
    f.write("src/api/part.hue", "pkg fn run() {}");
    f.write("src/program.hue", "use pkg::api::part::run;");
    let result = f.json(&["check", ".", "--json"], false);
    assert!(
        result["diagnostics"]
            .to_string()
            .contains("conflicts with a filesystem module")
    );

    f.write("src/program.hue", "use super::super::left;");
    let result = f.json(&["check", ".", "--json"], false);
    assert!(
        result["diagnostics"]
            .to_string()
            .contains("goes above the package source root")
    );
}

#[test]
fn interface_and_incremental_checks_follow_alias_and_visibility_edits() {
    use hue::{
        Session, Settings,
        resolve::{ExportedItem, PackageGraph, PackageKind, SourcePackage},
    };
    use std::collections::{BTreeMap, BTreeSet};

    let f = Fixture::new();
    f.write(
        "app/main.hue",
        r#"
        use data::api::{self as Data, Level, Active};
        fn main() {
            let value = Data::make();
            #[assert(value.count == 4)];
            let state: Level = Active;
            #[assert(state == Level::Good)];
        }
    "#,
    );
    let model = "pub struct Value { pub count: i32 } pub enum Choice { Good, Bad }";
    let api = r#"
        pub use model::Choice as Level;
        pub type ChoiceType = Level;
        pub use ChoiceType::Good as Active;
        use model::Value;
        pub fn make() -> Value ens: [result.count == 4] { Value { count: 4 } }
    "#;
    f.write("data/api.hue", api);
    f.write("data/model.hue", model);
    let graph = PackageGraph {
        name: "app".into(),
        root: SourcePackage {
            source_root: f.0.join("app"),
            entry: f.0.join("app/main.hue"),
            kind: PackageKind::Exe,
            dependencies: BTreeSet::from(["data".into()]),
        },
        dependencies: BTreeMap::from([(
            "data".into(),
            SourcePackage {
                source_root: f.0.join("data"),
                entry: f.0.join("data/api.hue"),
                kind: PackageKind::Lib,
                dependencies: BTreeSet::new(),
            },
        )]),
        target: None,
        firmware: None,
        ape: false,
        forbid_heap: false,
        asset_limits: Default::default(),
        native_interfaces: Default::default(),
        package_dirs: BTreeSet::from([f.0.join("app"), f.0.join("data")]),
    };
    let mut session = Session::default();
    let initial = session.check_package(&graph, Settings::default());
    assert!(initial.diagnostics.is_empty(), "{:#?}", initial.diagnostics);
    let data = initial
        .project
        .modules
        .iter()
        .position(|module| module.path == graph.dependencies["data"].entry)
        .unwrap();
    let exports = initial.project.package_exports(data);
    assert!(exports.iter().any(|entry| entry.path == ["api", "Level"]
        && entry.defining_module == ["model"]
        && entry.defining_package == "data"
        && matches!(entry.item, ExportedItem::Enum { .. })));
    assert!(exports.iter().any(|entry| entry.path == ["api", "make"]
        && matches!(entry.item, ExportedItem::Function { id, .. }
            if initial.functions[id].signature.name == "make")));

    let warm = session.check_package(&graph, Settings::default());
    assert_eq!(warm.project.parse_cache_misses, 0);
    assert!(warm.cache.hits > 0);

    for (module, source, expected) in [
        (
            "data/api.hue",
            api.replace(
                "pub use model::Choice as Level;",
                "use model::Choice as Level;",
            ),
            "private to its file",
        ),
        (
            "data/model.hue",
            model.replace("pub enum", "pkg    enum"),
            "cannot re-export",
        ),
        (
            "data/api.hue",
            api.replace("::Good as Active", "::Bad as Active"),
            "Compile-time assertion",
        ),
        (
            "data/model.hue",
            model.replace("pub count", "pkg    count"),
            "package-visible",
        ),
    ] {
        f.write("data/api.hue", api);
        f.write("data/model.hue", model);
        f.write(module, &source);
        let incremental = session.check_package(&graph, Settings::default());
        let clean = Session::one_shot().check_package(&graph, Settings::default());
        assert!(
            incremental
                .diagnostics
                .iter()
                .any(|d| d.message.contains(expected)),
            "{:#?}",
            incremental.diagnostics
        );
        assert_eq!(
            incremental
                .diagnostics
                .iter()
                .map(|d| d.json(&incremental.sources))
                .collect::<Vec<_>>(),
            clean
                .diagnostics
                .iter()
                .map(|d| d.json(&clean.sources))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn explicit_source_packages_use_the_same_file_paths_and_visibility() {
    let fixture = Fixture::new();
    fixture.write("foreign/api.hue", "pub fn answer() -> i32 { 42 }");
    fixture.write("mod.hue", "pkg fn offset() -> i32 { 1 }");
    let args = [
        "verify",
        "main.hue",
        "--extern",
        "vendor=foreign/api.hue",
        "--json",
    ];
    fixture.write(
        "main.hue",
        r#"
        use vendor::api::answer;
        use pkg::mod::offset;
        fn main() { answer(); offset(); }
    "#,
    );
    let report = fixture.json(&args, true);
    assert!(
        report["verification"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["function"] == "pkg::main::main")
    );

    fixture.write("main.hue", "use vendor::answer; fn main()->i32 { answer() }");
    fixture.json(&args, true);
    for (source, message) in [
        ("use vendor::missing;", "no item 'missing'"),
        ("fn local() {} use pkg::local as alias;", "no item 'local'"),
        ("export fn obsolete() {}", "Expected a function"),
        ("mod obsolete;", "Expected a function"),
    ] {
        fixture.write("main.hue", source);
        let rejected = fixture.json(&args, false);
        assert!(
            rejected["diagnostics"].to_string().contains(message),
            "{rejected:#}"
        );
    }
}

#[test]
fn conventional_app_and_dependency_select_main_and_lib_respectively() {
    let fixture = Fixture::new();
    fixture.write(
        "hue.toml",
        r#"
        name = "app"
        [dependencies]
        math = "math"
        "#,
    );
    fixture.write("math/hue.toml", "name = \"math\"\nkind = \"lib\"\n");
    fixture.write(
        "src/main.hue",
        "use pkg::lib::score; fn main() { let n = score(); #[assert(n == 7)]; }",
    );
    fixture.write(
        "src/lib.hue",
        "use math::lib::value; pkg fn score() -> i32 ens: [result == 7] { value() }",
    );
    fixture.write(
        "math/src/lib.hue",
        "pub fn value() -> i32 ens: [result == 7] { 7 }",
    );
    fixture.write("math/src/main.hue", "fn main() { #[assert(false)]; }");

    fixture.json(&["lock", ".", "--json"], true);
    let lock: Value =
        serde_json::from_slice(&fs::read(fixture.0.join("hue.lock")).unwrap()).unwrap();
    assert_eq!(lock["packages"]["app"]["entry"], "src/main.hue");
    assert_eq!(lock["packages"]["math"]["entry"], "math/src/lib.hue");
    let proof = fixture.json(&["verify", ".", "--locked", "--json"], true);
    assert_eq!(proof["status"], "VERIFIED");
    fixture.json(&["verify", "math", "--json"], true);
    fixture.json(&["verify", "math/src/main.hue", "--json"], false);
}

#[test]
fn nested_toml_manifest_keeps_files_outside_the_parent_package() {
    let fixture = Fixture::new();
    fixture.manifest("hue.toml", "app", "main.hue", &[]);
    fixture.manifest("nested/hue.toml", "nested", "lib.hue", &[]);
    fixture.write("nested/lib.hue", "pub fn value() -> i32 { 7 }");
    fixture.write(
        "main.hue",
        "use pkg::nested::lib::value; fn main() -> i32 { value() }",
    );

    let report = fixture.json(&["check", ".", "--json"], false);
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-R004"),
        "{report:#}"
    );

    fixture.manifest("hue.toml", "app", "main.hue", &[("nested", "nested")]);
    fixture.write("main.hue", "fn main() -> i32 { nested::lib::value() }");
    fixture.json(&["verify", ".", "--json"], true);
}

#[test]
fn library_only_directory_checks_and_cannot_be_built_as_an_executable() {
    let fixture = Fixture::new();
    fixture.write("src/lib.hue", "pub fn value() -> i32 { 7 } fn main() {}");
    let report = fixture.json(&["verify", ".", "--json"], true);
    assert_eq!(report["status"], "VERIFIED");
    let report = fixture.json(&["build", ".", "--out", "app.exe", "--json"], false);
    assert!(
        report["diagnostics"]
            .to_string()
            .contains("is a source library"),
        "{report:#}"
    );

    fixture.write("main.hue", "fn main() { #[assert(false)]; }");
    let mixed = fixture.json(&["verify", ".", "--json"], false);
    assert!(
        mixed["diagnostics"]
            .to_string()
            .contains("both at the root and under src")
    );

    fixture.write("hue.toml", "name = \"app\"\nsource_root = \"src\"\n");
    fixture.json(&["verify", ".", "--json"], true);
}

#[test]
fn single_package_can_grow_into_a_project_without_moving_its_sources() {
    let fixture = Fixture::new();
    fixture.write("hue.toml", "name = \"editor\"\nversion = \"0.1.0\"\n");
    fixture.write("src/main.hue", "fn main() -> i32 { 7 }");
    fixture.json(&["check", "--json"], true);

    fixture.write(
        "hue.toml",
        r#"
name = "editor"
version = "0.1.0"

[packages]
editor = { path = ".", deps = ["physics"] }
physics = "physics"
"#,
    );
    fixture.write(
        "physics/src/lib.hue",
        "pub fn speed() -> i32 ens: [result == 7] { 7 }",
    );
    fixture.json(&["check", "--json"], true);
    fixture.write(
        "src/main.hue",
        "use dep::physics::lib::speed; fn main() -> i32 { speed() }",
    );
    fixture.json(&["check", "editor", "--json"], true);
    fixture.json(&["check", "physics", "--json"], true);

    let from_source_dir = Command::new(env!("CARGO_BIN_EXE_hue"))
        .current_dir(fixture.0.join("physics/src"))
        .args(["check", "editor", "--json"])
        .output()
        .unwrap();
    json_output(from_source_dir, true);
    assert!(fixture.0.join("src/main.hue").is_file());
    assert!(!fixture.0.join("physics/hue.toml").exists());
}

#[test]
fn nested_workspace_roots_remain_separate_packages_without_child_manifests() {
    let fixture = Fixture::new();
    let manifest = r#"
name = "project"

[packages]
app = { path = ".", source_root = "." }
nested = "nested"
"#;
    fixture.write("hue.toml", manifest);
    fixture.write(
        "nested/lib.hue",
        "pkg fn internal() -> i32 { 7 } pub fn value() -> i32 { internal() }",
    );
    fixture.write(
        "main.hue",
        "use pkg::nested::lib::internal; fn main() -> i32 { internal() }",
    );
    let rejected = fixture.json(&["check", "app", "--json"], false);
    assert!(
        rejected["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-R004"),
        "{rejected:#}"
    );

    fixture.write(
        "hue.toml",
        &manifest.replace(
            r#"source_root = ".""#,
            r#"source_root = ".", deps = ["nested"]"#,
        ),
    );
    fixture.write(
        "main.hue",
        "use dep::nested::lib::value; fn main() -> i32 { value() }",
    );
    fixture.json(&["check", "app", "--json"], true);
    fixture.write(
        "main.hue",
        "use dep::nested::lib::internal; fn main() -> i32 { internal() }",
    );
    let rejected = fixture.json(&["check", "app", "--json"], false);
    assert!(
        rejected["diagnostics"]
            .to_string()
            .contains("package-visible"),
        "{rejected:#}"
    );

    fixture.write(
        "hue.toml",
        &manifest.replace(
            r#"source_root = ".""#,
            r#"source_root = ".", entry = "nested/lib.hue""#,
        ),
    );
    let rejected = fixture.json(&["lock", ".", "--json"], false);
    assert_eq!(rejected["diagnostics"][0]["code"], "HUE-PKG001");
    assert!(
        rejected["diagnostics"]
            .to_string()
            .contains("inside package 'nested'"),
        "{rejected:#}"
    );
}

#[test]
fn workspace_resolves_external_targets_and_checks_dependency_visibility() {
    let fixture = Fixture::new();
    fixture.write(
        "hue.toml",
        r#"
name = "perro"
version = "0.1.0"
default = "editor"

[dependencies]
units = { path = "external/hue.toml", package = "units" }

[packages]
engine = { path = "engine", kind = "lib", entry = "code/core.hue", source_root = "code", deps = ["units"], version = "0.2.0" }
editor = { path = "editor", deps = ["engine"] }
"#,
    );
    fixture.write(
        "external/hue.toml",
        "name = \"tools\"\nversion = \"0.1.0\"\n[packages]\nunits = \"units\"\n",
    );
    fixture.write(
        "external/units/src/lib.hue",
        "pub fn unit() -> i32 ens: [result == 1] { 1 }",
    );
    fixture.write(
        "engine/code/core.hue",
        r#"
use dep::units::lib::unit;
pkg fn ticks() -> i32 ens: [result == 1] { unit() }
pub fn speed() -> i32 ens: [result == 2] { ticks() + 1 }
"#,
    );
    fixture.write(
        "editor/src/main.hue",
        "use dep::engine::core::speed; fn main() -> i32 { speed() }",
    );
    assert_eq!(fixture.json(&["lock", ".", "--json"], true)["packages"], 3);
    fixture.json(&["check", "--locked", "--json"], true);
    fixture.json(&["check", "engine", "--locked", "--json"], true);
    let bytes = fs::read(fixture.0.join("hue.lock")).unwrap();
    let lock: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(lock["packages"]["engine"]["entry"], "engine/code/core.hue");
    assert_eq!(lock["packages"]["engine"]["version"], "0.2.0");
    assert_eq!(lock["packages"]["editor"]["version"], "0.1.0");
    assert_eq!(lock["packages"]["engine"]["dependencies"], json!(["units"]));
    assert_eq!(
        lock["packages"]["units"]["entry"],
        "external/units/src/lib.hue"
    );
    assert!(!fixture.0.join("src").exists());
    assert!(!fixture.0.join("engine/hue.toml").exists());
    assert!(!fixture.0.join("engine/hue.lock").exists());

    for (source, message) in [
        ("use dep::engine::core::ticks;", "package-visible"),
        ("use dep::units::lib::unit;", "not a direct dependency"),
    ] {
        fixture.write("editor/src/main.hue", source);
        let output = fixture.json(&["check", "editor", "--locked", "--json"], false);
        assert!(
            output["diagnostics"].to_string().contains(message),
            "{output:#}"
        );
    }
    assert_eq!(fs::read(fixture.0.join("hue.lock")).unwrap(), bytes);
}

#[test]
fn workspace_reports_invalid_graphs_and_ambiguous_targets() {
    let fixture = Fixture::new();
    for package in ["viewer", "editor"] {
        fixture.write(&format!("{package}/src/main.hue"), "fn main() {}");
    }
    let graph = r#"
[packages]
viewer = "viewer"
editor = "editor"
"#;
    fixture.write("hue.toml", &format!("name = \"perro\"\n{graph}"));
    let ambiguous = fixture.json(&["check", "--json"], false);
    assert_eq!(ambiguous["diagnostics"][0]["code"], "HUE-PKG001");
    assert!(
        ambiguous["diagnostics"]
            .to_string()
            .contains("select a package")
    );
    fixture.json(&["check", "editor", "--json"], true);
    let missing = fixture.json(&["check", "player", "--json"], false);
    assert_eq!(missing["diagnostics"][0]["code"], "HUE-PKG001");
    assert!(missing["diagnostics"].to_string().contains("player"));

    fixture.write("viewer/src/main.hue", "fn main() { #[assert(false)]; }");
    fixture.write(
        "hue.toml",
        &format!("name = \"perro\"\ndefault = \"editor\"\n{graph}"),
    );
    fixture.json(&["check", "--json"], true);
    fixture.json(&["check", "viewer", "--json"], false);

    for (graph, message) in [
        (
            r#"
[packages]
editor = { path = "editor", deps = ["absent"] }
"#,
            "unknown dependency",
        ),
        (
            r#"
[packages]
engine = { path = "engine", deps = ["physics"] }
physics = { path = "physics", deps = ["engine"] }
"#,
            "package dependency cycle",
        ),
        (
            r#"
[packages]
engine = { path = "engine", kind = "exe" }
"#,
            "entry",
        ),
        (
            r#"
[packages]
editor = "editor"
"#,
            "both at the root and under src",
        ),
    ] {
        for package in ["engine", "physics"] {
            fixture.write(&format!("{package}/src/lib.hue"), "");
        }
        fixture.write("editor/main.hue", "fn main() {}");
        fixture.write("hue.toml", &format!("name = \"perro\"\n{graph}"));
        let rejected = fixture.json(&["lock", ".", "--json"], false);
        assert_eq!(rejected["diagnostics"][0]["code"], "HUE-PKG001");
        assert!(
            rejected["diagnostics"].to_string().contains(message),
            "{rejected:#}"
        );
    }
}

#[test]
#[cfg(windows)]
fn workspace_rejects_case_insensitive_target_collisions() {
    let fixture = Fixture::new();
    fixture.write(
        "hue.toml",
        r#"
name = "project"

[packages]
app = "first"
App = "second"
"#,
    );
    let rejected = fixture.json(&["lock", ".", "--json"], false);
    assert_eq!(rejected["diagnostics"][0]["code"], "HUE-PKG001");
    assert!(
        rejected["diagnostics"]
            .to_string()
            .contains("same output name on Windows"),
        "{rejected:#}"
    );
}

#[test]
fn workspace_build_reports_keep_dependency_order_at_each_job_count() {
    let fixture = Fixture::new();
    fixture.write(
        "hue.toml",
        r#"
name = "workspace"

[packages]
alpha = { path = "alpha", deps = ["base"] }
base = "base"
beta = { path = "beta", deps = ["base"] }
detached = "detached"
root = { path = "root", deps = ["alpha", "beta"] }
"#,
    );
    fixture.write(
        "base/src/lib.hue",
        "pub fn value() -> i32 ens: [result == 11] { 11 }",
    );
    for package in ["alpha", "beta"] {
        fixture.write(
            &format!("{package}/src/lib.hue"),
            "pub fn answer() -> i32 ens: [result == 11] { dep::base::lib::value() }",
        );
    }
    fixture.write(
        "root/src/lib.hue",
        "pub fn sum() -> i32 ens: [result == 22] { dep::alpha::lib::answer() + dep::beta::lib::answer() }",
    );
    fixture.write("detached/src/lib.hue", "pub fn answer() -> i32 { 0 }");
    for jobs in [None, Some("1"), Some("16")] {
        let mut args = vec!["build", "--all", "--clean", "--json"];
        if let Some(jobs) = jobs {
            args.extend(["--jobs", jobs]);
        }
        let report = fixture.json(&args, true);
        let budget = jobs.map_or_else(
            || std::thread::available_parallelism().map_or(1, usize::from),
            |count| count.parse().unwrap(),
        );
        assert_eq!(report["jobs"], budget);
        let targets = report["targets"].as_array().unwrap();
        let order: Vec<_> = targets
            .iter()
            .map(|target| target["package"].as_str().unwrap())
            .collect();
        assert_eq!(order, ["base", "alpha", "beta", "detached", "root"]);
        for target in targets {
            assert_eq!(target["status"], "BUILT", "{target:#}");
            let archive = target["output"].as_str().unwrap();
            assert_eq!(fs::read(archive).unwrap(), b"!<arch>\n");
        }
    }
}

#[test]
fn workspace_build_skips_failed_dependencies_and_finishes_independent_branches() {
    let fixture = Fixture::new();
    fixture.write(
        "hue.toml",
        r#"
name = "workspace"

[packages]
bad = "bad"
blocked = { path = "blocked", deps = ["bad"] }
independent = "independent"
transitive = { path = "transitive", deps = ["bridge"] }

[dependencies]
bridge = "bridge"
"#,
    );
    fixture.manifest(
        "bridge/hue.toml",
        "bridge",
        "src/lib.hue",
        &[("blocked", "../hue.toml")],
    );
    fixture.write("bad/src/lib.hue", "pub fn value() { #[assert(false)]; }");
    for package in ["blocked", "bridge", "independent", "transitive"] {
        fixture.write(
            &format!("{package}/src/lib.hue"),
            "pub fn value() -> i32 { 1 }",
        );
    }
    let report = fixture.json(&["build", "--all", "--jobs", "4", "--json"], false);
    assert_eq!(report["status"], "REJECTED", "{report:#}");
    let targets = report["targets"].as_array().unwrap();
    let statuses: Vec<_> = targets
        .iter()
        .map(|target| {
            (
                target["package"].as_str().unwrap(),
                target["status"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        statuses,
        [
            ("bad", "REJECTED"),
            ("blocked", "SKIPPED"),
            ("independent", "BUILT"),
            ("transitive", "SKIPPED"),
        ],
        "{report:#}"
    );
    assert_eq!(targets[1]["dependency"], "bad");
    assert_eq!(targets[3]["dependency"], "blocked");
    let output = fixture.0.join("target/hue/dev");
    assert!(output.join("libindependent.a").is_file());
    for package in ["bad", "blocked", "transitive"] {
        assert!(!output.join(format!("lib{package}.a")).exists());
    }
}

#[test]
#[ignore = "requires a packaged Windows Hue CLI or native Linux toolchain"]
fn workspace_builds_runs_and_reuses_proofs_with_separate_default_locations() {
    let fixture = Fixture::new();
    let compiler = native_compiler();
    // Exercise the installed shared-cache default, while isolating this test
    // from the user's actual cache and other parallel tests.
    let cache = fixture.0.join("installed-cache");
    let command = |args: &[&str]| {
        Command::new(&compiler)
            .current_dir(&fixture.0)
            .env("HUE_CACHE_DIR", &cache)
            .args(args)
            .output()
            .unwrap()
    };
    fixture.write(
        "hue.toml",
        r#"
name = "perro"
version = "0.1.0"
default = "editor"

[build]
profile = "release"
backend = "cranelift"

[packages]
editor = { path = "editor", deps = ["engine"] }
tools = "tools"
viewer = "viewer"

[packages.engine]
path = "engine"

[packages.engine.build]
profile = "dev"
backend = "c"
"#,
    );
    fixture.write(
        "engine/src/lib.hue",
        r#"
ffi export fn project_engine_version() -> i32 { 9 }
pub fn version() -> i32 ens: [result == 9] { 9 }
"#,
    );
    fixture.write(
        "editor/src/main.hue",
        "use dep::engine::lib::version; fn main() -> i32 { version() }",
    );
    fixture.write("tools/src/main.hue", "fn main() -> i32 { 11 }");
    fixture.write("viewer/src/main.hue", "fn main() -> i32 { 13 }");

    let default = json_output(command(&["build", "--json"]), true);
    assert_eq!(default["package"], "editor");
    assert_eq!(default["status"], "BUILT");
    assert_eq!(default["native"]["backend"], "cranelift");
    let executable = fixture
        .0
        .join(format!(".output/release/editor{}", env::consts::EXE_SUFFIX));
    assert_eq!(Command::new(executable).status().unwrap().code(), Some(9));

    let warm = json_output(command(&["build", "--json"]), true);
    assert!(
        warm["verification_cache"]["persistent"]["hits"]
            .as_u64()
            .unwrap_or(0)
            > 0,
        "{warm:#}"
    );
    assert_eq!(warm["verification_cache"]["mode"], "shared");
    assert!(cache.join("proofs-v1.json").is_file());
    assert!(!fixture.0.join("target/hue/cache/editor.proof").exists());

    for args in [
        &["build", "engine", "--json"][..],
        &["build", ".", "--package", "engine", "--json"][..],
    ] {
        let library = json_output(command(args), true);
        assert_eq!(library["package"], "engine");
        assert_eq!(library["native"]["backend"], "c");
    }
    let archive = fs::read(fixture.0.join("target/hue/dev/libengine.a")).unwrap();
    assert!(archive.starts_with(b"!<arch>\n"));
    assert!(
        archive
            .windows("project_engine_version".len())
            .any(|window| window == b"project_engine_version")
    );
    let run_library = command(&["run", "engine"]);
    assert!(!run_library.status.success());
    assert!(String::from_utf8_lossy(&run_library.stderr).contains("is a library"));

    let all = json_output(
        command(&["build", "--all", "--jobs", "4", "--json"]),
        true,
    );
    let packages: Vec<_> = all["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|target| target["package"].as_str().unwrap())
        .collect();
    assert_eq!(packages, ["engine", "editor", "tools", "viewer"]);
    for (package, expected) in [("tools", 11), ("viewer", 13)] {
        let output = fixture.0.join(format!(
            ".output/release/{package}{}",
            env::consts::EXE_SUFFIX
        ));
        assert_eq!(
            Command::new(output).status().unwrap().code(),
            Some(expected)
        );
    }

    fixture.write(
        "engine/src/lib.hue",
        r#"
ffi export fn project_engine_version() -> i32 { 12 }
pub fn version() -> i32 ens: [result == 12] { 12 }
"#,
    );
    let exit = command(&["run", "editor"]);
    assert_eq!(
        exit.status.code(),
        Some(12),
        "{}\n{}",
        String::from_utf8_lossy(&exit.stdout),
        String::from_utf8_lossy(&exit.stderr)
    );

    let manifest = fs::read_to_string(fixture.0.join("hue.toml")).unwrap();
    fixture.write(
        "hue.toml",
        &manifest.replace("[build]", "target_dir = \"output\"\n\n[build]"),
    );
    let cached = fs::read(cache.join("proofs-v1.json")).unwrap();
    let clean = json_output(
        command(&["build", "editor", "--clean", "--json"]),
        true,
    );
    assert_eq!(clean["verification_cache"]["mode"], "clean");
    assert!(
        fixture
            .0
            .join(format!("output/release/editor{}", env::consts::EXE_SUFFIX))
            .is_file()
    );
    assert!(!fixture.0.join("output/cache/editor.proof").exists());
    assert_eq!(fs::read(cache.join("proofs-v1.json")).unwrap(), cached);
}

#[test]
#[ignore = "requires a packaged Windows Hue CLI or native Linux toolchain"]
fn standalone_executable_defaults_to_source_relative_output() {
    let fixture = Fixture::new();
    let compiler = native_compiler();
    fixture.write("single file/demo.hue", "fn main() -> i32 { 37 }");
    fixture.write("manifestless/src/main.hue", "fn main() -> i32 { 41 }");
    let file = fixture.0.join("single file/demo.hue");
    let file = file.to_str().unwrap();
    let run = fixture.command_with(&compiler, &["run", file]);
    assert_eq!(run.status.code(), Some(37), "{run:?}");
    assert!(
        fixture
            .0
            .join(format!(
                "single file/.output/dev/demo{}",
                env::consts::EXE_SUFFIX
            ))
            .is_file()
    );
    assert!(!fixture.0.join(".output").exists());

    let run = fixture.command_with(&compiler, &["run", "manifestless", "--release"]);
    assert_eq!(run.status.code(), Some(41), "{run:?}");
    assert!(
        fixture
            .0
            .join(format!(
                "manifestless/.output/release/main{}",
                env::consts::EXE_SUFFIX
            ))
            .is_file()
    );
    assert!(!fixture.0.join("manifestless/src/.output").exists());

    let custom = format!("custom{}", env::consts::EXE_SUFFIX);
    let run = fixture.command_with(&compiler, &["run", file, "--out", &custom]);
    assert_eq!(run.status.code(), Some(37), "{run:?}");
    assert!(fixture.0.join(custom).is_file());
}

#[test]
fn embedded_preset_sets_freestanding_environment_and_checks_inline_storage() {
    let fixture = Fixture::new();
    fixture.write(
        "hue.toml",
        "name = \"firmware\"\n[build]\npreset = \"embedded\"",
    );
    fixture.write(
        "src/main.hue",
        "fn main() -> i32 { let bytes = [1, 2, 3]; bytes[0] - 1 }",
    );
    fixture.json(&["check", "--json"], true);
    fixture.write("src/main.hue", "#[target(hosted)] fn main() {}");
    let json = fixture.json(&["check", "--json"], false);
    assert!(
        json.to_string()
            .contains("conflicts with the build environment"),
        "{json}"
    );
}

#[test]
fn heap_forbid_follows_reached_calls_into_dependencies() {
    let fixture = Fixture::new();
    fixture.write(
        "hue.toml",
        "name = \"app\"\n[build]\nheap = \"forbid\"\n[dependencies]\nlib = \"lib\"",
    );
    fixture.write("lib/hue.toml", "name = \"lib\"");
    fixture.write(
        "lib/src/lib.hue",
        "pub @fn work() { let _value = try_alloc@(42); }",
    );
    fixture.write("src/main.hue", "@fn main() { lib::lib::work@(); }");
    let json = fixture.json(&["check", "--json"], false);
    let message = json.to_string();
    assert!(
        message.contains("HUE-PKG002") && message.contains("calls") && message.contains("work"),
        "{json}"
    );
    fixture.write("src/main.hue", "fn main() { }");
    fixture.json(&["check", "--json"], true);
}

#[test]
fn heap_allow_and_freestanding_are_independent_manifest_options() {
    let fixture = Fixture::new();
    fixture.write("hue.toml", "name = \"app\"\n[build]\npreset = \"embedded\"\nenvironment = \"hosted\"\nheap = \"allow\"");
    fixture.write(
        "src/main.hue",
        "@fn main() { let _value = try_alloc@(42); }",
    );
    fixture.json(&["check", "--json"], true);
}
