//! Real C ABI fixtures; all binaries are generated into a fresh output directory.
use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

const HEADER: &str = "#ifndef HUE_SCORE_H\n#define HUE_SCORE_H\n#include <stdint.h>\nint32_t score(int32_t n);\n#endif\n";
const LIBRARY: &str = r#"#include "score.h"
#ifdef _WIN32
__declspec(dllexport)
#endif
int32_t score(int32_t n) { return n; }
"#;
const CALLER: &str = r#"#include "score.h"
int main(void) {
    const int32_t inputs[] = {0, 42, -13, INT32_MAX, INT32_MIN};
    for (int i = 0; i < 5; i++) {
        if (score(inputs[i]) != inputs[i]) return i + 1;
    }
    return 0;
}
"#;
const KINDS: [&str; 2] = ["static", "dynamic"];

#[derive(Parser)]
#[command(about = "Build native C ABI fixtures for Hue's three-target library tests")]
struct Options {
    /// Fresh output directory; never overwrites an existing directory.
    output: PathBuf,
    /// MinGW x64 C compiler.
    #[arg(long, default_value = "gcc")]
    mingw_cc: OsString,
    /// Directory of LLVM tools; defaults to rustc's installed Windows tools.
    #[arg(long)]
    llvm_bin: Option<PathBuf>,
    /// WSL distribution for Linux compilation and macOS cross-linking.
    #[arg(long)]
    distro: Option<OsString>,
    /// Extra directory containing native C tools inside WSL.
    #[arg(long)]
    wsl_bin: Option<String>,
    /// Hue executable used for package round trips.
    #[arg(long, conflicts_with = "windows_only")]
    hue: Option<PathBuf>,
    /// Only compile and run the Windows C callers.
    #[arg(long)]
    windows_only: bool,
    /// Check packaging using real slices from an existing fixture tree.
    #[arg(long, requires = "hue", conflicts_with = "windows_only")]
    from_fixtures: Option<PathBuf>,
}

fn run(command: &mut Command, reject: bool) -> Result<String> {
    let display = format!("{command:?}");
    let mut out = tempfile::tempfile()?;
    let mut err = tempfile::tempfile()?;
    let mut child = command
        .stdout(out.try_clone()?)
        .stderr(err.try_clone()?)
        .spawn()
        .with_context(|| format!("Launching {display}"))?;
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > Duration::from_secs(90) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{display} timed out");
        }
        thread::sleep(Duration::from_millis(5));
    };
    fn read(file: &mut fs::File) -> Result<String> {
        file.seek(SeekFrom::Start(0))?;
        let mut bytes = Vec::new();
        file.take(4 * 1024 * 1024).read_to_end(&mut bytes)?;
        if bytes.get(1) == Some(&0) {
            let words: Vec<_> = bytes
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect();
            Ok(String::from_utf16_lossy(&words))
        } else {
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }
    }
    let out = read(&mut out)?;
    let err = read(&mut err)?;
    ensure!(
        status.code().is_some()
            && status.success() != reject
            && !out.contains("panicked at")
            && !err.contains("panicked at"),
        "{display}: {status}\n{out}{err}"
    );
    Ok(out)
}

fn invoke<I, S>(command: &mut Command, args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run(command.args(args), false)
}

fn source_path(path: &Path) -> Result<PathBuf> {
    // Use a normal absolute Windows path rather than a canonical UNC-style path:
    // WSL --cd accepts the former reliably.
    Ok(std::path::absolute(path)?)
}

fn fresh(root: &Path) -> Result<()> {
    fs::create_dir_all(root.parent().context("Expected an output parent")?)?;
    fs::create_dir(root).with_context(|| format!("Expected fresh output: {}", root.display()))
}

fn build(root: &Path, options: &Options) -> Result<()> {
    ensure!(cfg!(windows), "This fixture uses MinGW and WSL on Windows.");
    let cc_text = invoke(&mut Command::new("where.exe"), [&options.mingw_cc])?;
    let cc = PathBuf::from(cc_text.lines().next().context("Expected MinGW x64")?.trim());
    let tools = match &options.llvm_bin {
        Some(tools) => source_path(tools)?,
        None => PathBuf::from(invoke(&mut Command::new("rustc"), ["--print", "sysroot"])?.trim())
            .join("lib/rustlib/x86_64-pc-windows-msvc/bin"),
    };
    let old_path = env::var_os("PATH").unwrap_or_default();
    let path = env::join_paths(
        [cc.parent()
            .context("Expected a compiler directory")?
            .to_owned()]
        .into_iter()
        .chain(env::split_paths(&old_path)),
    )?;
    let child = |program: &Path| {
        let mut command = Command::new(program);
        command.current_dir(root).env("PATH", &path);
        command
    };
    let native = |program: &Path, args: &[&str]| invoke(&mut child(program), args);
    let wsl = |args: &[&str]| {
        let mut cmd = child(Path::new("wsl.exe"));
        if let Some(distro) = &options.distro {
            cmd.arg("-d").arg(distro);
        }
        cmd.arg("--cd").arg(root).arg("--exec");
        if let Some(dir) = &options.wsl_bin {
            cmd.arg("env").arg(format!("PATH={dir}:/usr/bin:/bin"));
        }
        invoke(&mut cmd, args)
    };
    let link = |args: &[&str]| {
        invoke(
            child(&tools.join("rust-lld.exe")).args(["-flavor", "darwin", "-arch", "arm64"]),
            args,
        )
    };

    fresh(root)?;
    let targets: &[_] = if options.windows_only {
        &["windows"]
    } else {
        &["windows", "linux", "macos"]
    };
    for target in targets {
        for kind in KINDS {
            fs::create_dir_all(root.join(target).join(kind))?;
        }
    }
    for (name, text) in [
        ("score.h", HEADER),
        ("score.c", LIBRARY),
        ("call.c", CALLER),
    ] {
        fs::write(root.join(name), text)?;
    }

    native(&cc, &["-O2", "-c", "score.c", "-o", "win.o"])?;
    let ar = tools.join("llvm-ar.exe");
    native(&ar, &["rcs", "windows/static/score.lib", "win.o"])?;
    native(
        &cc,
        &[
            "-shared",
            "win.o",
            "-o",
            "windows/dynamic/score.dll",
            "-Wl,--out-implib,windows/dynamic/score.lib",
        ],
    )?;
    for kind in KINDS {
        let exe = root.join(format!("windows/{kind}/check.exe"));
        invoke(
            child(&cc).args(["call.c", &format!("windows/{kind}/score.lib"), "-o"]),
            [&exe],
        )?;
        native(&exe, &[])?;
        println!("windows-x64 {kind}: 5 calls passed");
    }
    if options.windows_only {
        return Ok(());
    }

    wsl(&["cc", "-O2", "-fPIC", "-c", "score.c", "-o", "linux.o"])?;
    wsl(&["ar", "rcs", "linux/static/libscore.a", "linux.o"])?;
    wsl(&[
        "cc",
        "-shared",
        "linux.o",
        "-o",
        "linux/dynamic/libscore.so",
        "-Wl,-soname,libscore.so",
    ])?;
    wsl(&[
        "cc",
        "call.c",
        "linux/static/libscore.a",
        "-o",
        "linux/static/check",
    ])?;
    wsl(&[
        "cc",
        "call.c",
        "-Llinux/dynamic",
        "-lscore",
        "-Wl,-rpath,$ORIGIN",
        "-o",
        "linux/dynamic/check",
    ])?;
    for kind in KINDS {
        wsl(&[&format!("./linux/{kind}/check")])?;
        println!("linux-x64 {kind}: 5 calls passed in WSL");
    }

    for stem in ["score", "call"] {
        wsl(&[
            "clang",
            "--target=arm64-apple-macos11",
            "-ffreestanding",
            "-fno-stack-protector",
            "-O2",
            "-c",
            &format!("{stem}.c"),
            "-o",
            &format!("mac-{stem}.o"),
        ])?;
    }
    native(
        &ar,
        &[
            "--format=darwin",
            "rcs",
            "macos/static/libscore.a",
            "mac-score.o",
        ],
    )?;
    link(&[
        "-platform_version",
        "macos",
        "11.0",
        "11.0",
        "-dylib",
        "-install_name",
        "@rpath/libscore.dylib",
        "-o",
        "macos/dynamic/libscore.dylib",
        "mac-score.o",
    ])?;
    for (kind, suffix) in [("static", "a"), ("dynamic", "dylib")] {
        let exe = format!("macos/{kind}/check");
        link(&[
            "-platform_version",
            "macos",
            "12.0",
            "12.0",
            "-fixup_chains",
            "-e",
            "_main",
            "-o",
            &exe,
            "mac-call.o",
            &format!("macos/{kind}/libscore.{suffix}"),
            "-rpath",
            "@executable_path",
        ])?;
        let dylibs = native(
            &tools.join("llvm-objdump.exe"),
            &["--macho", "--dylibs-used", &exe],
        )?;
        let symbols = native(&tools.join("llvm-nm.exe"), &[&exe])?;
        ensure!(
            dylibs.contains("@rpath/libscore.dylib") == (kind == "dynamic"),
            "Unexpected dependencies: {dylibs}"
        );
        let expected = if kind == "dynamic" {
            "U _score"
        } else {
            "T _score"
        };
        ensure!(
            symbols.contains(expected),
            "Unexpected Mach-O symbols: {symbols}"
        );
        println!("macos-arm64 {kind}: linked and inspected, not executed");
    }
    Ok(())
}

fn payloads(kind: &str) -> [(&'static str, Vec<&'static str>); 3] {
    if kind == "dynamic" {
        [
            (
                "windows-x64",
                vec!["windows/dynamic/score.dll", "windows/dynamic/score.lib"],
            ),
            ("linux-x64", vec!["linux/dynamic/libscore.so"]),
            ("macos-arm64", vec!["macos/dynamic/libscore.dylib"]),
        ]
    } else {
        [
            ("windows-x64", vec!["windows/static/score.lib"]),
            ("linux-x64", vec!["linux/static/libscore.a"]),
            ("macos-arm64", vec!["macos/static/libscore.a"]),
        ]
    }
}

fn copy_fixtures(from: &Path, into: &Path) -> Result<()> {
    ensure!(
        fs::read(from.join("score.h"))? == HEADER.as_bytes(),
        "Existing fixture has a different score.h"
    );
    fresh(into)?;
    fs::write(into.join("score.h"), HEADER)?;
    for kind in KINDS {
        for (_, files) in payloads(kind) {
            for name in files {
                let dest = into.join(name);
                fs::create_dir_all(dest.parent().context("Fixture path has no parent")?)?;
                fs::copy(from.join(name), dest)
                    .with_context(|| format!("Copying fixture {name}"))?;
            }
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct PackageInfo {
    name: String,
    kind: String,
    header: String,
    targets: BTreeMap<String, serde_json::Value>,
}

fn check_packages(root: &Path, hue: &Path) -> Result<()> {
    let cli = |args: &[&str], reject| {
        run(
            Command::new(hue).current_dir(root).arg("lib").args(args),
            reject,
        )
    };
    for kind in KINDS {
        let slices = payloads(kind);
        let mut args = vec![
            "pack",
            "score",
            "--kind",
            kind,
            "--header",
            "score.h",
            "--windows",
            slices[0].1[0],
            "--linux",
            slices[1].1[0],
            "--macos",
            slices[2].1[0],
        ];
        if kind == "dynamic" {
            args.extend(["--import-lib", slices[0].1[1]]);
        }
        let package = format!("{kind}.huelib");
        let repeat = format!("{kind}-again.huelib");
        let pack = |args: &[&str], out: &str, reject| {
            let mut command = args.to_owned();
            command.extend(["--out", out]);
            cli(&command, reject)
        };
        pack(&args, &package, false)?;
        let bytes = fs::read(root.join(&package))?;
        pack(&args, &repeat, false)?;
        ensure!(
            fs::read(root.join(repeat))? == bytes,
            "Non-deterministic package"
        );
        let info: PackageInfo =
            serde_json::from_str(&cli(&["inspect", &package, "--json"], false)?)?;
        let expected = ["linux-x64", "macos-arm64", "windows-x64"];
        ensure!(
            info.name == "score"
                && info.kind == kind
                && info.header == HEADER
                && info.targets.keys().map(String::as_str).eq(expected),
            "Unexpected package information"
        );
        for (target, files) in &slices {
            let out = format!("{kind}-{target}");
            cli(
                &["extract", &package, "--target", target, "--out", &out],
                false,
            )?;
            ensure!(
                fs::read_dir(root.join(&out))?.count() == files.len() + 1,
                "{target}: unexpected extracted files"
            );
            for name in ["score.h"].into_iter().chain(files.iter().copied()) {
                let dest = root.join(&out).join(
                    Path::new(name)
                        .file_name()
                        .context("Invalid fixture name")?,
                );
                ensure!(
                    fs::read(root.join(name))? == fs::read(dest)?,
                    "{target}: changed extracted {name}"
                );
            }
        }
        for flag in ["--windows", "--linux", "--macos", "--import-lib"] {
            if let Some(i) = args.iter().position(|x| *x == flag) {
                let mut omitted = args.clone();
                omitted.drain(i..i + 2);
                pack(&omitted, &package, true)?;
            }
        }
        let modified = |flag, value| {
            let mut changed = args.clone();
            let i = args
                .iter()
                .position(|x| *x == flag)
                .context("Unexpected fixture flag")?;
            changed[i + 1] = value;
            pack(&changed, &package, true)
        };
        modified("--macos", slices[1].1[0])?;
        modified(
            "--windows",
            if kind == "dynamic" {
                "windows/static/score.lib"
            } else {
                "windows/dynamic/score.lib"
            },
        )?;
        fs::write(root.join("missing.h"), HEADER.replace("score(", "wrong("))?;
        modified("--header", "missing.h")?;
        ensure!(
            fs::read(root.join(&package))? == bytes,
            "A failed repack modified its previous package"
        );
        let damaged = format!("{kind}-corrupt.huelib");
        let mut corrupted = bytes;
        *corrupted.last_mut().context("Empty packaged fixture")? ^= 1;
        fs::write(root.join(&damaged), corrupted)?;
        cli(&["inspect", &damaged], true)?;
        println!("{kind}: identical repacks, three extractions and rejection paths passed");
    }
    Ok(())
}

fn main() -> Result<()> {
    let args = Options::parse();
    let root = source_path(&args.output)?;
    if let Some(from) = &args.from_fixtures {
        copy_fixtures(&source_path(from)?, &root)?;
    } else {
        build(&root, &args)?;
    }
    if let Some(hue) = &args.hue {
        check_packages(&root, &source_path(hue)?)?;
    }
    Ok(())
}
