//! Matched growable trait workloads on Hue and Rust.
#[path = "../bench/mod.rs"]
mod bench;
#[path = "../benchmark_process.rs"]
mod process;
use bench::{Metrics, build, compiler, summarize};
use clap::Parser;
use process::{
    EXE_NAME, Result, execute, required_executable, run_executable, samples_at_least, tool_path,
    workspace,
};
use serde_json::json;
use std::{
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const WIDTH: usize = 8;
const RUST_FIXTURE: &str = include_str!("../../../benchmarks/growable_traits.rs");

#[derive(Parser)]
#[command(about = "Build and run matched growable trait workloads on Hue and Rust")]
struct Options {
    #[arg(long)]
    hue: PathBuf,
    #[arg(long, default_value = "rustc")]
    rustc: PathBuf,
    #[arg(long, default_value_t = 5)]
    depth: u32,
    #[arg(long, default_value_t = 11)]
    samples: usize,
    #[arg(long)]
    rss: bool,
}

fn hue_source(depth: u32) -> Result<String> {
    let file = workspace().join("examples/growable_shapes/main.hue");
    let source = fs::read_to_string(file)?;
    let entry = "@fn main() -> i32 {";
    if source.matches(entry).count() != 1 {
        return Err("update the harness for the changed example entry point".into());
    }
    let mut source = source.replace(entry, "@fn workload() -> i32 {");
    let mut previous = "workload".to_owned();
    for level in 0..depth {
        let name = format!("batch_{level}");
        writeln!(source, "\n@fn {name}() -> i32 {{")?;
        for _ in 0..WIDTH {
            writeln!(
                source,
                "    let status = {previous}@();\n    if status != 0 {{ return status; }}"
            )?;
        }
        source.push_str("    0\n}\n");
        previous = name;
    }
    writeln!(source, "\n@fn main() -> i32 {{ {previous}@() }}")?;
    Ok(source)
}

fn rust_source(depth: u32) -> Result<String> {
    let mut source = RUST_FIXTURE.to_owned();
    let mut previous = "workload".to_owned();
    for level in 0..depth {
        let name = format!("batch_{level}");
        writeln!(source, "\n#[inline(never)]\nfn {name}() -> i32 {{")?;
        for _ in 0..WIDTH {
            writeln!(
                source,
                "    let status = {previous}();\n    if status != 0 {{ return status; }}"
            )?;
        }
        source.push_str("    0\n}\n");
        previous = name;
    }
    writeln!(
        source,
        "\nfn main() {{ std::process::exit({previous}()); }}"
    )?;
    Ok(source)
}

struct Case {
    language: &'static str,
    backend: &'static str,
    executable: PathBuf,
    command: Command,
    builds: Vec<Metrics>,
    launches: Vec<Metrics>,
}

fn create_case(
    root: &Path,
    language: &'static str,
    backend: &'static str,
    hue: &Path,
    rustc: &Path,
    depth: u32,
) -> Result<Case> {
    let cwd = root.join(format!("{}-{backend}", language.to_lowercase()));
    fs::create_dir(&cwd)?;
    let executable = cwd.join(EXE_NAME);
    let mut command = if language == "Hue" {
        let source = cwd.join("main.hue");
        fs::write(&source, hue_source(depth)?)?;
        let mut command = Command::new(hue);
        command
            .arg("build")
            .arg(&source)
            .args([
                "--backend",
                backend,
                "--release",
                "--clean",
                "--timings",
                "--json",
                "--out",
            ])
            .arg(&executable);
        command
    } else {
        let source = cwd.join("main.rs");
        fs::write(&source, rust_source(depth)?)?;
        let mut command = Command::new(rustc);
        command
            .args(["--edition=2024", "-C", "opt-level=2", "--cfg"])
            .arg(format!("growable_{backend}"))
            .arg("-o")
            .arg(&executable)
            .arg(&source);
        command
    };
    command.current_dir(cwd);
    Ok(Case {
        language,
        backend,
        executable,
        command,
        builds: Vec::new(),
        launches: Vec::new(),
    })
}

fn main() -> Result<()> {
    let opts = Options::parse();
    if opts.depth > 6 {
        return Err("--depth must be 0..6".into());
    }
    samples_at_least(opts.samples, 3)?;
    let hue = required_executable(&opts.hue)?;
    let rustc = tool_path(&opts.rustc);
    let temporary = tempfile::Builder::new()
        .prefix("hue-growable-bench-")
        .tempdir()?;
    let mut cases = [
        ("Hue", "c"),
        ("Hue", "cranelift"),
        ("Rust", "enum"),
        ("Rust", "boxed"),
    ]
    .into_iter()
    .map(|(lang, backend)| create_case(temporary.path(), lang, backend, &hue, &rustc, opts.depth))
    .collect::<Result<Vec<_>>>()?;
    let count = cases.len();
    for index in 0..=opts.samples {
        // Interleave builds and initial launches across configurations.
        for shift in 0..count {
            let case = &mut cases[(index + shift) % count];
            let row = if case.language == "Hue" {
                build(&mut case.command, opts.rss)?
            } else {
                let (wall, rss) = compiler(&mut case.command)?;
                let mut row = Metrics::from([("wall_ms".into(), wall)]);
                if let Some(rss) = rss.filter(|_| opts.rss) {
                    row.insert("sampled_process_tree_rss_bytes".into(), rss as f64);
                }
                row
            };
            execute(
                &case.executable,
                &[],
                0,
                false,
                false,
                false,
                Duration::from_secs(60),
            )?;
            if index != 0 {
                case.builds.push(row);
            }
        }
    }
    // Measure unchanged executables separately from first launch after linking.
    for index in 0..=opts.samples {
        for shift in 0..count {
            let case = &mut cases[(index + shift) % count];
            let row = run_executable(&case.executable, 0)?;
            if index != 0 {
                case.launches.push(row);
            }
        }
    }
    for case in cases {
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
                "language":case.language, "backend":case.backend, "samples":opts.samples,
                "workloads":WIDTH.pow(opts.depth), "exe_bytes":fs::metadata(&case.executable)?.len(), "metrics":metrics,
            })
        );
    }
    Ok(())
}
use serde_json::Value;
