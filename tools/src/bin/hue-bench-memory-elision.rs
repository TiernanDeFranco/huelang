//! Measure local storage promotion against the same verified program.
#[path = "../bench/mod.rs"]
mod bench;
#[path = "../benchmark_process.rs"]
mod process;
use bench::{Metrics, build, summarize};
use clap::Parser;
use process::{Result, required_executable, run_executable, samples_at_least, workspace};
use serde_json::{Value, json};
use std::{fmt::Write, fs, path::PathBuf, process::Command};

const WIDTH: usize = 8;
const SEED: u8 = 3;

#[derive(Parser)]
#[command(about = "Measure local storage promotion against the same verified program")]
struct Options {
    #[arg(long)]
    hue: PathBuf,
    #[arg(long, default_value_t = 7)]
    depth: u32,
    #[arg(long, default_value_t = 11)]
    samples: usize,
    #[arg(long)]
    rss: bool,
    #[arg(long)]
    release: bool,
    #[arg(long)]
    artifacts: Option<PathBuf>,
}
fn workload(depth: u32) -> Result<String> {
    let fixture = fs::read_to_string(workspace().join("examples/memory_elision/main.hue"))?;
    let (fixture, _) = fixture
        .split_once("fn main() -> i32 {")
        .ok_or("update the harness for the changed example entry point")?;
    let mut source = fixture.to_owned();
    source.push_str("fn step(v: u8) -> u8 { mix(v, v.bit_and(1) == 0) }\n");
    let mut previous = "step".to_owned();
    for level in 0..depth {
        let name = format!("batch_{level}");
        writeln!(
            source,
            "fn {name}(seed: u8) -> u8 {{\n    let mut v = seed;"
        )?;
        for _ in 0..WIDTH {
            writeln!(source, "    v = {previous}(v);")?;
        }
        source.push_str("    v\n}\n");
        previous = name;
    }
    writeln!(
        source,
        "fn main() -> i32 {{\n    if calculate() != 15 {{ return 255; }}\n    i32({previous}({SEED}))\n}}"
    )?;
    Ok(source)
}
fn expected(steps: usize) -> i32 {
    let mut bits = SEED;
    for _ in 0..steps {
        bits ^= if bits & 1 == 1 { 17 } else { 90 };
    }
    i32::from(bits)
}
struct Case {
    backend: &'static str,
    promote: bool,
    command: Command,
    executable: PathBuf,
    builds: Vec<Metrics>,
    launches: Vec<Metrics>,
}
fn main() -> Result<()> {
    let opts = Options::parse();
    if opts.depth > 8 {
        return Err("--depth must be 0..8".into());
    }
    samples_at_least(opts.samples, 3)?;
    let hue = required_executable(&opts.hue)?;
    let steps = WIDTH.pow(opts.depth);
    let checksum = expected(steps);
    let temporary = tempfile::Builder::new()
        .prefix("hue-memory-elision-")
        .tempdir()?;
    let root = temporary.path();
    let source = root.join("main.hue");
    fs::write(&source, workload(opts.depth)?)?;
    let mut cases = Vec::new();
    for backend in ["cranelift", "c"] {
        for promote in [false, true] {
            let name = if promote { "promoted" } else { "retained" };
            let extension = if cfg!(windows) { ".exe" } else { "" };
            let executable = root.join(format!("{backend}-{name}{extension}"));
            let mut command = Command::new(&hue);
            command
                .current_dir(root)
                .arg("build")
                .arg(&source)
                .args([
                    "--backend",
                    backend,
                    "--clean",
                    "--timings",
                    "--json",
                    "--out",
                ])
                .arg(&executable);
            if opts.release {
                command.arg("--release");
            }
            if !promote {
                command.arg("--no-storage-elision");
            }
            cases.push(Case {
                backend,
                promote,
                command,
                executable,
                builds: Vec::new(),
                launches: Vec::new(),
            });
        }
    }
    let count = cases.len();
    for index in 0..=opts.samples {
        for shift in 0..count {
            let case = &mut cases[(index + shift) % count];
            let row = build(&mut case.command, opts.rss)?;
            if (row.get("promoted_storage").copied().unwrap_or_default() != 0.0) != case.promote {
                return Err(
                    format!("{} reported an unexpected promotion count", case.backend).into(),
                );
            }
            run_executable(&case.executable, checksum)?;
            if index != 0 {
                case.builds.push(row);
            }
        }
    }
    for index in 0..=opts.samples {
        for shift in 0..count {
            let case = &mut cases[(index + shift) % count];
            let row = run_executable(&case.executable, checksum)?;
            if index != 0 {
                case.launches.push(row);
            }
        }
    }
    if let Some(artifacts) = &opts.artifacts {
        fs::create_dir_all(artifacts)?;
        fs::copy(&source, artifacts.join("main.hue"))?;
    }
    for case in cases {
        if let Some(artifacts) = &opts.artifacts {
            fs::copy(
                &case.executable,
                artifacts.join(case.executable.file_name().unwrap()),
            )?;
        }
        let Value::Object(mut metrics) = summarize(&case.builds) else {
            return Err("invalid build metrics".into());
        };
        let Value::Object(launches) = summarize(&case.launches) else {
            return Err("invalid launch metrics".into());
        };
        metrics.extend(launches);
        println!(
            "{}",
            json!({
                "backend":case.backend, "storage_elision":case.promote, "samples":opts.samples, "steps":steps,
                "checksum":checksum, "exe_bytes":fs::metadata(&case.executable)?.len(),
                "profile":if opts.release { "release" } else { "development" }, "metrics":metrics,
            })
        );
    }
    Ok(())
}
