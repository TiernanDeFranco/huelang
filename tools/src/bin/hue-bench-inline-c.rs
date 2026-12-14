//! Compare Hue's Windows inline C example against its standalone C version.
#[path = "../bench/mod.rs"]
mod bench;

#[path = "../standalone_bench.rs"]
mod standalone_bench;

use bench::{Metrics, Result, checked_output, elapsed_ms, files_under, repo, run, summarize};
use clap::Parser;
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::Instant,
};

#[derive(Parser)]
#[command(about = "Compare Hue's Windows inline C example with an equivalent Clang build.")]
struct Args {
    /// hue.exe beside the bundled Windows toolchain
    #[arg(long)]
    hue: PathBuf,
    #[arg(long, default_value_t = 9)]
    runs: usize,
    /// Benchmark release-mode builds.
    #[arg(long)]
    release: bool,
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    for source in files_under(from)? {
        let destination = to.join(source.strip_prefix(from)?);
        fs::create_dir_all(
            destination
                .parent()
                .ok_or("missing destination directory")?,
        )?;
        fs::copy(&source, destination)?;
    }
    Ok(())
}

fn measure(hue: &Path, root: &Path, flags: &[&str]) -> Result<Metrics> {
    let mut command = Command::new(hue);
    command
        .current_dir(root)
        .args([
            "build",
            "main.hue",
            "--out",
            "app.exe",
            "--json",
            "--timings",
        ])
        .args(flags);
    let start = Instant::now();
    let output = command.output()?;
    let elapsed = elapsed_ms(start);
    let report: Value = serde_json::from_slice(&checked_output(&command, output, 0)?.stdout)?;
    let native = &report["native"];
    let phases = &report["timings"][0];
    let metric = |row: &Value, name: &str| -> Result<f64> {
        row[name]
            .as_f64()
            .ok_or_else(|| format!("missing benchmark metric {name}").into())
    };
    Ok([
        ("elapsed_ms".into(), elapsed),
        ("codegen_ms".into(), metric(native, "codegen_ms")?),
        ("link_ms".into(), metric(native, "link_ms")?),
        (
            "c_header_ms".into(),
            phases["c_header_ms"].as_f64().unwrap_or(0.0),
        ),
        ("resolve_ms".into(), metric(phases, "resolve_ms")?),
        ("verify_ms".into(), metric(phases, "verify_ms")?),
        ("cache_hits".into(), metric(native, "c_cache_hits")?),
        ("c_units".into(), metric(native, "c_units")?),
    ]
    .into())
}

const UNITS: [(&str, &str, &[&str]); 3] = [
    ("main.c", "main.o", &["bridge.h"]),
    ("bridge.c", "bridge.o", &["bridge.h", "vendor/image.h"]),
    ("vendor/image.c", "image.o", &["vendor/image.h"]),
];

fn clang(bin_dir: &Path, root: &Path) -> Command {
    let mut command = Command::new(bin_dir.join("clang.exe"));
    command.current_dir(root).env_clear().env("PATH", bin_dir);
    for name in ["SystemRoot", "WINDIR", "TEMP", "TMP"] {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .arg("--target=x86_64-w64-windows-gnu")
        .arg(format!("--sysroot={}", bin_dir.parent().unwrap().display()))
        .arg(format!("--config-user-dir={}", bin_dir.display()))
        .arg(format!("--config-system-dir={}", bin_dir.display()));
    command
}

fn checked(command: &mut Command) -> Result<()> {
    let output = command.output()?;
    checked_output(command, output, 0)?;
    Ok(())
}

fn standalone_c(hue: &Path, root: &Path, release: bool, clean: bool) -> Result<Metrics> {
    let start = Instant::now();
    let bin_dir = hue
        .parent()
        .ok_or("hue has no containing directory")?
        .join("libexec/llvm-mingw/bin");
    let mut dirty = Vec::new();
    for (name, object, headers) in UNITS {
        let output = root.join(object);
        let stale = if clean || !output.is_file() {
            true
        } else {
            let object_time = output.metadata()?.modified()?;
            let deps = std::iter::once(name).chain(headers.iter().copied());
            let modified = deps
                .map(|dep| root.join(dep).metadata()?.modified())
                .collect::<std::io::Result<Vec<_>>>()?;
            modified.into_iter().any(|time| time >= object_time)
        };
        if stale {
            dirty.push((name, object));
        }
    }
    thread::scope(|scope| -> Result<()> {
        let jobs: Vec<_> = dirty
            .iter()
            .map(|&(name, object)| {
                let dir = &bin_dir;
                scope.spawn(move || {
                    let mut command = clang(dir, root);
                    command.arg("-std=c11");
                    if release {
                        command.args(["-O2", "-fno-inline"]);
                    } else {
                        command.arg("-O0");
                    }
                    command.args(["-c", name, "-o", object]);
                    checked(&mut command).map_err(|err| err.to_string())
                })
            })
            .collect();
        for job in jobs {
            job.join().map_err(|_| "C compile worker panicked")??;
        }
        Ok(())
    })?;
    let link_start = Instant::now();
    if !dirty.is_empty() {
        checked(
            clang(&bin_dir, root)
                .args(["-static", "-fuse-ld=lld"])
                .arg(format!(
                    "--ld-path={}",
                    bin_dir.join("ld.lld.exe").display()
                ))
                .args(UNITS.map(|(_, object, _)| object))
                .args(["-o", "app.exe"]),
        )?;
    }
    let end = Instant::now();
    Ok([
        ("elapsed_ms".into(), (end - start).as_secs_f64() * 1000.0),
        (
            "codegen_ms".into(),
            (link_start - start).as_secs_f64() * 1000.0,
        ),
        ("link_ms".into(), (end - link_start).as_secs_f64() * 1000.0),
        ("recompiled_c_units".into(), dirty.len() as f64),
    ]
    .into())
}

fn app(root: &Path, expected: i32) -> Result<()> {
    run(
        Command::new(root.join("app.exe")).current_dir(root),
        expected,
    )?;
    Ok(())
}

fn main() -> Result<()> {
    let args = Args::parse();
    standalone_bench::require_windows_x64()?;
    if args.runs == 0 {
        return Err("--runs needs a positive integer".into());
    }
    let hue = standalone_bench::executable(&args.hue)?;
    let temp = tempfile::Builder::new()
        .prefix("hue-inline-c-benchmark-")
        .tempdir()?;
    let root = temp.path().join("project");
    let c_root = temp.path().join("standalone");
    copy_tree(&repo().join("examples/inline_c"), &root)?;
    copy_tree(&repo().join("benchmarks/inline_c"), &c_root)?;
    copy_tree(&root.join("vendor"), &c_root.join("vendor"))?;

    let mut clean_args = if args.release {
        vec!["--release"]
    } else {
        vec![]
    };
    let mut cache_args = clean_args.clone();
    clean_args.push("--clean");
    cache_args.push("--c-cache");
    let first_clean = measure(&hue, &root, &clean_args)?;
    let first_c = standalone_c(&hue, &c_root, args.release, true)?;
    let (mut clean, mut c_clean, mut warm) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..args.runs {
        clean.push(measure(&hue, &root, &clean_args)?);
        c_clean.push(standalone_c(&hue, &c_root, args.release, true)?);
    }
    app(&root, 0)?;
    app(&c_root, 0)?;

    let cold = measure(&hue, &root, &cache_args)?;
    for _ in 0..args.runs {
        warm.push(measure(&hue, &root, &cache_args)?);
    }
    let units = cold["c_units"];
    if units == 0.0
        || cold["cache_hits"] != 0.0
        || warm.iter().any(|row| row["cache_hits"] != units)
    {
        return Err("object cache failed cold-build or unchanged-rebuild expectations".into());
    }

    let header = root.join("vendor/image.h");
    let original = fs::read_to_string(&header)?;
    const DEFINE: &str = "#define HUE_IMAGE_BIAS 5u";
    if !original.contains(DEFINE) {
        return Err("benchmark header no longer contains the expected bias".into());
    }
    let (mut hue_edit, mut hue_edit_clean, mut c_edit) = (Vec::new(), Vec::new(), Vec::new());
    for value in 6..6usize.checked_add(args.runs).ok_or("run count too large")? {
        let changed = original.replace(DEFINE, &format!("#define HUE_IMAGE_BIAS {value}u"));
        fs::write(&header, &changed)?;
        fs::write(c_root.join("vendor/image.h"), &changed)?;
        let cached = measure(&hue, &root, &cache_args)?;
        if cached["cache_hits"] != units - 1.0 {
            return Err("header edit should invalidate exactly one Hue C object".into());
        }
        hue_edit.push(cached);
        app(&root, 1)?;
        hue_edit_clean.push(measure(&hue, &root, &clean_args)?);
        app(&root, 1)?;
        let c_incremental = standalone_c(&hue, &c_root, args.release, false)?;
        if c_incremental["recompiled_c_units"] != 2.0 {
            return Err(
                "the dependency must trigger exactly two standalone C recompilations".into(),
            );
        }
        c_edit.push(c_incremental);
        app(&c_root, 1)?;
    }
    let files: Vec<_> = fs::read_dir(root.join(".hue-native/c-objects"))?
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .filter(|file| file.path().extension().is_some_and(|ext| ext == "cobj"))
        .collect();
    let cache_bytes = files.iter().try_fold(0u64, |sum, file| {
        Ok::<_, std::io::Error>(sum + file.metadata()?.len())
    })?;
    let report = json!({
        "profile": if args.release { "release" } else { "development" },
        "first_clean": first_clean, "clean": summarize(&clean),
        "cold_cache": cold, "warm_cache": summarize(&warm),
        "changed_header": summarize(&hue_edit), "changed_header_clean": summarize(&hue_edit_clean),
        "c_object_cache": { "entries": files.len(), "bytes": cache_bytes },
        "standalone_c": { "first_clean": first_c, "clean": summarize(&c_clean), "changed_header": summarize(&c_edit) }
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
