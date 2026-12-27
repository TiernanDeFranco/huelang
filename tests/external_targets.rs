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
    p.write("main.hue", "#c_abi[win64]\nfn main() {}");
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
