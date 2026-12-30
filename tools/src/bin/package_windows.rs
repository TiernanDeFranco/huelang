//! Build a relocatable, offline Windows x64 Hue distribution.
#[path = "../windows_release.rs"]
mod common;
use clap::Parser;
use common::*;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

const ARCHIVE: &str = "llvm-mingw-20261202-ucrt-x86_64";
const URL: &str = "https://github.com/mstorsjo/llvm-mingw/releases/download/20261202/llvm-mingw-20261202-ucrt-x86_64.zip";
const SHA256: &str = "89853ceeae5863c9e69b13576d0da910b586aff5b250a3a4c2951cd71b497158";
const TOOLS: &[&str] = &[
    "bin/clang.exe",
    "bin/clang-23.exe",
    "bin/ld.lld.exe",
    "bin/llvm-ar.exe",
    "bin/libLLVM-23.dll",
    "bin/libclang-cpp.dll",
    "bin/libc++.dll",
    "bin/libunwind.dll",
    "bin/mingw32-common.cfg",
    "bin/x86_64-w64-windows-gnu.cfg",
    "bin/x86_64-pc-windows-gnu.cfg",
    "LICENSE.TXT",
    "lib/clang/23/lib/windows/libclang_rt.builtins-x86_64.a",
];
#[derive(Parser)]
#[command(about = "Build a relocatable, offline Windows x64 Hue distribution")]
struct Args {
    #[arg(long)]
    archive: Option<PathBuf>,
    #[arg(long)]
    out: Option<PathBuf>,
    #[arg(long)]
    offline: bool,
}
fn verify(path: &Path) -> Result<()> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    if format!("{:x}", hash.finalize()) != SHA256 {
        return Err(format!("SHA-256 mismatch for {}; expected {SHA256}", path.display()).into());
    }
    Ok(())
}
fn get_archive(path: &Path, offline: bool) -> Result<()> {
    if path.is_file() {
        return verify(path);
    }
    if offline {
        return Err(format!(
            "Supply the pinned vendor archive at {} for an offline package build",
            path.display()
        )
        .into());
    }
    let scratch = scratch(
        path.parent().ok_or("archive path has no parent")?,
        "download-",
    )?;
    let stage = scratch.path().join("vendor.zip");
    println!("Fetching {URL}");
    let curl = PathBuf::from(std::env::var_os("SystemRoot").ok_or("SystemRoot is not set")?)
        .join("System32/curl.exe");
    let status = Command::new(curl)
        .args([
            "--disable",
            "--fail",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-time",
            "90",
            "--user-agent",
            "Hue distribution builder",
            "--output",
        ])
        .arg(&stage)
        .arg(URL)
        .status()?;
    if !status.success() {
        return Err(format!("vendor archive download failed: {status}").into());
    }
    verify(&stage)?;
    publish(&stage, path)
}
fn build_cli(root: &Path, offline: bool) -> Result<PathBuf> {
    let target_dir = root.join("target/portable-build");
    let target = "x86_64-pc-windows-msvc";
    let mut command = Command::new("cargo");
    command
        .current_dir(root)
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env("RUSTFLAGS", "-C target-feature=+crt-static");
    command
        .args([
            "build",
            "--release",
            "--locked",
            "--target",
            target,
            "--target-dir",
        ])
        .arg(&target_dir)
        .args(["--bin", "hue"]);
    if offline {
        command.arg("--offline");
    }
    let status = command.status()?;
    if !status.success() {
        return Err(format!("Cargo build failed with {status}").into());
    }
    Ok(target_dir.join(target).join("release/hue.exe"))
}
fn included(name: &str) -> bool {
    TOOLS.contains(&name)
        || (name.starts_with("include/") && !name.starts_with("include/c++/"))
        || [
            "lib/clang/23/include/",
            "x86_64-w64-mingw32/lib/",
            "x86_64-w64-mingw32/share/mingw32/",
            "share/licenses/",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}
fn zip_file(
    bundle: &mut ZipWriter<File>,
    path: &Path,
    name: &str,
    opt: SimpleFileOptions,
) -> Result<()> {
    bundle.start_file(name, opt)?;
    io::copy(&mut File::open(path)?, bundle)?;
    Ok(())
}
fn zip_package(root: &Path, destination: &Path, compiler: &Path, archive: &Path) -> Result<()> {
    let scratch = scratch(
        destination.parent().ok_or("package path has no parent")?,
        "publish-",
    )?;
    let stage = scratch.path().join("package.zip");
    let mut upstream = ZipArchive::new(File::open(archive)?)?;
    let mut bundle = ZipWriter::new(File::create_new(&stage)?);
    let opt = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(6));
    let mut found = HashSet::new();
    for index in 0..upstream.len() {
        let mut item = upstream.by_index(index)?;
        if item.is_dir() {
            continue;
        }
        let name = item.name();
        let relative = name
            .strip_prefix(ARCHIVE)
            .and_then(|r| r.strip_prefix('/'))
            .filter(|r| {
                !r.contains(['\\', ':']) && !r.split('/').any(|p| ["", ".", ".."].contains(&p))
            })
            .ok_or_else(|| format!("Unexpected member in vendor archive: {name}"))?
            .to_owned();
        if included(&relative) {
            if !found.insert(relative.to_ascii_lowercase()) {
                return Err(format!("Duplicate vendor member: {relative}").into());
            }
            bundle.start_file(format!("libexec/llvm-mingw/{relative}"), opt)?;
            io::copy(&mut item, &mut bundle)?;
        }
    }
    let missing: Vec<_> = TOOLS
        .iter()
        .filter(|name| !found.contains(&name.to_ascii_lowercase()))
        .collect();
    if !missing.is_empty() {
        return Err(format!("Bundled tool files missing: {missing:?}").into());
    }
    zip_file(&mut bundle, compiler, "hue.exe", opt)?;
    let metadata = Command::new(compiler)
        .args(["--version", "--json"])
        .output()?;
    if !metadata.status.success() {
        return Err("Cannot query the freshly built Hue compiler".into());
    }
    let mut manifest: serde_json::Value = serde_json::from_slice(&metadata.stdout)?;
    let (digest, sources) = std_bundle::snapshot(&root.join("std/src"))?;
    if manifest["std_sha256"] != digest {
        return Err("std changed after building the compiler. Rebuild the package.".into());
    }
    for (name, bytes) in sources {
        bundle.start_file(format!("std/{digest}/src/{name}"), opt)?;
        bundle.write_all(&bytes)?;
    }
    zip_file(
        &mut bundle,
        &root.join("examples/native/main.hue"),
        "examples/hello/main.hue",
        opt,
    )?;
    for name in [
        "file_io",
        "binary_io",
        "compression",
        "packed_animation",
        "ffi_round_trip",
        "ffi_windows",
    ] {
        for path in files(&root.join("examples").join(name))? {
            if ["hue", "md", "c", "h"]
                .contains(&path.extension().and_then(|s| s.to_str()).unwrap_or(""))
            {
                zip_file(&mut bundle, &path, &portable_entry(&path, root), opt)?;
            }
        }
    }
    bundle.start_file("README.txt", opt)?;
    bundle.write_all(
        br#"Hue for Windows x64

Extract the whole archive. Open PowerShell in the extracted directory.

    .\hue.exe build examples/hello --out hello.exe
    .\hello.exe

Use hue.exe from any directory by its full path, or put this folder on PATH.
Keep std and libexec beside hue.exe. This package works offline.
Hue selects the bundled linker. To choose another compatible LLD build,
pass --linker PATH to hue build.
The native toolchain's notices are in libexec/llvm-mingw/LICENSE.TXT.
"#,
    )?;
    bundle.start_file("hue-portable.json", opt)?;
    manifest["format"] = 2.into();
    manifest["host"] = "windows-x64".into();
    manifest["native_tools"] = serde_json::json!({"source": URL, "sha256": SHA256});
    serde_json::to_writer_pretty(&mut bundle, &manifest)?;
    bundle.write_all(b"\n")?;
    bundle.finish()?.sync_all()?;
    publish(&stage, destination)
}
fn main() -> Result<()> {
    let args = Args::parse();
    windows_only()?;
    let root = root();
    let archive = absolute(&args.archive.unwrap_or_else(|| {
        root.join("target/portable-input")
            .join(format!("{ARCHIVE}.zip"))
    }))?;
    let out = absolute(
        &args
            .out
            .unwrap_or_else(|| root.join("target/dist/hue-windows-x64.zip")),
    )?;
    if archive
        .as_os_str()
        .to_string_lossy()
        .eq_ignore_ascii_case(&out.to_string_lossy())
    {
        return Err("The vendor archive and output must be different files".into());
    }
    get_archive(&archive, args.offline)?;
    zip_package(&root, &out, &build_cli(&root, args.offline)?, &archive)?;
    println!("{} ({} bytes)", out.display(), fs::metadata(&out)?.len());
    Ok(())
}
