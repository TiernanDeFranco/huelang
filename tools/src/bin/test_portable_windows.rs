//! Smoke-test the portable Hue ZIP with only Windows directories on PATH.
#[path = "../windows_release.rs"]
mod common;
use clap::Parser;
use common::*;
use serde_json::Value;
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

#[derive(Parser)]
#[command(about = "Extract and smoke-test the Hue Windows ZIP with a Windows-only PATH")]
struct Args {
    archive: PathBuf,
    #[arg(long)]
    alternate_linker: Option<PathBuf>,
}
struct Smoke {
    install: PathBuf,
    work: PathBuf,
    settings: Vec<(OsString, OsString)>,
}
impl Smoke {
    fn invoke<I, S>(&self, program: &Path, args: I, expected: i32) -> Result<Vec<u8>>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let output = run(
            Command::new(program)
                .args(args)
                .current_dir(&self.work)
                .env_clear()
                .envs(self.settings.iter().cloned()),
            expected,
            Duration::from_secs(60),
            None,
        )?;
        Ok(output.stdout)
    }
    fn hue(&self, args: &[&OsStr], expected: i32) -> Result<Vec<u8>> {
        self.invoke(&self.install.join("hue.exe"), args, expected)
    }
    fn build(
        &self,
        target: &Path,
        output: &Path,
        extra: &[&OsStr],
        expected: i32,
    ) -> Result<Vec<u8>> {
        let mut args = vec![
            "build".as_ref(),
            target.as_os_str(),
            "--out".as_ref(),
            output.as_os_str(),
        ];
        args.extend_from_slice(extra);
        self.hue(&args, expected)
    }
    fn execute(&self, output: &Path) -> Result<()> {
        self.invoke(output, std::iter::empty::<&OsStr>(), 0)?;
        Ok(())
    }
    fn example(&self, name: &str, args: &[&OsStr]) -> Result<()> {
        let output = self.work.join(format!("{name}.exe"));
        self.build(&self.install.join("examples").join(name), &output, args, 0)?;
        self.execute(&output)
    }
    fn modules(&self) -> Result<()> {
        let project = self.work.join("modules");
        let dependency = project.join("deps/values");
        let entry = project.join("src/cli/main.hue");
        fs::create_dir_all(entry.parent().unwrap())?;
        fs::create_dir_all(&dependency)?;
        fs::write(
            project.join("hue.toml"),
            r#"name = "modules"
version = "0.1.0"

[packages]
app = { path = ".", source_root = "src", entry = "src/cli/main.hue", deps = ["values"] }
values = "deps/values"
"#,
        )?;
        fs::write(dependency.join("lib.hue"), "export use numbers::ANSWER;\n")?;
        fs::write(
            dependency.join("numbers.hue"),
            "export const ANSWER: i32 = 42;\n",
        )?;
        fs::write(
            project.join("src/expectation.hue"),
            "pkg const EXPECTED: i32 = 42;\n",
        )?;
        fs::write(
            &entry,
            "use values::lib::ANSWER;\nuse pkg::expectation::EXPECTED;\nfn main() -> i32 { if ANSWER == EXPECTED { 0 } else { 1 } }\n",
        )?;
        self.hue(&["lock".as_ref(), project.as_os_str()], 0)?;
        let output = self.work.join("modules.exe");
        self.build(
            &project,
            &output,
            &[
                "--locked".as_ref(),
                "--backend".as_ref(),
                "cranelift".as_ref(),
            ],
            0,
        )?;
        self.execute(&output)?;
        fs::write(&entry, "use values::ANSWER;\nfn main() {}\n")?;
        let result = decode(&self.hue(
            &[
                "check".as_ref(),
                project.as_os_str(),
                "--locked".as_ref(),
                "--json".as_ref(),
            ],
            1,
        )?)?;
        if !diagnostic(&result, "HUE-R004", "") {
            return Err("Package imports must include their filesystem module path".into());
        }
        println!("modules: verified and ran a locked package with file-qualified imports");
        Ok(())
    }
    fn run(&self, alternate_linker: Option<PathBuf>) -> Result<()> {
        self.example("hello", &[])?;
        println!("quick start: built and ran the example shipped in the ZIP");
        self.modules()?;
        for name in ["file_io", "binary_io", "compression", "packed_animation"] {
            self.example(name, &["--backend".as_ref(), "cranelift".as_ref()])?;
        }
        println!(
            "asset I/O: shipped file, binary, compression and animation examples built and ran"
        );
        for name in ["ffi_round_trip", "ffi_windows"] {
            self.example(name, &["--backend".as_ref(), "cranelift".as_ref()])?;
        }
        println!("FFI: shipped C callback, Hue export and Windows DLL examples built and ran");

        let main = self.work.join("main.hue");
        fs::write(
            &main,
            r#"use std::array::get_i32;
fn main() -> i32 {
    let values = [7, 11, 19];
    let result = get_i32(&values, 1);
    #assert result == 11;
    if result == 11 { 0 } else { 1 }
}
"#,
        )?;
        self.hue(&["check".as_ref(), main.as_os_str()], 0)?;
        for profile in ["dev", "release"] {
            let output = self.work.join(format!("{profile}.exe"));
            let mut flags = vec!["--json".as_ref()];
            if profile == "release" {
                flags.push("--release".as_ref());
            }
            let result = decode(&self.build(&main, &output, &flags, 0)?)?;
            if result["native"]["toolchain"] != "bundled" {
                return Err("Portable build did not select the bundled toolchain".into());
            }
            self.execute(&output)?;
            println!(
                "{profile}: built and ran {}-byte executable",
                fs::metadata(output)?.len()
            );
        }
        let relocated = self.work.join("relocated tools");
        fs::create_dir(&relocated)?;
        let linker_path = relocated.join("ld.lld.exe");
        fs::copy(
            self.install.join("libexec/llvm-mingw/bin/ld.lld.exe"),
            &linker_path,
        )?;
        let output = self.work.join("alternate.exe");
        let mut linkers = vec![linker_path.strip_prefix(&self.work)?.to_owned()];
        if let Some(alternate) = alternate_linker {
            linkers.push(alternate.canonicalize()?);
        }
        for linker in linkers {
            let result = self.with_linker(&main, &output, &linker, 0)?;
            let expected = path_argument(&self.work, &linker).canonicalize()?;
            let actual = result["native"]["linker"]
                .as_str()
                .ok_or("Missing selected linker")?;
            if path_argument(&self.work, Path::new(actual)).canonicalize()? != expected {
                return Err(format!("Portable build did not select {}", expected.display()).into());
            }
            self.execute(&output)?;
            println!("linker override: built and ran via {}", linker.display());
        }
        let previous = fs::read(&output)?;
        let broken = relocated.join("broken-linker.exe");
        fs::write(&broken, b"not a Windows executable")?;
        let failed = self.with_linker(&main, &output, &broken, 1)?;
        if !diagnostic(&failed, "HUE-B006", "link") || previous != fs::read(&output)? {
            return Err(
                "A failing linker must report a link error and preserve the previous executable"
                    .into(),
            );
        }
        println!("link failure: preserved the previous executable");

        let scratch = self.work.join(".hue-native/run-1-1");
        fs::create_dir_all(&scratch)?;
        let threatened = scratch.join("program.exe");
        fs::copy(&linker_path, &threatened)?;
        let failed = self.with_linker(&main, &output, &threatened, 1)?;
        if !diagnostic(&failed, "HUE-B006", "workspace") || !threatened.is_file() {
            return Err(
                "The build must reject a linker in scratch before reclaiming that directory".into(),
            );
        }
        println!("linker isolation: rejected linker in scratch before cleanup");
        let header = self.work.join("sample.h");
        fs::write(
            &header,
            "#include <stddef.h>\nint read_count(size_t count);\n",
        )?;
        let bindings = decode(&self.hue(
            &["bindgen".as_ref(), header.as_os_str(), "--json".as_ref()],
            0,
        )?)?;
        if !bindings["source"]
            .as_str()
            .is_some_and(|s| s.contains("export ffi @fn read_count("))
        {
            return Err("Portable bindgen did not produce the expected FFI declaration".into());
        }
        println!("bindgen: parsed a header with bundled platform headers");
        fs::rename(
            self.install.join("std/src/lib.hue"),
            self.install.join("std/src/lib.test-missing"),
        )?;
        let failed =
            decode(&self.hue(&["check".as_ref(), main.as_os_str(), "--json".as_ref()], 1)?)?;
        if !diagnostic(&failed, "", "bundled standard library is missing") {
            return Err("Missing std did not produce an installation error".into());
        }
        println!("std: an incomplete package failed without taking std from the source tree");
        Ok(())
    }
    fn with_linker(&self, main: &Path, out: &Path, linker: &Path, expected: i32) -> Result<Value> {
        decode(&self.build(
            main,
            out,
            &["--json".as_ref(), "--linker".as_ref(), linker.as_os_str()],
            expected,
        )?)
    }
}
fn decode(bytes: &[u8]) -> Result<Value> {
    Ok(serde_json::from_slice(bytes)?)
}
fn diagnostic(result: &Value, code: &str, message: &str) -> bool {
    result["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|d| {
            (code.is_empty() || d["code"] == code)
                && d["message"].as_str().is_some_and(|s| s.contains(message))
        })
}
fn main() -> Result<()> {
    let args = Args::parse();
    windows_only()?;
    let sandbox = scratch(&env::temp_dir(), "Hue offline test ")?;
    let install = sandbox.path().join("portable Hue");
    let work = sandbox.path().join("user project");
    fs::create_dir(&work)?;
    extract_package(
        &mut zip::ZipArchive::new(File::open(args.archive)?)?,
        &install,
    )?;
    let mut settings = windows_env()?;
    let std_override = PathBuf::from(env::var_os("SystemRoot").ok_or("SystemRoot is not set")?)
        .join("missing-hue-std");
    settings.extend([
        ("HUE_CC".into(), "missing-tool.exe".into()),
        ("HUE_STD_PATH".into(), std_override.into_os_string()),
        (
            "CCC_OVERRIDE_OPTIONS".into(),
            "+--missing-compiler-option".into(),
        ),
    ]);
    Smoke {
        install,
        work,
        settings,
    }
    .run(args.alternate_linker)
}
