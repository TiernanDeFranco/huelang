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
const MUSL_ARCHIVE: &str = "musl-dev-1.2.5-r14.apk";
const MUSL_URL: &str =
    "https://dl-cdn.alpinelinux.org/alpine/v3.22/main/x86_64/musl-dev-1.2.5-r14.apk";
const MUSL_SHA256: &str = "b646efcd0ae59577bdb427893429645cb71b745f411fd2f4190ffcd09b313e8d";
const MUSL_SOURCE: &str = "musl-1.2.5.tar.gz";
const MUSL_SOURCE_URL: &str = "https://musl.libc.org/releases/musl-1.2.5.tar.gz";
const MUSL_SOURCE_SHA256: &str = "a9a118bbe84d8764da0ea0d28b3ab3fae8477fc7e4085d90102b8596fc7c75e4";
const LINUX_TARGET: &str = include_str!("../../targets/linux-x64.toml");
const MUSL_LIBS: &[&str] = &[
    "crt1.o",
    "crti.o",
    "crtn.o",
    "libc.a",
    "libcrypt.a",
    "libdl.a",
    "libm.a",
    "libpthread.a",
    "libresolv.a",
    "librt.a",
    "libssp_nonshared.a",
    "libutil.a",
    "libxnet.a",
    "rcrt1.o",
    "Scrt1.o",
];
const TOOLS: &[&str] = &[
    "bin/clang.exe",
    "bin/clang-23.exe",
    "bin/ld.lld.exe",
    "bin/llvm-ar.exe",
    "bin/llvm-strip.exe",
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
    /// Pinned Alpine musl development archive for the bundled Linux target.
    #[arg(long)]
    musl_archive: Option<PathBuf>,
    /// Pinned upstream musl source archive (used for the copyright notices).
    #[arg(long)]
    musl_source: Option<PathBuf>,
    #[arg(long)]
    out: Option<PathBuf>,
    /// Override Cargo's build cache location, e.g. to use a larger disk.
    #[arg(long)]
    build_target_dir: Option<PathBuf>,
    #[arg(long)]
    offline: bool,
}
fn verify(path: &Path, expected: &str) -> Result<()> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    if format!("{:x}", hash.finalize()) != expected {
        return Err(format!(
            "SHA-256 mismatch for {}; expected {expected}",
            path.display()
        )
        .into());
    }
    Ok(())
}
fn get_archive(path: &Path, url: &str, expected: &str, offline: bool) -> Result<()> {
    if path.is_file() {
        return verify(path, expected);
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
    println!("Fetching {url}");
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
        .arg(url)
        .status()?;
    if !status.success() {
        return Err(format!("vendor archive download failed: {status}").into());
    }
    verify(&stage, expected)?;
    publish(&stage, path)
}
fn build_cli(root: &Path, target_dir: &Path, offline: bool) -> Result<PathBuf> {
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
        .arg(target_dir)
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
// Extract only regular headers/static archives/startup objects from an exact
// hash-pinned vendor archive into a fresh scratch directory. No dynamic libc
// symlink, package scripts, or host-specific files enter the distribution.
fn add_linux_target(
    bundle: &mut ZipWriter<File>,
    scratch: &Path,
    apk: &Path,
    source: &Path,
    strip: &Path,
    opt: SimpleFileOptions,
) -> Result<()> {
    verify(apk, MUSL_SHA256)?;
    verify(source, MUSL_SOURCE_SHA256)?;
    let tar = PathBuf::from(std::env::var_os("SystemRoot").ok_or("SystemRoot is not set")?)
        .join("System32/tar.exe");
    let sysroot = scratch.join("musl");
    fs::create_dir(&sysroot)?;
    let extracted = Command::new(&tar)
        .args(["-xf"])
        .arg(apk)
        .arg("-C")
        .arg(&sysroot)
        .arg("usr/include")
        .args(MUSL_LIBS.iter().map(|name| format!("usr/lib/{name}")))
        .output()?;
    if !extracted.status.success() {
        return Err(format!(
            "Cannot extract pinned musl sysroot: {}",
            String::from_utf8_lossy(&extracted.stderr)
        )
        .into());
    }
    for name in MUSL_LIBS {
        if !sysroot.join("usr/lib").join(name).is_file() {
            return Err(format!("Missing musl static library or startup object: {name}").into());
        }
    }
    // The pinned LLVM linker has no zlib support. Remove only vendor debug
    // sections from startup objects and archives, retaining code and symbols.
    for name in MUSL_LIBS {
        let output = Command::new(strip)
            .arg("--strip-debug")
            .arg(sysroot.join("usr/lib").join(name))
            .output()?;
        if !output.status.success() {
            return Err(format!("Cannot strip musl debug sections in {name}: {}",
                String::from_utf8_lossy(&output.stderr)).into());
        }
    }
    if !sysroot.join("usr/include/stdio.h").is_file() {
        return Err("Missing musl C headers".into());
    }
    for path in files(&sysroot)? {
        zip_file(
            bundle,
            &path,
            &format!(
                "libexec/sysroots/linux-x64-musl/{}",
                portable_entry(&path, &sysroot)
            ),
            opt,
        )?;
    }
    let license = Command::new(&tar)
        .arg("-xOf")
        .arg(source)
        .arg("musl-1.2.5/COPYRIGHT")
        .output()?;
    if !license.status.success() || license.stdout.is_empty() {
        return Err("Cannot read musl copyright notices".into());
    }
    bundle.start_file("libexec/sysroots/linux-x64-musl/COPYRIGHT", opt)?;
    bundle.write_all(&license.stdout)?;
    bundle.start_file("libexec/targets/linux-x64.toml", opt)?;
    bundle.write_all(LINUX_TARGET.as_bytes())?;
    Ok(())
}
fn extract_strip_tool(upstream: &mut ZipArchive<File>, scratch: &Path) -> Result<PathBuf> {
    let bin = scratch.join("strip-tool");
    fs::create_dir(&bin)?;
    for name in ["llvm-strip.exe", "libLLVM-23.dll", "libc++.dll", "libunwind.dll"] {
        let mut member = upstream.by_name(&format!("{ARCHIVE}/bin/{name}"))?;
        io::copy(&mut member, &mut File::create_new(bin.join(name))?)?;
    }
    Ok(bin.join("llvm-strip.exe"))
}
fn zip_package(
    root: &Path,
    destination: &Path,
    compiler: &Path,
    archive: &Path,
    musl_archive: &Path,
    musl_source: &Path,
) -> Result<()> {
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
    let strip = extract_strip_tool(&mut upstream, scratch.path())?;
    add_linux_target(&mut bundle, scratch.path(), musl_archive, musl_source, &strip, opt)?;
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
The same included Clang/LLD toolchain can cross-compile static Linux x64
executables without Zig, WSL or a Linux compiler installed:

    .\hue.exe build examples/hello --target linux-x64 --out hello-linux

The Linux executable must run on Linux. The included musl copyright notices
are in libexec/sysroots/linux-x64-musl/COPYRIGHT. Platform-specific SDKs and
third-party native libraries are not bundled.
Hue selects the bundled linker. To choose another compatible LLD build,
pass --linker PATH to hue build.
The native toolchain's notices are in libexec/llvm-mingw/LICENSE.TXT.
"#,
    )?;
    bundle.start_file("hue-portable.json", opt)?;
    manifest["format"] = 2.into();
    manifest["host"] = "windows-x64".into();
    manifest["native_tools"] = serde_json::json!({"source": URL, "sha256": SHA256});
    manifest["target_packs"] = serde_json::json!({"linux-x64": {
        "source": MUSL_URL, "sha256": MUSL_SHA256,
        "copyright_source": MUSL_SOURCE_URL, "copyright_sha256": MUSL_SOURCE_SHA256,
        "linkage": "static", "libc": "musl", "vendor_debug_sections": "stripped"
    }});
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
    let musl_archive = absolute(
        &args
            .musl_archive
            .unwrap_or_else(|| root.join("target/portable-input").join(MUSL_ARCHIVE)),
    )?;
    let musl_source = absolute(
        &args
            .musl_source
            .unwrap_or_else(|| root.join("target/portable-input").join(MUSL_SOURCE)),
    )?;
    let target_dir = absolute(
        &args
            .build_target_dir
            .unwrap_or_else(|| root.join("target/portable-build")),
    )?;
    if [
        archive.as_path(),
        musl_archive.as_path(),
        musl_source.as_path(),
    ]
    .iter()
    .any(|input| {
        input
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&out.to_string_lossy())
    }) {
        return Err("The vendor archive and output must be different files".into());
    }
    get_archive(&archive, URL, SHA256, args.offline)?;
    get_archive(&musl_archive, MUSL_URL, MUSL_SHA256, args.offline)?;
    get_archive(
        &musl_source,
        MUSL_SOURCE_URL,
        MUSL_SOURCE_SHA256,
        args.offline,
    )?;
    zip_package(
        &root,
        &out,
        &build_cli(&root, &target_dir, args.offline)?,
        &archive,
        &musl_archive,
        &musl_source,
    )?;
    println!("{} ({} bytes)", out.display(), fs::metadata(&out)?.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_target_pack_uses_pinned_vendor_inputs() -> Result<()> {
        let (Some(apk), Some(source), Some(llvm)) = (
            std::env::var_os("HUE_TEST_MUSL_ARCHIVE"),
            std::env::var_os("HUE_TEST_MUSL_SOURCE"),
            std::env::var_os("HUE_TEST_LLVM_ARCHIVE"),
        ) else {
            return Ok(());
        };
        let scratch = tempfile::tempdir()?;
        let zip = scratch.path().join("test.zip");
        let mut bundle = ZipWriter::new(File::create(&zip)?);
        verify(Path::new(&llvm), SHA256)?;
        let mut upstream = ZipArchive::new(File::open(llvm)?)?;
        let strip = extract_strip_tool(&mut upstream, scratch.path())?;
        add_linux_target(
            &mut bundle,
            scratch.path(),
            Path::new(&apk),
            Path::new(&source),
            &strip,
            SimpleFileOptions::default(),
        )?;
        bundle.finish()?;
        let mut zip = ZipArchive::new(File::open(zip)?)?;
        for name in [
            "libexec/sysroots/linux-x64-musl/usr/lib/libc.a",
            "libexec/sysroots/linux-x64-musl/usr/lib/crt1.o",
            "libexec/sysroots/linux-x64-musl/usr/include/stdio.h",
            "libexec/sysroots/linux-x64-musl/COPYRIGHT",
            "libexec/targets/linux-x64.toml",
        ] {
            assert!(zip.by_name(name)?.size() > 0, "{name}");
        }
        assert!(
            zip.by_name("libexec/sysroots/linux-x64-musl/usr/lib/libc.so")
                .is_err()
        );
        assert!(zip.by_name(".PKGINFO").is_err());
        Ok(())
    }
}
