use serde_json::Value;
use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = env::temp_dir().join(format!(
            "hue external {} {}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let p = Self(dir);
        p.write("hue.toml", "name = \"external\"\nentry = \"main.hue\"\n");
        p.write("main.hue", "fn main() -> i32 { 0 }\n");
        p
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.0.join(name), text).unwrap();
    }

    fn request(&self, cmd: &str, args: &[&str], success: bool) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&self.0)
            .arg(cmd)
            .args([".", "--json", "--target", "platform.toml"])
            .args(args)
            .env("MOCK_SDK", &self.0)
            .output()
            .unwrap();
        let response: Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e} {:?}", output));
        assert_eq!(output.status.success(), success, "{response}");
        response
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const TARGET: &str = r#"
format = 1
name = "mock"
arch = "x86_64"
abi = "sysv64"
data_layout = "lp64-le"
os = "linux"
environment = "hosted"
backend = "c"
capabilities = []
entry = "hue"

[toolchain]
cc = "gcc"
linker = "gcc"
"#;

#[test]
fn reject_inconsistent_layout_tool_flags_or_language_before_spawning() {
    let p = Project::new();
    for (input, reason) in [
        (TARGET.replace("lp64-le", "llp64-le"), "data_layout"),
        (TARGET.replace("x86_64", "arm64"), "arch"),
        (
            TARGET.replace("backend = \"c\"", "backend = \"cranelift\""),
            "backend",
        ),
        (format!("{TARGET}\ncflags = [\"-mabi=ms\"]"), "ABI override"),
        (
            format!("{TARGET}\nheader_target = \"x86_64-w64-windows-gnu\""),
            "incompatible",
        ),
        (format!("{TARGET}\nsources = [\"unsupported.cpp\"]"), "cxx"),
        (format!("{TARGET}\nunknown = true"), "unknown field"),
    ] {
        p.write("platform.toml", &input);
        let response = p.request("verify", &[], false);
        assert!(
            response["diagnostics"][0]["message"]
                .as_str()
                .unwrap()
                .contains(reason),
            "{response}"
        );
    }
}

#[test]
fn target_abi_and_capabilities_are_checked_even_without_a_native_compiler() {
    let p = Project::new();
    p.write("platform.toml", &TARGET.replace("gcc", "no-such-compiler"));
    p.write("main.hue", "#[c_abi(win64)]\nfn main() {}");
    let mismatch = p.request("verify", &[], false);
    assert!(
        mismatch["diagnostics"].to_string().contains("sysv64"),
        "{mismatch}"
    );
    p.write("main.hue", "use std::io::read_u8;\nfn main() {}");
    let denied = p.request("verify", &[], false);
    assert!(
        denied["diagnostics"].to_string().contains("unavailable"),
        "{denied}"
    );
    p.write("main.hue", "fn main() {}");
    let ok = p.request("verify", &["--audit"], true);
    assert_eq!(ok["audit"]["target"]["abi"], "sysv64");
    assert_eq!(ok["audit"]["target"]["source_os"], "linux");
}

#[test]
fn stale_contract_cannot_silently_authorize_a_missing_binding() {
    let p = Project::new();
    p.write("platform.toml", TARGET);
    p.write(
        "hue.toml",
        "name = \"external\"\n[build.c_contracts]\nremoved = \"effects: []\"\n",
    );
    let report = p.request("verify", &[], false);
    assert!(
        report["diagnostics"].to_string().contains("removed"),
        "{report}"
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "requires a GNU C driver, ar and objcopy on PATH"]
fn links_sdk_archive_and_prebuilt_startup_and_runs_only_selected_local_steps() {
    let p = Project::new();
    let target = if cfg!(windows) {
        TARGET
            .replace("sysv64", "win64")
            .replace("lp64-le", "llp64-le")
            .replace("linux", "windows")
    } else {
        TARGET.into()
    };
    let target = target
        .replace("capabilities = []", "capabilities = [\"heap\"]")
        .replace(
            "entry = \"hue\"",
            "entry = \"vendor\"\nentry_symbol = \"game_main\"",
        );
    p.write(
        "platform.toml",
        &format!(
            r#"{target}
library_paths = ["${{MOCK_SDK}}"]
libraries = ["mock"]
startup = ["host.o"]
[[package]]
program = "objcopy"
args = ["{{artifact}}", "packaged.bin"]
[[deploy]]
program = "objcopy"
args = ["{{artifact}}", "local-copy.bin"]
"#
        ),
    );
    p.write("sdk.c", "int sdk(void) { return 29; }");
    p.write(
        "host.c",
        "int game_main(void); int main(void) { return game_main(); }",
    );
    p.write(
        "main.hue",
        "trusted ffi fn sdk() -> i32 effects: [];\nffi export fn game_main() -> i32 { sdk() }",
    );
    for (program, args) in [
        ("gcc", &["-c", "sdk.c", "host.c"][..]),
        ("ar", &["rcs", "libmock.a", "sdk.o"][..]),
    ] {
        let output = Command::new(program)
            .current_dir(&p.0)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let build = p.request("build", &["--out", "app.exe"], true);
    assert_eq!(build["native"]["instrument_trust"], false);
    assert_eq!(
        Command::new(p.0.join("app.exe")).status().unwrap().code(),
        Some(29)
    );
    assert!(!p.0.join("packaged.bin").exists());
    assert!(!p.0.join("local-copy.bin").exists());
    p.request("build", &["--out", "app.exe", "--package-target"], true);
    assert!(p.0.join("packaged.bin").is_file());
    assert!(!p.0.join("local-copy.bin").exists());
    p.request("build", &["--out", "app.exe", "--deploy"], true);
    assert!(p.0.join("local-copy.bin").is_file());
    p.write("host.o", "bad object");
    let failure = p.request("build", &["--out", "app.exe"], false);
    assert!(
        failure["diagnostics"]
            .to_string()
            .contains("cannot parse artifact"),
        "{failure}"
    );
    assert_eq!(
        Command::new(p.0.join("app.exe")).status().unwrap().code(),
        Some(29)
    );
}

#[test]
fn named_targets_select_only_the_explicit_profile_and_resolve_relative_to_manifest() {
    let p = Project::new();
    p.write("hue.toml", "name = \"external\"\nentry = \"main.hue\"\n[targets]\nmock = \"platform.toml\"\nmissing = \"no-sdk.toml\"\n");
    p.write("platform.toml", &TARGET.replace("gcc", "no-such-compiler"));
    // A same-named CWD file must not shadow a declared target alias.
    p.write("mock", "this is not a target");
    fs::create_dir(p.0.join("nested")).unwrap();
    let run = |cwd: PathBuf, args: &[&str], success: bool| {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(cwd)
            .arg("verify")
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        let report: Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"));
        assert_eq!(output.status.success(), success, "{report}");
        report
    };
    for (cwd, args) in [
        (p.0.clone(), vec![".", "--target", "mock", "--audit"]),
        (p.0.join("nested"), vec!["--target", "mock", "--audit"]),
        (
            p.0.join("nested"),
            vec!["external", "--target", "mock", "--audit"],
        ),
        (
            p.0.clone(),
            vec![".", "--target", "./platform.toml", "--audit"],
        ),
    ] {
        assert_eq!(run(cwd, &args, true)["audit"]["target"]["abi"], "sysv64");
    }
    let unknown = run(p.0.clone(), &[".", "--target", "unknown"], false);
    assert!(
        unknown["diagnostics"]
            .to_string()
            .contains("declared targets: missing, mock")
    );
    let missing = run(p.0.clone(), &[".", "--target", "missing"], false);
    assert_eq!(missing["diagnostics"][0]["code"], "HUE-TARGET001");
    p.write(
        "platform.toml",
        &TARGET.replace("name = \"mock\"", "name = \"another\""),
    );
    let mismatch = run(p.0.clone(), &[".", "--target", "mock"], false);
    assert!(
        mismatch["diagnostics"]
            .to_string()
            .contains("must match manifest name")
    );
    assert_eq!(run(p.0.clone(), &["."], true)["status"], "VERIFIED");
}

#[test]
fn named_target_configs_are_protected_and_aliases_are_validated() {
    let p = Project::new();
    p.write("hue.toml", "name = \"external\"\nentry = \"main.hue\"\n[targets]\nmock = \"platform.toml\"\nother = \"other.toml\"\n");
    p.write("platform.toml", TARGET);
    p.write("other.toml", "untouched target config");
    let rejected = p.request("build", &["--out", "other.toml"], false);
    assert!(
        rejected["diagnostics"]
            .to_string()
            .contains("separate from package configuration")
    );
    assert_eq!(
        fs::read_to_string(p.0.join("other.toml")).unwrap(),
        "untouched target config"
    );
    for entry in [
        "\"bad/name\" = \"other.toml\"",
        "\"../escape\" = \"other.toml\"",
        "bad = \"other.c\"",
        "bad = \"/absolute.toml\"",
    ] {
        p.write(
            "hue.toml",
            &format!("name = \"external\"\n[targets]\n{entry}\n"),
        );
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&p.0)
            .args(["verify", ".", "--json"])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{entry}: {output:?}");
    }
}
fn platform_fixture() -> Project {
    let p = Project::new();
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/portable_platform");
    for file in fs::read_dir(example).unwrap() {
        let file = file.unwrap().path();
        if matches!(
            file.extension().and_then(|x| x.to_str()),
            Some("hue" | "toml")
        ) {
            fs::copy(&file, p.0.join(file.file_name().unwrap())).unwrap();
        }
    }
    p
}

#[test]
fn platform_stubs_verify_distinct_typed_handles_and_raw_device_apis() {
    let p = platform_fixture();
    let verify = |name: &str, success: bool| {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&p.0)
            .args([
                "verify",
                ".",
                "--target",
                name,
                "--deny-trust",
                "--deny-unchecked",
                "--audit",
                "--json",
            ])
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.success(), success, "{report}");
        report
    };
    for os in ["windows", "linux"] {
        for adapter in ["desktop", "switch2", "xbox", "ps5"] {
            assert_eq!(
                verify(&format!("{adapter}-{os}-stub"), true)["status"],
                "VERIFIED"
            );
        }
    }
    p.write("main.hue", "use platform::keyboard_mouse;\nuse platform::TargetPlatform;\nuse protocol::Platform;\nuse platform::Window;\nfn main() -> i32 { let p = TargetPlatform {token:0}; let w: Window=Platform::<TargetPlatform>::create(p); let k=keyboard_mouse(w); if k.space {0} else {1} }");
    assert_eq!(verify("desktop-windows-stub", true)["status"], "VERIFIED");
    for adapter in ["switch2", "xbox", "ps5"] {
        assert!(
            verify(&format!("{adapter}-windows-stub"), false)["diagnostics"]
                .to_string()
                .contains("keyboard_mouse")
        );
    }
    // Even equal-size records cannot impersonate a nominal window handle.
    p.write("main.hue", "use platform::gamepad;\nstruct AlienWindow {handle:i32}\nfn main() { let alien = AlienWindow {handle:17}; let raw = gamepad(alien); }");
    let wrong = verify("desktop-windows-stub", false);
    assert!(
        wrong["diagnostics"].to_string().contains("AlienWindow"),
        "{wrong}"
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "requires host GCC or an explicitly supplied GNU-compatible driver"]
fn named_host_stubs_build_and_run_in_isolated_target_namespaces() {
    let p = platform_fixture();
    let os = if cfg!(windows) { "windows" } else { "linux" };
    let names: Vec<_> = ["desktop", "switch2", "xbox", "ps5"]
        .into_iter()
        .map(|name| format!("{name}-{os}-stub"))
        .collect();
    // The fixture normally uses system GCC. A portable Hue installation
    // supplies Clang instead; keep the exact same target manifest otherwise.
    if let Ok(cc) = env::var("HUE_TEST_EXTERNAL_CC") {
        let driver = if cfg!(windows) {
            serde_json::json!([cc, "--target=x86_64-w64-windows-gnu"]).to_string()
        } else {
            serde_json::json!([cc]).to_string()
        };
        for name in &names {
            let path = p.0.join(format!("{name}.toml"));
            let source = fs::read_to_string(&path)
                .unwrap()
                .replace("cc = \"gcc\"", &format!("cc = {driver}"))
                .replace("linker = \"gcc\"", &format!("linker = {driver}"));
            fs::write(path, source).unwrap();
        }
    }
    let processes: Vec<_> = names
        .iter()
        .map(|name| {
            Command::new(env!("CARGO_BIN_EXE_hue"))
                .current_dir(&p.0)
                .args(["build", ".", "--target", name, "--json"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for (name, child) in names.iter().zip(processes) {
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{name}: {output:?}");
        let exe =
            p.0.join(".output")
                .join(name)
                .join("dev")
                .join(format!("portable_platform{}", env::consts::EXE_SUFFIX));
        assert_eq!(Command::new(exe).status().unwrap().code(), Some(0));
    }
}

#[test]
fn aapcs64_external_profile_requires_compatible_architecture_layout_and_parser() {
    let p = Project::new();
    let arm = TARGET
        .replace("x86_64", "aarch64")
        .replace("sysv64", "aapcs64");
    p.write("platform.toml", &arm);
    p.write("main.hue", "#[c_abi(aapcs64)]\nfn main()->i32{0}");
    let result = p.request("verify", &["--audit"], true);
    assert_eq!(result["audit"]["target"]["abi"], "aapcs64");
    assert_eq!(result["audit"]["target"]["external"]["arch"], "aarch64");
    for input in [
        arm.replace("aarch64", "x86_64"),
        arm.replace("lp64-le", "llp64-le"),
        format!("{arm}\nheader_target = \"x86_64-unknown-linux-gnu\""),
        format!("{arm}\nheader_target = \"aarch64-apple-darwin\""),
    ] {
        p.write("platform.toml", &input);
        assert_eq!(
            p.request("verify", &[], false)["diagnostics"][0]["code"],
            "HUE-TARGET001"
        );
    }
    let out = Command::new(env!("CARGO_BIN_EXE_hue"))
        .current_dir(&p.0)
        .args(["verify", ".", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("explicit AArch64 external C target"));
}

#[test]
#[ignore = "requires HUE_ARM64_CLANG with AArch64 ELF and LLD support"]
fn aarch64_vendor_boundary_cross_compiles_and_rejects_wrong_architecture() {
    use object::{Architecture, BinaryFormat, Object, ObjectKind, ObjectSymbol};
    let p = Project::new();
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/aarch64_sdk");
    fs::create_dir(p.0.join("include")).unwrap();
    for file in [
        "hue.toml",
        "arm64.toml",
        "main.hue",
        "sdk.h",
        "sdk.c",
        "include/stdlib.h",
        "include/string.h",
    ] {
        fs::copy(example.join(file), p.0.join(file)).unwrap();
    }
    let run = |cmd: &str, options: &[&str], success: bool| {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&p.0)
            .arg(cmd)
            .args([".", "--target", "arm64-stub", "--json"])
            .args(options)
            .output()
            .unwrap();
        let report: Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"));
        assert_eq!(output.status.success(), success, "{report}");
        report
    };
    let audited = run("verify", &["--audit"], true);
    assert_eq!(audited["status"], "CONDITIONAL");
    assert!(audited["c_bindings"].to_string().contains("sdk_scalar"));
    for (profile, arg) in [("dev", &[][..]), ("release", &["--release"][..])] {
        let result = run("build", arg, true);
        assert_eq!(result["native"]["checked_objects"], 3);
        let path =
            p.0.join(".output/arm64-stub")
                .join(profile)
                .join("arm64_sdk_fixture");
        let bytes = fs::read(&path).unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(object.architecture(), Architecture::Aarch64);
        assert_eq!(object.format(), BinaryFormat::Elf);
        assert_eq!(object.kind(), ObjectKind::Executable);
        assert!(object.is_64() && object.is_little_endian());
        assert!(object.symbols().any(|s| s.name().ok() == Some("game_main")));
        assert!(
            object
                .symbols()
                .any(|s| s.name().ok() == Some("sdk_packet"))
        );
        let bridge = fs::read_to_string(
            path.with_file_name("arm64_sdk_fixture.hue")
                .join("hue_bridge.h"),
        )
        .unwrap();
        assert!(bridge.contains("AAPCS64") && bridge.contains("struct Packet"));
    }
    // The very same SDK startup and record ABI also work with an ordinary
    // application main and a compiler-selected SDK entry symbol.
    let manifest = fs::read_to_string(p.0.join("arm64.toml")).unwrap();
    let authored = fs::read_to_string(p.0.join("main.hue")).unwrap();
    let auto = manifest.replace("entry = \"vendor\"", "entry = \"vendor-main\"");
    p.write("arm64.toml", &auto);
    p.write("main.hue", &authored.replace("ffi export fn game_main()", "fn main()"));
    for (profile, args) in [("dev", &[][..]), ("release", &["--release"][..])] {
        let result = run("build", args, true);
        assert_eq!(result["native"]["exports"], serde_json::json!(["game_main"]));
        let path = p.0.join(".output/arm64-stub").join(profile).join("arm64_sdk_fixture");
        let data = fs::read(&path).unwrap();
        let image = object::File::parse(data.as_slice()).unwrap();
        assert_eq!(image.architecture(), Architecture::Aarch64);
        assert!(image.symbols().any(|s| s.name().ok() == Some("game_main")));
        let bridge = fs::read_to_string(path.with_file_name("arm64_sdk_fixture.hue").join("hue_bridge.h")).unwrap();
        assert!(bridge.contains("int32_t game_main(void) HUE_NOEXCEPT;"));
    }
    // An incompatible actual driver is rejected rather than relabelled ARM64.
    let manifest = auto;
    let wrong = manifest.replace("--target=aarch64-none-elf", "--target=x86_64-none-elf");
    p.write("arm64.toml", &wrong);
    let path = p.0.join(".output/arm64-stub/release/arm64_sdk_fixture");
    let original = fs::read(&path).unwrap();
    let rejected = run("build", &["--release"], false);
    assert!(
        rejected["diagnostics"].to_string().contains("architecture")
            || rejected["diagnostics"].to_string().contains("AArch64")
    );
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "requires matching GNU-style C and C++ drivers on PATH"]
fn sdk_supplied_startup_calls_ordinary_hue_main_without_authored_glue() {
    let p = Project::new();
    let target = if cfg!(windows) {
        TARGET.replace("sysv64", "win64").replace("lp64-le", "llp64-le").replace("linux", "windows")
    } else { TARGET.into() };
    let target = target.replace("capabilities = []", "capabilities = [\"heap\"]")
        .replace("entry = \"hue\"", "entry = \"vendor-main\"\nentry_symbol = \"sdk_game_main\"")
        .replace("linker = \"gcc\"", "linker = \"g++\"\ncxx = \"g++\"\nsources = [\"sdk_startup.cpp\"]");
    p.write("platform.toml", &target);
    // This is the mock vendor SDK (not a per-game C++ launcher). The generated
    // public bridge supplies the declaration it needs, including C linkage.
    p.write("sdk_startup.cpp", r#"
extern "C" int32_t sdk_value(int32_t n) noexcept { return n + 1; }
int main() { return sdk_game_main(); }
"#);
    p.write("main.hue", "trusted ffi fn sdk_value(n:i32)->i32 effects: [];\n@fn main()->i32 { let value = try_alloc@(28); if value == None { return 2; } let owner = value.inner(); sdk_value(*owner) }\n");
    for flags in [vec!["--out", "app.exe"], vec!["--out", "app.exe", "--release"]] {
        let report = p.request("build", &flags, true);
        assert_eq!(report["native"]["exports"], serde_json::json!(["sdk_game_main"]));
        assert_eq!(Command::new(p.0.join("app.exe")).status().unwrap().code(), Some(29));
        let header = fs::read_to_string(p.0.join("app.exe.hue/hue_bridge.h")).unwrap();
        assert!(header.contains("int32_t sdk_game_main(void) HUE_NOEXCEPT;"));
    }
    p.write("main.hue", "fn main() {}\n");
    // The SDK adapter still defines sdk_value but no longer imports it.
    p.request("build", &["--out", "unit.exe"], true);
    assert_eq!(Command::new(p.0.join("unit.exe")).status().unwrap().code(), Some(0));
    p.write("main.hue", "fn main(x:i32)->i32 {x}\n");
    let report = p.request("build", &["--out", "invalid.exe"], false);
    assert!(report["diagnostics"].to_string().contains("entry function"), "{report}");
    p.write("main.hue", "ffi export fn sdk_game_main()->i32 {0}\nfn main()->i32 {0}\n");
    let report = p.request("build", &["--out", "collision.exe"], false);
    assert!(report["diagnostics"].to_string().contains("conflicts"), "{report}");
    p.write("platform.toml", &target.replace("\"heap\"", "\"heap\", \"process\""));
    p.write("main.hue", "use std::process::arguments; fn main()->i32 {let mut status:i32=0; arguments::count(&mut status); status}\n");
    let report = p.request("build", &["--out", "args.exe"], false);
    assert!(report["diagnostics"].to_string().contains("no process argc/argv"), "{report}");
    p.write("main.hue", "fn main()->i32 {0}\n");
    for symbol in ["main", "hue_f0", "_start"] {
        p.write("platform.toml", &target.replace("sdk_game_main", symbol));
        let report = p.request("build", &["--out", "reserved.exe"], false);
        assert!(report["diagnostics"].to_string().contains("non-reserved"), "{report}");
    }
}

#[test]
fn sdk_link_template_rejects_missing_duplicate_and_unknown_placeholders(){
    let p=Project::new();
    for (value,reason) in [
        (r#"["{objects}"]"#,"missing SDK link placeholder {output}"),
        (r#"["{objects}","/OUT:{output}","{objects}"]"#,"duplicate SDK link placeholder {objects}"),
        (r#"["{objects}","/OUT:{output}","{unknown}"]"#,"invalid SDK link argument"),
        (r#"["x{objects}","/OUT:{output}"]"#,"must be a standalone argument"),
        (r#"["{objects}","/OUT:{output}{libraries}"]"#,"invalid SDK link argument"),
    ] {
        p.write("platform.toml",&format!("{TARGET}\nlink_arguments = {value}\n"));
        let r=p.request("verify",&[],false);assert!(r["diagnostics"].to_string().contains(reason),"{r}");
    }
    p.write("platform.toml", &format!("{TARGET}\nstartup = [\"sdk.o\"]\nlink_arguments = [\"{{objects}}\",\"{{output}}\"]\n"));
    let r=p.request("verify",&[],false);assert!(r["diagnostics"].to_string().contains("missing SDK link placeholder {startup}"),"{r}");
}

#[test]
#[cfg(all(windows,target_arch="x86_64"))]
#[ignore="requires HUE_SDK_LINKER and HUE_SDK_LIB_PATH pointing to MSVC link.exe and Windows SDK um/x64 libraries"]
fn sdk_link_template_uses_real_non_gnu_windows_linker(){
    let p=Project::new();
    p.write("main.hue","trusted ffi fn sdk_value(n:i32)->i32 effects: [];\nfn main()->i32{sdk_value(28)}\n");
    // Mock vendor startup object, with the real SDK import library and linker.
    p.write("sdk_start.c", "__declspec(dllimport) void __stdcall ExitProcess(unsigned long); int sdk_game_main(void); int sdk_value(int n){return n+1;} void sdk_start(void){ExitProcess((unsigned long)sdk_game_main());}");
    let o=Command::new("gcc").current_dir(&p.0).args(["-O2","-ffreestanding","-fno-stack-protector","-c","sdk_start.c","-o","sdk_start.obj"]).output().unwrap();
    assert!(o.status.success(),"{o:?}");
    p.write("platform.toml", r#"
format = 1
name = "mock-windows-sdk-link"
arch = "x86_64"
abi = "win64"
data_layout = "llp64-le"
os = "windows"
environment = "hosted"
backend = "c"
capabilities = ["heap"]
entry = "vendor-main"
entry_symbol = "sdk_game_main"
[toolchain]
cc = "gcc"
linker = "${HUE_SDK_LINKER}"
startup = ["sdk_start.obj"]
library_paths = ["${HUE_SDK_LIB_PATH}"]
libraries = ["kernel32"]
cflags = ["-ffreestanding", "-fno-stack-protector"]
ldflags = ["/NOLOGO", "/SUBSYSTEM:CONSOLE", "/MACHINE:X64", "/NODEFAULTLIB", "/ENTRY:sdk_start"]
link_arguments = ["{startup}", "{objects}", "/LIBPATH:{library_paths}", "{libraries}.lib", "/OUT:{output}"]
"#);
    for args in [vec!["--out","sdk.exe"],vec!["--out","sdk.exe","--release"]]{
        let r=p.request("build",&args,true);assert_eq!(r["native"]["exports"],serde_json::json!(["sdk_game_main"]));
        assert_eq!(Command::new(p.0.join("sdk.exe")).status().unwrap().code(),Some(29));
    }
    p.write("main.hue", "#[link(dynamic(\"missing\"))]\nfn main()->i32 {0}\n");
    let r=p.request("build", &["--out","unmapped.exe"], false);
    assert!(r["diagnostics"].to_string().contains("missing SDK link placeholder {dynamic_libraries}"),"{r}");
}

#[test]
fn explicit_target_can_check_generated_loose_sources_with_external_dependencies() {
    let p = Project::new();
    p.write("platform.toml", &TARGET.replace("gcc", "no-such-compiler"));
    p.write("library.hue", "pub fn value()->i32{19}");
    p.write("generated.hue", "use payload::value; fn main()->i32 {value()}");
    let run = |source:&str, success:bool| {
        p.write("generated.hue", source);
        let output=Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&p.0)
            .args(["verify","generated.hue","--target","./platform.toml","--extern","payload=library.hue","--audit","--json"])
            .output().unwrap();
        let value:Value=serde_json::from_slice(&output.stdout).unwrap_or_else(|e|panic!("{e}: {output:?}"));
        assert_eq!(output.status.success(),success,"{value}");
        value
    };
    let ok=run("use payload::value; fn main()->i32 {value()}",true);
    assert_eq!(ok["audit"]["target"]["abi"],"sysv64");
    assert!(run("use std::io::read_u8; fn main(){}",false)["diagnostics"].to_string().contains("unavailable"));
    let denied=run("@fn main()->i32{let value=try_filled_array@(4,u64(0));if value==None{return 0;}0}",false);
    assert!(denied["diagnostics"].to_string().contains("heap"),"{denied}");
    assert!(!run("#[target(freestanding)]\nfn main() {}",false)["diagnostics"].is_null());
    assert!(run("#[c_abi(win64)]\nfn main() {}",false)["diagnostics"].to_string().contains("sysv64"));
}

#[test]
fn virtual_data_stack_capability_is_explicit_and_windows_only() {
    let p=Project::new();
    let stack="fn main()->i32{let mut bytes:[u8]=data_stack(16777216); bytes.push(7);if bytes.len()!=1{return 1;}if bytes[0]!=7{return 2;}0}";
    p.write("main.hue",stack);
    let invalid=TARGET.replace("capabilities = []","capabilities = [\"virtual_data_stack\"]");
    p.write("platform.toml",&invalid);
    let error=p.request("verify",&[],false);
    assert!(error["diagnostics"].to_string().contains("virtual_data_stack"));
    if cfg!(all(windows,target_arch="x86_64")) {
        let windows=TARGET.replace("sysv64","win64").replace("lp64-le","llp64-le").replace("linux","windows");
        p.write("platform.toml",&windows);
        assert!(p.request("verify",&[],false)["diagnostics"].to_string().contains("capacity"));
        p.write("platform.toml",&windows.replace("capabilities = []","capabilities = [\"virtual_data_stack\"]"));
        p.request("verify",&[],true);
    }
}

#[test]
fn installed_target_is_relocatable_and_project_alias_has_priority() {
    let p = Project::new();
    let install = p.0.join("relocated hue distribution");
    let registry = install.join("libexec/targets");
    fs::create_dir_all(&registry).unwrap();
    let binary = install.join(if cfg!(windows) { "hue.exe" } else { "hue" });
    fs::copy(env!("CARGO_BIN_EXE_hue"), &binary).unwrap();
    fs::write(registry.join("mock.toml"), format!("{TARGET}\nsysroot = \"${{HUE_TARGET_DIR}}/sysroot\"")).unwrap();
    let invoke = |success: bool| {
        let result = Command::new(&binary).current_dir(&p.0)
            .args(["verify", ".", "--target", "mock", "--audit", "--json"])
            .output().unwrap();
        let parsed: Value = serde_json::from_slice(&result.stdout)
            .unwrap_or_else(|e| panic!("{e} {result:?}"));
        assert_eq!(result.status.success(), success, "{parsed}");
        parsed
    };
    assert_eq!(invoke(true)["audit"]["target"]["source_os"], "linux");
    // An explicitly declared project alias takes priority.
    p.write("hue.toml", "name = \"external\"\nentry = \"main.hue\"\n[targets]\nmock = \"missing.toml\"\n");
    assert!(invoke(false)["diagnostics"].to_string().contains("missing.toml"));
}

#[test]
fn pascal_case_named_provider_selects_exact_profile_and_rejects_case_collisions(){
    let p=Project::new();
    p.write("hue.toml","name=\"external\"\n[targets]\nMockTarget=\"platform.toml\"\nmissing=\"no-sdk.toml\"\n");
    p.write("platform.toml",&TARGET.replace("name = \"mock\"","name = \"MockTarget\"").replace("gcc","not-invoked"));
    p.write("main.hue",r#"
        provider Service{fn run()->i32;}
        #[target(MockTarget)] impl Service{fn run()->i32{42}}
        fn main()->i32{Service::run()}
    "#);
    let invoke=|args:&[&str],success:bool|{
        let output=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&p.0)
            .args(["verify",".","--json"]).args(args).output().unwrap();
        let report:Value=serde_json::from_slice(&output.stdout).unwrap_or_else(|e|panic!("{e}: {output:?}"));
        assert_eq!(output.status.success(),success,"{report}");report
    };
    assert_eq!(invoke(&["--target","MockTarget","--audit"],true)["audit"]["target"]["external"]["name"],"MockTarget");
    assert_eq!(invoke(&["--target","./platform.toml"],true)["status"],"VERIFIED");
    let wrong=invoke(&["--target","mocktarget"],false);
    assert!(wrong["diagnostics"].to_string().contains("exact declared name 'MockTarget'"),"{wrong}");
    p.write("platform.toml",&TARGET.replace("name = \"mock\"","name = \"mocktarget\""));
    let mismatch=invoke(&["--target","MockTarget"],false);
    assert!(mismatch["diagnostics"].to_string().contains("must match manifest name"),"{mismatch}");
    p.write("hue.toml","name=\"external\"\n[targets]\nMockTarget=\"platform.toml\"\nmocktarget=\"other.toml\"\n");
    for args in [vec![],vec!["--target","MockTarget"]] {
        let report=invoke(&args,false);
        assert!(report["diagnostics"].to_string().contains("differ only by case"),"{report}");
    }
}

#[test]
fn installed_target_registry_uses_exact_filename_and_case_collision_rules(){
    let p=Project::new();
    let install=p.0.join("relocated compiler exact target");
    let registry=install.join("libexec/targets");
    fs::create_dir_all(&registry).unwrap();
    let binary=install.join(if cfg!(windows){"hue.exe"}else{"hue"});
    fs::copy(env!("CARGO_BIN_EXE_hue"),&binary).unwrap();
    let profile=TARGET.replace("name = \"mock\"","name = \"MockTarget\"").replace("gcc","not-invoked");
    fs::write(registry.join("MockTarget.toml"),&profile).unwrap();
    let invoke=|name:&str,success:bool|{
        let output=Command::new(&binary).current_dir(&p.0)
            .args(["verify",".","--target",name,"--json"]).output().unwrap();
        let report:Value=serde_json::from_slice(&output.stdout).unwrap_or_else(|e|panic!("{e}: {output:?}"));
        assert_eq!(output.status.success(),success,"{report}");report
    };
    assert_eq!(invoke("MockTarget",true)["status"],"VERIFIED");
    let wrong=invoke("mocktarget",false);
    assert!(wrong["diagnostics"].to_string().contains("exact installed file 'MockTarget.toml'"),"{wrong}");
    let alternate=registry.join("mocktarget.toml");
    if !alternate.exists(){
        fs::write(alternate,profile.replace("MockTarget","mocktarget")).unwrap();
        let ambiguous=invoke("MockTarget",false);
        assert!(ambiguous["diagnostics"].to_string().contains("differ only by case"),"{ambiguous}");
    }
}
