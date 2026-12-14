//! Build the per-user installer from the Hue Windows x64 ZIP.
#[path = "../windows_release.rs"]
mod common;
use clap::Parser;
use common::*;
use std::{
    env,
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use zip::ZipArchive;
#[derive(Parser)]
#[command(about = "Build the per-user installer from the Hue Windows x64 ZIP")]
struct Args {
    #[arg(long)]
    iscc: Option<PathBuf>,
    #[arg(long)]
    zip: Option<PathBuf>,
    #[arg(long)]
    out: Option<PathBuf>,
    #[arg(long)]
    test_key: Option<String>,
}
const REQUIRED: &[&str] = &[
    "hue.exe",
    "hue-portable.json",
    "std/src/lib.hue",
    "examples/hello/main.hue",
    "libexec/llvm-mingw/bin/clang.exe",
    "libexec/llvm-mingw/bin/ld.lld.exe",
];
fn main() -> Result<()> {
    let args = Args::parse();
    windows_only()?;
    let root = root();
    let dist = root.join("target/dist");
    let compiler = if let Some(path) = args.iscc {
        path.canonicalize()?
    } else {
        env::var_os("PATH")
            .and_then(|paths| {
                env::split_paths(&paths)
                    .map(|p| p.join("ISCC.exe"))
                    .find(|p| p.is_file())
            })
            .ok_or("Supply --iscc PATH to Inno Setup's ISCC.exe")?
            .canonicalize()?
    };
    let id = args.test_key.as_deref().map(test_id).transpose()?;
    let name = if id.is_some() {
        "hue-windows-x64-setup-test"
    } else {
        "hue-windows-x64-setup"
    };
    let output = absolute(&args.out.unwrap_or_else(|| dist.join(format!("{name}.exe"))))?;
    if id.is_some()
        && output
            .to_string_lossy()
            .eq_ignore_ascii_case(&dist.join("hue-windows-x64-setup.exe").to_string_lossy())
    {
        return Err("A test build must not replace the production installer".into());
    }
    let manifest = fs::read_to_string(root.join("Cargo.toml"))?;
    let version = manifest
        .lines()
        .find_map(|line| {
            line.strip_prefix("version")?
                .trim_start()
                .strip_prefix('=')?
                .trim()
                .strip_prefix('"')?
                .strip_suffix('"')
        })
        .ok_or("No version in main Cargo.toml")?;
    let scratch = scratch(output.parent().unwrap_or(Path::new(".")), "hue-setup-")?;
    let payload = scratch.path().join("payload");
    let mut zip = ZipArchive::new(File::open(
        args.zip.unwrap_or_else(|| dist.join("hue-windows-x64.zip")),
    )?)?;
    let missing: Vec<_> = REQUIRED
        .iter()
        .filter(|name| zip.index_for_name(name).is_none())
        .collect();
    if !missing.is_empty() {
        return Err(format!("Incomplete Hue package: {missing:?}").into());
    }
    extract_package(&mut zip, &payload)?;
    let mut command = Command::new(compiler);
    command.current_dir(scratch.path()).args([
        "/Q",
        &format!("/O{}", scratch.path().display()),
        &format!("/F{name}"),
        &format!("/DPayloadDir={}", payload.display()),
        &format!("/DHueVersion={version}"),
    ]);
    if let Some(id) = id {
        command
            .arg(format!("/DTestKey={}", args.test_key.as_deref().unwrap()))
            .arg(format!("/DTestId={id}"));
    }
    command.arg(root.join("scripts/windows_installer.iss"));
    run(&mut command, 0, Duration::from_secs(600), None)?;
    publish(&scratch.path().join(format!("{name}.exe")), &output)?;
    println!(
        "{} ({} bytes)",
        output.display(),
        fs::metadata(&output)?.len()
    );
    Ok(())
}
