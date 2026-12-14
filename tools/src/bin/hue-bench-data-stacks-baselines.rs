#[path = "../bench/mod.rs"]
mod bench;
#[path = "../benchmark_process.rs"]
mod benchmark_process;
#[path = "../bench/data_stacks.rs"]
mod data_stacks;
use bench::{Metrics, Result, binary, elapsed_ms, merge, repo, run, summarize, tool_path};
use benchmark_process::run_executable;
use clap::Parser;
use data_stacks::{SALT, WIDTH, checksum, workload};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

#[derive(Parser)]
#[command(about = "Compare matched standalone C, Rust and optional Hue storage workloads")]
struct Args {
    #[arg(long)]
    clang: PathBuf,
    #[arg(long, default_value = "rustc")]
    rustc: PathBuf,
    #[arg(long)]
    hue: Option<PathBuf>,
    #[arg(long, default_value_t = 11)]
    samples: usize,
    #[arg(long,num_args=1..,value_parser=["fixed","data","heap"],default_values=["fixed","data","heap"])]
    storage: Vec<String>,
    #[arg(long,num_args=1..,value_parser=["dev","release"],default_values=["dev","release"])]
    profiles: Vec<String>,
}
fn commands(
    language: &str,
    storage: &str,
    profile: &str,
    output: &Path,
    clang: &Path,
    rustc: &Path,
    hue: Option<&Path>,
) -> Result<Vec<Command>> {
    let source = repo().join("benchmarks");
    let release = profile == "release";
    let mut c = Command::new(clang);
    c.arg("-std=c11");
    if release {
        c.args(["-O2", "-fno-inline"]);
    } else {
        c.arg("-O0");
    }
    let c_source = source.join("data_stack_baseline.c");
    if language == "c" {
        let id = match storage {
            "fixed" => 0,
            "data" => 1,
            _ => 2,
        };
        c.arg(format!("-DSTORAGE={id}"))
            .arg(c_source)
            .arg("-o")
            .arg(output);
        return Ok(vec![c]);
    }
    if language == "rust" {
        let object = output.with_extension("o");
        let mut rust = Command::new(rustc);
        rust.args(["--edition=2024", "--crate-type=lib", "--emit=obj", "--cfg"])
            .arg(format!("storage=\"{storage}\""))
            .args([
                "-C",
                "panic=abort",
                "-C",
                if release {
                    "opt-level=2"
                } else {
                    "opt-level=0"
                },
            ])
            .arg(source.join("data_stack_baseline.rs"))
            .arg("-o")
            .arg(&object);
        c.arg("-DRUST_KERNEL")
            .arg(c_source)
            .arg(object)
            .arg("-o")
            .arg(output);
        return Ok(vec![rust, c]);
    }
    let file = output.with_extension("hue");
    fs::write(&file, workload(storage, 5))?;
    let mut cmd = Command::new(hue.ok_or("missing Hue CLI")?);
    cmd.arg("build")
        .arg(file)
        .args([
            "--backend",
            language.strip_prefix("hue-").ok_or("bad language")?,
            "--out",
        ])
        .arg(output)
        .arg("--clean");
    if release {
        cmd.arg("--release");
    }
    Ok(vec![cmd])
}
struct Case<'a> {
    language: &'a str,
    storage: &'a str,
    profile: &'a str,
    root: PathBuf,
    exe: PathBuf,
    commands: Vec<Command>,
    builds: Vec<Metrics>,
    launches: Vec<Metrics>,
}
fn main() -> Result<()> {
    let args = Args::parse();
    if args.samples < 7 {
        return Err("--samples must be at least 7".into());
    }
    let clang = tool_path(&args.clang)?;
    let rustc = tool_path(&args.rustc)?;
    let hue = args.hue.as_ref().map(fs::canonicalize).transpose()?;
    let mut languages = vec!["c", "rust"];
    if hue.is_some() {
        languages.extend(["hue-c", "hue-cranelift"]);
    }
    let temp = tempfile::Builder::new()
        .prefix("hue-data-stack-baselines-")
        .tempdir()?;
    let rounds = WIDTH.pow(5);
    let expected = checksum(rounds, SALT);
    let mut cases = vec![];
    for language in languages {
        for storage in &args.storage {
            for profile in &args.profiles {
                let root = temp.path().join(format!("{language}-{storage}-{profile}"));
                fs::create_dir(&root)?;
                let exe = root.join(binary("app"));
                let commands = commands(
                    language,
                    storage,
                    profile,
                    &exe,
                    &clang,
                    &rustc,
                    hue.as_deref(),
                )?;
                cases.push(Case {
                    language,
                    storage,
                    profile,
                    root,
                    exe,
                    commands,
                    builds: vec![],
                    launches: vec![],
                });
            }
        }
    }
    let count = cases.len();
    for sample in 0..=args.samples {
        for i in 0..count {
            let case = &mut cases[(i + sample) % count];
            let start = Instant::now();
            for command in &mut case.commands {
                run(command.current_dir(&case.root), 0)?;
            }
            let wall = elapsed_ms(start);
            run_executable(&case.exe, expected)?;
            if sample != 0 {
                case.builds.push(Metrics::from([("wall_ms".into(), wall)]));
            }
        }
    }
    for sample in 0..=args.samples {
        for i in 0..count {
            let case = &mut cases[(i + sample) % count];
            let row = run_executable(&case.exe, expected)?;
            if sample != 0 {
                case.launches.push(row);
            }
        }
    }
    for case in cases {
        println!(
            "{}",
            json!({"language":case.language,"storage":case.storage,"profile":case.profile,
            "rounds":rounds,"checksum":expected,"samples":args.samples,"exe_bytes":fs::metadata(case.exe)?.len(),
            "metrics":merge(summarize(&case.builds),summarize(&case.launches))})
        );
    }
    Ok(())
}
