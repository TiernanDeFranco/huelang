use hue::{Session, Settings, ffi::bindgen::HeaderOptions};
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::SystemTime,
};

const HEADER: &str = r#"
#ifndef HUE_TEST_IMAGE_H
#define HUE_TEST_IMAGE_H
#include <stdint.h>
#include <channel.h>

typedef Channel PixelValue;
struct AutoImage { PixelValue words[2]; };
enum { IMAGE_LIMIT = 255 };

uint32_t clamp_u32(uint32_t value, uint32_t lo, uint32_t hi);
uint32_t image_bias(void);
typedef void (*ImageCallback)(uint32_t value);
void register_callback(ImageCallback callback);
typedef void (*ImagePointerCallback)(uint32_t *value);
void register_pointer_callback(ImagePointerCallback callback);
#endif
"#;

const CONFIG: &str = r#"
[#c_include: { "config" }]
[#c_define: { "USE_WIDE=1" }]
use C "vendor/image.h";
"#;

const CHANNEL_HEADER: &str = r#"#if USE_WIDE
typedef uint32_t Channel;
#else
typedef uint16_t Channel;
#endif
#define IMAGE_TEST_BIAS 1
"#;

const HUE_PROJECT: &str = r#"
use C "vendor/./image.h";
use C "vendor/math.c";
use C "vendor/bias.c";

use extra;

trusted ffi fn clamp_u32(value: u32, lo: u32, hi: u32) -> u32
    req: [lo <= hi]
    ens: [result >= lo, result <= hi]
    effects: [];

fn opacity(value: u32) -> u32
    ens: [result <= 255]
{
    return clamp_u32(value, 0, 255);
}

fn main() -> i32 {
    let value: PixelValue = opacity(4096);
    let image = AutoImage { words: [1, value] };
    let measured = trusted C(image) -> u32 effects: [] {
        return image.words[1] + image_bias();
    };
    if measured == 256 && IMAGE_LIMIT == 255 { 0 } else { 1 }
}
"#;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let timestamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "hue-c-headers-{}-{timestamp}-{serial}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        let fixture = Self(path);
        fixture.write("vendor/image.h", HEADER);
        fixture.write(
            "extra.hue",
            "use C \"vendor/image.h\"; use C \"vendor/math.c\";",
        );
        fixture.write("config/channel.h", CHANNEL_HEADER);
        fixture.write(
            "vendor/math.c",
            "#include \"image.h\"\nuint32_t clamp_u32(uint32_t x, uint32_t lo, uint32_t hi) {\n    return x < lo ? lo : x > hi ? hi : x;\n}\n",
        );
        fixture.write(
            "vendor/bias.c",
            "#include \"image.h\"\nuint32_t image_bias(void) { return IMAGE_TEST_BIAS; }\n",
        );
        fixture
    }

    fn write(&self, relative: &str, source: &str) {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }

    fn check(&self, cli: &Path, flags: &[&str]) -> (Output, Value) {
        let output = Command::new(cli)
            .current_dir(&self.0)
            .args(flags)
            .arg("--json")
            .output()
            .unwrap();
        let json = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "{error}\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output, json)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn native_cli() -> PathBuf {
    #[cfg(windows)]
    let cli = env::var_os("HUE_TEST_PORTABLE_CLI")
        .expect("set HUE_TEST_PORTABLE_CLI to the packaged Windows hue.exe");
    #[cfg(not(windows))]
    let cli =
        env::var_os("HUE_TEST_PORTABLE_CLI").unwrap_or_else(|| env!("CARGO_BIN_EXE_hue").into());
    fs::canonicalize(PathBuf::from(cli)).unwrap()
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang and a host C compiler"]
fn headers_supply_types_constants_and_contract_checked_symbols_to_native_programs() {
    let cli = native_cli();
    let fixture = Fixture::new();
    fixture.write("main.hue", &format!("{CONFIG}{HUE_PROJECT}"));

    let (output, report) = fixture.check(&cli, &["verify", "main.hue"]);
    assert!(output.status.success(), "{report:#}");
    assert_eq!(report["status"], "CONDITIONAL");
    let bindings = report["c_bindings"].as_array().unwrap();
    let root_bindings = bindings
        .iter()
        .filter(|binding| binding["module"] == "pkg::main");
    assert!(
        root_bindings
            .clone()
            .any(|binding| binding["name"] == "AutoImage"),
        "{bindings:#?}"
    );
    assert!(
        root_bindings
            .clone()
            .any(|binding| binding["name"] == "PixelValue"),
        "{bindings:#?}"
    );
    assert!(
        root_bindings
            .clone()
            .any(|binding| binding["name"] == "IMAGE_LIMIT"),
        "{bindings:#?}"
    );
    assert!(
        root_bindings.clone().any(|binding| {
            binding["name"] == "ImageCallback"
                && binding["kind"] == "type_alias"
                && binding["declaration"] == "fn(u32)"
        }),
        "{bindings:#?}"
    );
    assert!(
        root_bindings.clone().any(|binding| {
            binding["name"] == "register_callback"
                && binding["declaration"] == "export ffi @fn register_callback(arg0: fn(u32));\n"
        }),
        "{bindings:#?}"
    );
    assert!(
        root_bindings.clone().any(|binding| {
            binding["name"] == "register_pointer_callback"
                && binding["declaration"]
                    == "export ffi @fn register_pointer_callback(arg0: fn(^mut u32));\n"
        }),
        "{bindings:#?}"
    );
    let opacity = report["verification"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["function"] == "pkg::main::opacity")
        .unwrap();
    assert_eq!(
        opacity["conditional_ensures"],
        serde_json::json!(["result <= 255"])
    );
    let root_c = report["c_modules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|module| module["module"] == "pkg::main")
        .unwrap();
    assert_eq!(root_c["headers"].as_array().unwrap().len(), 1);

    let (output, denied) = fixture.check(
        &cli,
        &[
            "build",
            "main.hue",
            "--out",
            "app.exe",
            "--allow-c-interface",
            "pkg::main::image_bias",
        ],
    );
    assert_eq!(output.status.code(), Some(1), "{denied:#}");
    assert!(
        denied["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                diagnostic["code"] == "HUE-B007"
                    && diagnostic.to_string().contains("pkg::main::clamp_u32")
            }),
        "{denied:#}"
    );

    let mut build = vec![
        "build",
        "main.hue",
        "--out",
        "app.exe",
        "--allow-c-interface",
        "pkg::main::clamp_u32",
    ];
    if cfg!(windows) {
        build.push("--c-cache");
    }
    let (output, built) = fixture.check(&cli, &build);
    assert!(output.status.success(), "{built:#}");
    let units = built["native"]["c_units"].as_u64().unwrap();
    assert!((3..=4).contains(&units), "{built:#}");
    let output = Command::new(fixture.0.join("app.exe")).status().unwrap();
    assert_eq!(output.code(), Some(0));

    if cfg!(windows) {
        let (output, report) = fixture.check(&cli, &build);
        assert!(output.status.success(), "{report:#}");
        assert_eq!(report["native"]["c_cache_hits"], units);
    }
    fixture.write(
        "config/channel.h",
        &CHANNEL_HEADER.replace("IMAGE_TEST_BIAS 1", "IMAGE_TEST_BIAS 2"),
    );
    let (output, report) = fixture.check(&cli, &build);
    assert!(output.status.success(), "{report:#}");
    if cfg!(windows) {
        assert_eq!(report["native"]["c_cache_hits"], units - 1);
    }
    let output = Command::new(fixture.0.join("app.exe")).status().unwrap();
    assert_eq!(output.code(), Some(1));
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang"]
fn a_changed_header_constant_invalidates_only_proofs_that_use_it() {
    let fixture = Fixture::new();
    fixture.write("bounds.h", "enum { MAX_WIDTH = 7 };\n");
    fixture.write(
        "main.hue",
        r#"
        use C "bounds.h";
        fn observed() -> i32 {
            #assert MAX_WIDTH == 7;
            MAX_WIDTH
        }
        fn unrelated(input: i32) -> i32 { input }
    "#,
    );
    let entry = fixture.0.join("main.hue");
    let clang = if cfg!(windows) {
        Some(
            native_cli()
                .parent()
                .unwrap()
                .join("libexec/llvm-mingw/bin/clang.exe"),
        )
    } else {
        None
    };
    let options = HeaderOptions {
        clang,
        ..HeaderOptions::default()
    };
    let settings = Settings::default();
    let mut session = Session::default();
    session.set_c_header_options(options.clone());
    session.explain_cache(true);
    let initial = session.check(&entry, settings);
    assert!(initial.diagnostics.is_empty(), "{:#?}", initial.diagnostics);
    let observed = initial
        .project
        .lookup_function(0, &["observed".into()])
        .unwrap();
    let unrelated = initial
        .project
        .lookup_function(0, &["unrelated".into()])
        .unwrap();
    let warm = session.check(&entry, settings);
    assert!(warm.diagnostics.is_empty(), "{:#?}", warm.diagnostics);
    assert_eq!(warm.cache_decisions[observed], "memory_hit");
    assert_eq!(warm.cache_decisions[unrelated], "memory_hit");

    fixture.write("bounds.h", "enum { MAX_WIDTH = 8 };\n");
    let changed = session.check(&entry, settings);
    assert!(
        changed.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "HUE-M009" && diagnostic.status.as_deref() == Some("VIOLATION")
        }),
        "{:#?}",
        changed.diagnostics
    );
    assert!(!Arc::ptr_eq(
        &warm.functions[observed],
        &changed.functions[observed]
    ));
    assert!(Arc::ptr_eq(
        &warm.functions[unrelated],
        &changed.functions[unrelated]
    ));
    assert_eq!(changed.cache_decisions[unrelated], "memory_hit");

    let mut fresh = Session::one_shot();
    fresh.set_c_header_options(options);
    assert_eq!(
        changed.diagnostics,
        fresh.check(&entry, settings).diagnostics
    );
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang"]
fn header_prototypes_alone_cannot_authorize_calls_and_typed_redeclarations_must_match() {
    let cli = native_cli();
    let fixture = Fixture::new();
    fixture.write("main.hue", &format!("{CONFIG}\nfn main() {{}}"));
    let (output, report) = fixture.check(&cli, &["verify", "main.hue"]);
    assert!(output.status.success(), "{report:#}");
    let rows = report["verification"].as_array().unwrap();
    let untrusted = rows
        .iter()
        .find(|row| row["function"] == "pkg::main::clamp_u32")
        .unwrap();
    assert!(untrusted["foreign_declaration"]["trust"].is_null());

    fixture.write(
        "main.hue",
        &format!("{CONFIG}\n@fn main() {{ clamp_u32@(0, 0, 255); }}"),
    );
    let (output, report) = fixture.check(&cli, &["check", "main.hue"]);
    assert_eq!(output.status.code(), Some(1), "{report:#}");
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-F005"),
        "{report:#}"
    );

    let mismatched = HUE_PROJECT.replace("hi: u32) -> u32", "hi: u64) -> u32");
    fixture.write("main.hue", &format!("{CONFIG}{mismatched}"));
    let (output, report) = fixture.check(&cli, &["check", "main.hue"]);
    assert_eq!(output.status.code(), Some(1), "{report:#}");
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                diagnostic["code"]
                    .as_str()
                    .is_some_and(|code| code.starts_with("HUE-F"))
                    && diagnostic.to_string().contains("clamp_u32")
                    && diagnostic.to_string().contains("image.h")
            }),
        "{report:#}"
    );

    let rejected = HUE_PROJECT.replace("clamp_u32(value, 0, 255)", "clamp_u32(value, 255, 0)");
    fixture.write("main.hue", &format!("{CONFIG}{rejected}"));
    let (output, report) = fixture.check(&cli, &["verify", "main.hue"]);
    assert_eq!(output.status.code(), Some(1), "{report:#}");
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "HUE-M009"
                && diagnostic["status"] == "VIOLATION"),
        "{report:#}"
    );

    fixture.write("vendor/image.h", "int valid(void);\nint = 1;\n");
    fixture.write("main.hue", &format!("{CONFIG}\nfn main() {{}}"));
    let (output, report) = fixture.check(&cli, &["check", "main.hue"]);
    assert_eq!(output.status.code(), Some(1), "{report:#}");
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                diagnostic["code"] == "HUE-F009"
                    && diagnostic["location"]["line"] == 2
                    && diagnostic["location"]["path"]
                        .as_str()
                        .is_some_and(|path| path.ends_with("image.h"))
            }),
        "{report:#}"
    );
}
