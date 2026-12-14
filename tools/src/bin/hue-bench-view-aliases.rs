#[path = "../standalone_bench.rs"]
mod bench;

use bench::{
    Result, checked, executable, median_sorted, p95_sorted, positive, repo, require_windows_x64,
    rotate_indices, sorted, text,
};
use clap::Parser;
use serde_json::json;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Parser)]
#[command(about = "Compare overlapping array views in Hue, C and Rust on Windows x64")]
struct Args {
    /// Clang from an extracted Hue toolchain.
    #[arg(long)]
    clang: PathBuf,
    /// GNU objdump with PE/COFF support.
    #[arg(long)]
    objdump: PathBuf,
    #[arg(long, default_value = "rustc")]
    rustc: PathBuf,
    #[arg(long, default_value = "50000000", value_parser = clap::value_parser!(u32).range(2..=2147483647))]
    iterations: u32,
    #[arg(long, default_value = "15", value_parser = positive)]
    samples: usize,
    /// Measure only the C and Rust baselines.
    #[arg(long)]
    baseline_only: bool,
}

fn clang_command(clang: &Path) -> Command {
    let bin = clang.parent().expect("canonical Clang directory");
    let mut cmd = Command::new(clang);
    cmd.arg("--target=x86_64-w64-windows-gnu")
        .arg(format!(
            "--sysroot={}",
            bin.parent().expect("Clang toolchain root").display()
        ))
        .arg(format!("--config-system-dir={}", bin.display()))
        .arg(format!("--config-user-dir={}", bin.display()))
        .args(["-std=c11", "-O2", "-fno-inline", "-ffunction-sections"]);
    cmd
}

fn hue_object(output: &Path, source: &Path, clang: &Path, rustc: &Path) -> Result<PathBuf> {
    let root = repo();
    let target = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .map(|path| env::current_dir().map(|cwd| cwd.join(path)))
        .transpose()?
        .unwrap_or_else(|| root.join("target"));
    checked(
        Command::new("cargo")
            .current_dir(&root)
            .args([
                "build",
                "--lib",
                "--release",
                "--locked",
                "--offline",
                "--target-dir",
            ])
            .arg(&target),
    )?;

    let release = target.join("release");
    let emitter = output.join("emit.exe");
    checked(
        Command::new(rustc)
            .arg(source.join("emit.rs"))
            .args(["--edition=2024", "--extern"])
            .arg(format!("hue={}", release.join("libhue.rlib").display()))
            .arg("-L")
            .arg(format!("dependency={}", release.join("deps").display()))
            .args(["-C", "opt-level=2", "-o"])
            .arg(&emitter),
    )?;

    let kernel = source.join("kernel.hue");
    let emitted = text(
        Command::new(&emitter)
            .arg(&kernel)
            .arg(output)
            .current_dir(&root),
    )?;
    let fields: Vec<_> = emitted.split_whitespace().collect();
    let [symbol, "2"] = fields.as_slice() else {
        return Err(format!(
            "Expected a kernel symbol and two proof assertions, found {emitted:?}"
        )
        .into());
    };
    if !symbol.starts_with("hue_f") || !symbol[5..].bytes().all(|c| c.is_ascii_digit()) {
        return Err(format!("Unexpected kernel symbol {symbol}").into());
    }
    let control = output.join("no-proofs");
    fs::create_dir(&control)?;
    let no_proofs = control.join("kernel.hue");
    let original = fs::read_to_string(kernel)?;
    fs::write(
        &no_proofs,
        original
            .split_inclusive('\n')
            .filter(|line| {
                let line = line.trim_start();
                !line.starts_with("#assert[") && !line.starts_with("#assert ")
            })
            .collect::<String>(),
    )?;
    let control_text = text(
        Command::new(&emitter)
            .arg(&no_proofs)
            .arg(&control)
            .current_dir(&root),
    )?;
    if control_text.split_whitespace().ne([*symbol, "0"]) {
        return Err(
            "Removing the proof assertions changed the kernel symbol or left a proof".into(),
        );
    }
    for name in ["program.c", "program.h"] {
        if fs::read(output.join(name))? != fs::read(control.join(name))? {
            return Err(format!("Removing the proof assertions changed {name}").into());
        }
    }

    let header = fs::read_to_string(output.join("program.h"))?;
    let start = format!("{symbol}(");
    let ty = header
        .lines()
        .find_map(|line| {
            let (prefix, rest) = line.split_once(&start)?;
            if prefix
                .chars()
                .last()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
            {
                return None;
            }
            let ty = rest.strip_suffix(" * v0, int32_t v1);")?;
            ty.strip_prefix("hue_t")
                .filter(|id| !id.is_empty() && id.bytes().all(|c| c.is_ascii_digit()))?;
            Some(ty)
        })
        .ok_or_else(|| format!("Unexpected generated signature for {symbol}"))?;
    if !header.contains(&format!("typedef struct {{ int32_t items[4]; }} {ty};")) {
        return Err("Generated Hue array layout does not match the C timing driver".into());
    }
    let obj = output.join("hue.obj");
    checked(
        clang_command(clang)
            .arg("-Dmain=hue_benchmark_entry")
            .arg(format!("-D{symbol}=alias_kernel"))
            .arg("-c")
            .arg(output.join("program.c"))
            .arg("-o")
            .arg(&obj),
    )?;
    Ok(obj)
}

fn disassemble(objdump: &Path, exe: &Path, symbol: &str) -> Result<Vec<String>> {
    let dump = text(
        Command::new(objdump)
            .arg("-d")
            .arg(format!("--disassemble={symbol}"))
            .arg("--no-show-raw-insn")
            .arg(exe),
    )?;
    let (_, body) = dump
        .split_once(&format!("<{symbol}>:"))
        .ok_or_else(|| format!("Could not disassemble {symbol} from {}", exe.display()))?;
    let mut instructions = Vec::new();
    for line in body.lines() {
        let Some((address, parts)) = line.trim().split_once(':') else {
            continue;
        };
        if address.is_empty() || !address.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            continue;
        }
        let parts: Vec<_> = parts.split_whitespace().collect();
        if let Some(first) = parts.first() {
            instructions.push(parts.join(" "));
            if ["ret", "retq"].contains(first) {
                return Ok(instructions);
            }
        }
    }
    Err(format!("No return found in {symbol}\n{dump}").into())
}

fn main() -> Result<()> {
    let args = Args::parse();
    require_windows_x64()?;
    let clang = executable(&args.clang)?;
    let objdump = executable(&args.objdump)?;
    let source = repo().join("benchmarks/view_aliases");
    let temp = tempfile::Builder::new()
        .prefix("Hue view benchmark ")
        .tempdir()?;
    let output = temp.path();
    let c_obj = output.join("c.obj");
    let rust_obj = output.join("rust.obj");
    let driver = output.join("driver.obj");
    checked(
        clang_command(&clang)
            .arg(format!("-DITERATIONS={}", args.iterations))
            .arg("-c")
            .arg(source.join("driver.c"))
            .arg("-o")
            .arg(&driver),
    )?;
    checked(
        clang_command(&clang)
            .arg("-c")
            .arg(source.join("kernel.c"))
            .arg("-o")
            .arg(&c_obj),
    )?;
    checked(
        Command::new(&args.rustc)
            .arg(source.join("kernel.rs"))
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "--target=x86_64-pc-windows-msvc",
                "--emit=obj",
                "-C",
                "opt-level=2",
                "-C",
                "panic=abort",
                "-o",
            ])
            .arg(&rust_obj),
    )?;

    let mut objects = vec![("c", c_obj), ("rust", rust_obj)];
    if !args.baseline_only {
        objects.push(("hue", hue_object(output, &source, &clang, &args.rustc)?));
    }
    let mut exes = Vec::new();
    let mut assembly = Vec::new();
    let mut samples = Vec::new();
    let lld = clang
        .parent()
        .expect("canonical Clang directory")
        .join("ld.lld.exe");
    for (name, obj) in &objects {
        let exe = output.join(format!("{name}.exe"));
        checked(
            clang_command(&clang)
                .arg(format!("--ld-path={}", lld.display()))
                .args(["-static", "-Wl,--gc-sections"])
                .arg(&driver)
                .arg(obj)
                .arg("-o")
                .arg(&exe),
        )?;
        assembly.push(disassemble(&objdump, &exe, "alias_kernel")?);
        checked(&mut Command::new(&exe))?; // Warm-up with the same correctness checks.
        exes.push(exe);
        samples.push(Vec::with_capacity(args.samples));
    }
    for i in 0..args.samples {
        for k in rotate_indices(objects.len(), i) {
            let value = text(&mut Command::new(&exes[k]))?.trim().parse::<f64>()?;
            if !value.is_finite() {
                return Err(format!("Bad timing from {}", exes[k].display()).into());
            }
            samples[k].push(value);
        }
    }
    let results: serde_json::Map<String, serde_json::Value> = objects
        .iter()
        .zip(samples)
        .zip(&assembly)
        .map(|(((name, _), times), instructions)| {
            let times = sorted(times);
            let median = median_sorted(&times);
            (
                (*name).into(),
                json!({"median_ms":median, "p95_ms":p95_sorted(&times),
                "median_ns_per_call":median * 1_000_000.0 / f64::from(args.iterations),
                "instructions_through_return":instructions}),
            )
        })
        .collect();
    let clang_version = text(Command::new(&clang).arg("--version"))?;
    let rustc_version = text(Command::new(&args.rustc).arg("--version"))?;
    let machine = text(Command::new("cmd").args(["/C", "ver"]))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "machine":format!("{}-{}", machine.trim(), env::consts::ARCH),
            "clang":clang_version.lines().next(),
            "rustc":rustc_version.trim(),
            "iterations":args.iterations,
            "sample_count":args.samples,
            "hue_proof_erasure_checked":!args.baseline_only,
            "hue_kernel_matches_c_instructions":assembly.get(2).is_some_and(|hue| hue == &assembly[0]),
            "results":results
        }))?
    );
    Ok(())
}
