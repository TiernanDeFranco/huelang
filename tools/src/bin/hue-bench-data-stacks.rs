#[path = "../bench/mod.rs"]
mod bench;
#[path = "../benchmark_process.rs"]
mod benchmark_process;
#[path = "../bench/data_stacks.rs"]
mod data_stacks;
use bench::{Metrics, Result, binary, build, merge, summarize};
use benchmark_process::run_executable;
use clap::Parser;
use data_stacks::{SALT, WIDTH, checksum, workload};
use serde_json::json;
use std::{fs, path::PathBuf, process::Command};

#[derive(Parser)]
#[command(about = "Measure matched fixed, data-stack and heap array workloads")]
struct Args {
    #[arg(long)]
    hue: PathBuf,
    #[arg(long, default_value_t = 5)]
    depth: u32,
    #[arg(long, default_value_t = 11)]
    samples: usize,
    #[arg(long,num_args=1..,value_parser=["fixed","data","heap"],default_values=["fixed","data","heap"])]
    storage: Vec<String>,
    #[arg(long,num_args=1..,value_parser=["dev","release"],default_values=["dev","release"])]
    profiles: Vec<String>,
    #[arg(long,num_args=1..,value_parser=["c","cranelift"],default_values=["c","cranelift"])]
    backends: Vec<String>,
    #[arg(long)]
    rss: bool,
    #[arg(long)]
    proof_cache: bool,
    #[arg(long)]
    edit: bool,
}
struct Case<'a> {
    storage: &'a str,
    profile: &'a str,
    backend: &'a str,
    exe: PathBuf,
    file: PathBuf,
    source: String,
    command: Command,
    builds: Vec<Metrics>,
    launches: Vec<Metrics>,
}
fn main() -> Result<()> {
    let args = Args::parse();
    if args.depth > 5 || args.samples < 3 {
        return Err("--depth must be 0..5 and --samples must be at least 3".into());
    }
    if args.edit && !args.proof_cache {
        return Err("--edit requires --proof-cache".into());
    }
    let hue = fs::canonicalize(&args.hue)?;
    let root = tempfile::Builder::new()
        .prefix("hue-data-stacks-")
        .tempdir()?;
    let mut cases = vec![];
    let rounds = WIDTH.pow(args.depth);
    let mut expected = checksum(rounds, SALT);
    for storage in &args.storage {
        for profile in &args.profiles {
            for backend in &args.backends {
                let dir = root.path().join(format!("{storage}-{profile}-{backend}"));
                fs::create_dir(&dir)?;
                let file = dir.join("main.hue");
                let exe = dir.join(binary("app"));
                let source = workload(storage, args.depth as usize);
                fs::write(&file, &source)?;
                let mut command = Command::new(&hue);
                command
                    .current_dir(&dir)
                    .arg("build")
                    .arg(&file)
                    .args(["--backend", backend, "--timings", "--json", "--out"])
                    .arg(&exe);
                if args.proof_cache {
                    command.arg("--proof-cache").arg(dir.join("proof.cache"));
                } else {
                    command.arg("--clean");
                }
                if profile == "release" {
                    command.arg("--release");
                }
                cases.push(Case {
                    storage,
                    profile,
                    backend,
                    exe,
                    file,
                    source,
                    command,
                    builds: vec![],
                    launches: vec![],
                });
            }
        }
    }
    for sample in 0..=args.samples {
        let salt = SALT
            .checked_add(u32::try_from(sample)?)
            .ok_or("edit salt exceeds u32")?;
        if args.edit && sample != 0 {
            expected = checksum(rounds, salt);
        }
        let count = cases.len();
        for index in 0..count {
            let case = &mut cases[(sample + index) % count];
            if args.edit && sample != 0 {
                fs::write(
                    &case.file,
                    case.source.replace(&SALT.to_string(), &salt.to_string()),
                )?;
            }
            let row = build(&mut case.command, args.rss)?;
            run_executable(&case.exe, expected)?;
            if sample != 0 {
                case.builds.push(row);
            }
        }
    }
    for sample in 0..=args.samples {
        let count = cases.len();
        for index in 0..count {
            let case = &mut cases[(sample + index) % count];
            let row = run_executable(&case.exe, expected)?;
            if sample != 0 {
                case.launches.push(row);
            }
        }
    }
    for case in cases {
        println!(
            "{}",
            json!({"storage":case.storage,"profile":case.profile,"backend":case.backend,
            "proof_cache":args.proof_cache,"edited":args.edit,"samples":args.samples,"rounds":rounds,
            "exe_bytes":fs::metadata(case.exe)?.len(),"metrics":merge(summarize(&case.builds),summarize(&case.launches))})
        );
    }
    Ok(())
}
