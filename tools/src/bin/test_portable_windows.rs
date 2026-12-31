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
    /// Run just the native crypto and dead-code smoke test.
    #[arg(long)]
    crypto_only: bool,
    /// Run only the bundled Linux cross-target test (does not need WSL).
    #[arg(long)]
    linux_only: bool,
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
    fn linux(&self) -> Result<()> {
        let project = self.work.join("linux-project");
        fs::create_dir(&project)?;
        fs::write(
            project.join("hue.toml"),
            "name = \"linux_smoke\"\nversion = \"0.1.0\"\n",
        )?;
        fs::write(
            project.join("bridge.c"),
            "#include <stdint.h>\nextern int32_t hue_value(void);\nint32_t c_double(int32_t v) { return v * 2; }\nint32_t c_call_hue(void) { return hue_value(); }\n",
        )?;
        fs::write(
            project.join("main.hue"),
            r#"use std::io::printing::{println};
use C "bridge.c";
trusted ffi fn c_double(value: i32) -> i32 effects: [];
trusted ffi fn c_call_hue() -> i32 effects: [];
ffi export fn hue_value() -> i32 { 17 }
#[target(Linux)] fn os_code() -> i32 { 1 }
#[target(Windows)] fn os_code() -> i32 { 2 }
#[target(MacOS)] fn os_code() -> i32 { 3 }
fn main() -> i32 {
    let actual = c_double(21);
    let roundtrip = c_call_hue();
    if os_code()!=1 || actual!=42 || roundtrip!=17 { return 1; }
    #println["Hue Linux: {} / {}", actual, roundtrip]
}
"#,
        )?;
        let out = self.work.join("linux-smoke");
        self.build(
            &project,
            &out,
            &["--target".as_ref(), "linux-x64".as_ref()],
            0,
        )?;
        let elf = fs::read(&out)?;
        if elf.len() < 64 || elf[..6] != *b"\x7fELF\x02\x01" || elf[18..20] != [62, 0] {
            return Err("Linux output was not an ELF64 x86-64 executable".into());
        }
        let offset = u64::from_le_bytes(elf[32..40].try_into()?) as usize;
        let entry_size = u16::from_le_bytes(elf[54..56].try_into()?) as usize;
        let count = u16::from_le_bytes(elf[56..58].try_into()?) as usize;
        if entry_size < 56
            || count == 0
            || offset
                .checked_add(entry_size.checked_mul(count).ok_or("ELF overflow")?)
                .is_none_or(|end| end > elf.len())
        {
            return Err("invalid ELF program headers".into());
        }
        for i in 0..count {
            let at = offset + i * entry_size;
            if u32::from_le_bytes(elf[at..at + 4].try_into()?) == 3 {
                return Err("Linux output unexpectedly requires a dynamic interpreter".into());
            }
        }
        println!(
            "Linux cross-target: genuine static x86-64 ELF, using only bundled Clang and sysroot"
        );
        Ok(())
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
        fs::write(dependency.join("lib.hue"), "pub use numbers::ANSWER;\n")?;
        fs::write(
            dependency.join("numbers.hue"),
            "pub const ANSWER: i32 = 42;\n",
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
        // Package-root imports now resolve public reexports; verify both spellings
        // really execute, then check a missing symbol still fails resolution.
        fs::write(&entry, "use values::ANSWER;\nfn main() -> i32 { if ANSWER == 42 { 0 } else { 1 } }\n")?;
        self.build(&project, &output, &["--locked".as_ref(), "--backend".as_ref(), "cranelift".as_ref()], 0)?;
        self.execute(&output)?;
        fs::write(&entry, "use values::DOES_NOT_EXIST;\nfn main() {}\n")?;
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
            return Err("Missing package export must reject with HUE-R004".into());
        }
        println!("modules: verified locked file-qualified and package-root reexport imports; missing export rejected");
        Ok(())
    }
    fn crypto(&self) -> Result<()> {
        let baseline = self.work.join("baseline.hue");
        let unused = self.work.join("unused_crypto.hue");
        let active = self.work.join("active_crypto.hue");
        fs::write(&baseline, "fn main()->i32 {0}\n")?;
        fs::write(&unused, "use std::crypto::{sha256,blake2b};fn main()->i32{0}\n")?;
        fs::write(&active, r#"use std::crypto::{sha256,blake2b};
@fn main()->i32{
    let msg:[u8;3]=[97,98,99];let z:u8=0;let mut b:[u8;32]=[z;32];
    let expected_sha:[u8;32]=[186,120,22,191,143,1,207,234,65,65,64,222,93,174,34,35,176,3,97,163,150,23,122,156,180,16,255,97,242,0,21,173];
    let expected_b:[u8;32]=[189,221,129,60,99,66,57,114,49,113,239,63,238,152,87,155,148,150,78,59,177,203,62,66,114,98,200,192,104,213,35,25];
    let s=sha256@(&msg);if s==None{return 1;}let a=s.inner();
    if !blake2b(&msg,&mut b){return 2;}
    for i in 0..32{if a[i]!=expected_sha[i]||b[i]!=expected_b[i]{return 3;}}
    0
}"#)?;
        for backend in ["c", "cranelift"] {
            let flags = ["--release".as_ref(), "--backend".as_ref(), backend.as_ref()];
            let base_exe = self.work.join(format!("crypto-base-{backend}.exe"));
            let unused_exe = self.work.join(format!("crypto-unused-{backend}.exe"));
            let active_exe = self.work.join(format!("crypto-active-{backend}.exe"));
            for (source, exe) in [(&baseline,&base_exe),(&unused,&unused_exe),(&active,&active_exe)] {
                self.build(source,exe,&flags,0)?;
                self.execute(exe)?;
            }
            let base = fs::read(&base_exe)?;
            let unused = fs::read(&unused_exe)?;
            let active = fs::read(&active_exe)?;
            let base_imports = pe_imports(&base)?;
            let unused_imports = pe_imports(&unused)?;
            let active_imports = pe_imports(&active)?;
            if base.len()!=unused.len() || base_imports!=unused_imports || unused_imports.contains("bcrypt.dll") || !active_imports.contains("bcrypt.dll") {
                return Err(format!("crypto isolation failed: {backend}, base={}B unused={}B base imports={base_imports:?} unused imports={unused_imports:?} active imports={active_imports:?}",base.len(),unused.len()).into());
            }
            println!("crypto {backend}: baseline and unused import {} bytes, known-answer CNG and portable C provider pass",base.len());
        }
        Ok(())
    }
    fn run(&self, alternate_linker: Option<PathBuf>) -> Result<()> {
        self.example("hello", &[])?;
        println!("quick start: built and ran the example shipped in the ZIP");
        self.modules()?;
        self.crypto()?;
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
    #[assert(result == 11)];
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
            .is_some_and(|s| s.contains("pub ffi @fn read_count("))
        {
            return Err("Portable bindgen did not produce the expected FFI declaration".into());
        }
        println!("bindgen: parsed a header with bundled platform headers");
        let std_dir = checked_std_dir(&self.install)?;
        fs::rename(std_dir.join("lib.hue"), std_dir.join("lib.test-missing"))?;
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
// Read only the Windows PE32+ import table; no external inspection tool needed.
fn pe_imports(bytes:&[u8])->Result<std::collections::BTreeSet<String>>{
    fn u16_at(b:&[u8],o:usize)->Option<u16>{Some(u16::from_le_bytes(b.get(o..o.checked_add(2)?)?.try_into().ok()?))}
    fn u32_at(b:&[u8],o:usize)->Option<u32>{Some(u32::from_le_bytes(b.get(o..o.checked_add(4)?)?.try_into().ok()?))}
    let pe=u32_at(bytes,0x3c).ok_or("PE header offset missing")? as usize;
    if bytes.get(pe..pe.checked_add(4).ok_or("PE offset overflow")?)!=Some(b"PE\0\0") {return Err("not PE".into());}
    let sections=u16_at(bytes,pe+6).ok_or("missing section count")? as usize;
    let optional_len=u16_at(bytes,pe+20).ok_or("missing optional header length")? as usize;
    let opt=pe+24;
    if optional_len<128 || u16_at(bytes,opt)!=Some(0x20b){return Err("not PE32+".into());}
    let rva=u32_at(bytes,opt+120).ok_or("missing import table RVA")?;
    let size=u32_at(bytes,opt+124).ok_or("missing import table size")? as usize;
    let mut result=std::collections::BTreeSet::new();
    if rva==0{return Ok(result);}
    let section_start=opt+optional_len;
    let file_offset=|r:u32|->Option<usize>{
        for i in 0..sections{
            let s=section_start.checked_add(i.checked_mul(40)?)?;
            let va=u32_at(bytes,s+12)?;
            let raw_len=u32_at(bytes,s+16)?;
            let raw=u32_at(bytes,s+20)?;
            if r>=va&&r-va<raw_len{return usize::try_from(raw.checked_add(r-va)?).ok();}
        }
        None
    };
    let start=file_offset(rva).ok_or("unmapped PE imports")?;
    for i in 0..(size/20){
        let desc=start.checked_add(i.checked_mul(20).ok_or("import offset overflow")?).ok_or("import offset overflow")?;
        let record=bytes.get(desc..desc+20).ok_or("truncated PE import descriptor")?;
        if record.iter().all(|&x|x==0){return Ok(result);}
        let name=file_offset(u32_at(bytes,desc+12).ok_or("missing import name")?).ok_or("unmapped import name")?;
        let rest=bytes.get(name..).ok_or("invalid import name")?;
        let len=rest.iter().position(|&x|x==0).ok_or("unterminated import name")?;
        result.insert(std::str::from_utf8(&rest[..len])?.to_ascii_lowercase());
    }
    Err("unterminated PE import table".into())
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
    let smoke = Smoke { install, work, settings };
    if args.linux_only {
        smoke.linux()
    } else if args.crypto_only {
        smoke.crypto()
    } else {
        smoke.linux()?;
        smoke.run(args.alternate_linker)
    }
}
