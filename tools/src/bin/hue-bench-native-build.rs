#[path = "../bench/mod.rs"]
mod bench;
#[path = "../bench/native_build_sources.rs"]
mod source;
use bench::{
    Metrics, Result, binary, elapsed_ms, merge, numeric_fields, run, summarize, versioned_build,
};
use clap::Parser;
use serde_json::json;
use source::{ADAPTER, HEADER, LANE, MODEL, PROTOCOL};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

#[derive(Parser)]
#[command(
    about = "Measure native Hue telemetry builds, proof-cache edits, RSS and executable launch"
)]
struct Args {
    #[arg(long)]
    hue: Option<PathBuf>,
    #[arg(long)]
    cc: Option<PathBuf>,
    #[arg(long)]
    jobs: Option<usize>,
    #[arg(
        long,
        value_delimiter = ',',
        default_value = "10000,100000,300000,1000000"
    )]
    lines: Vec<usize>,
    #[arg(long,value_delimiter=',',value_parser=["dev","release"],default_value="dev,release")]
    profiles: Vec<String>,
    #[arg(long,value_delimiter=',',value_parser=["clean","proof"],default_value="clean,proof")]
    modes: Vec<String>,
    #[arg(long, default_value_t = 5)]
    samples: usize,
    #[arg(long,default_value_t=16*1024*1024)]
    budget: u64,
    #[arg(long, default_value_t = 0)]
    edits: usize,
    #[arg(long, default_value_t = 0)]
    run_samples: usize,
}

fn generate(dir: &Path, target: usize) -> Result<(Vec<OsString>, usize, usize)> {
    let mut libs = vec![];
    let mut lines = 0;
    for (name, source) in [
        ("protocol", PROTOCOL.to_owned()),
        ("model", MODEL.to_owned()),
        ("adapter_a", ADAPTER.replace("FALLBACK", "0")),
        ("adapter_b", ADAPTER.replace("FALLBACK", "1")),
    ] {
        let package = dir.join("deps").join(name);
        fs::create_dir_all(&package)?;
        let entry = package.join("lib.hue");
        lines += source.lines().count();
        fs::write(&entry, source)?;
        libs.extend([
            OsString::from("--extern"),
            OsString::from(format!("{name}={}", entry.display())),
        ]);
    }
    let mut modules = vec![];
    let mut lanes = 0;
    while modules.is_empty() || lines < target {
        let name = format!("telemetry_{}", modules.len());
        let count = (target.saturating_sub(lines) / (LANE.lines().count() + 1)).clamp(1, 80);
        let mut code = HEADER.to_owned();
        for i in 0..count {
            code.push_str(&LANE.replace("NUM", &i.to_string()));
        }
        code.push_str("pkg fn run(sensor: &Sensor) -> i32 {\n");
        for i in 0..count - 1 {
            code.push_str(&format!("    lane_{i}(sensor, 1);\n"));
        }
        code.push_str(&format!("    lane_{}(sensor, 2)\n}}\n", count - 1));
        fs::write(dir.join(format!("{name}.hue")), &code)?;
        modules.push(name);
        lines += code.lines().count();
        lanes += count;
    }
    let mut main = String::from(
        "use model::lib::Sensor;\nfn main() -> i32 {\n    let sensor = Sensor { channels: [2, 6] };\n",
    );
    for name in &modules[..modules.len() - 1] {
        main.push_str(&format!("    {name}::run(&sensor);\n"));
    }
    main.push_str(&format!(
        "    {}::run(&sensor)\n}}\n",
        modules.last().unwrap()
    ));
    fs::write(dir.join("main.hue"), &main)?;
    Ok((libs, lines + main.lines().count(), lanes))
}

fn build(cmd: &mut Command) -> Result<Metrics> {
    let (payload, wall, peak) = versioned_build(cmd, true)?;
    let phase = &payload["timings"][0];
    let cache = &phase["persistent_cache"];
    let mut row = numeric_fields(&[phase, &payload["native"]]);
    row.extend([
        ("wall_ms".into(), wall),
        ("proof_hits".into(), cache["hits"].as_f64().unwrap_or(0.0)),
        (
            "proof_bytes".into(),
            cache["bytes_after"].as_f64().unwrap_or(0.0),
        ),
    ]);
    if let Some(peak) = peak {
        row.insert("sampled_tree_rss_bytes".into(), peak as f64);
    }
    Ok(row)
}
fn execute(output: &Path, dir: &Path) -> Result<Metrics> {
    let start = Instant::now();
    run(Command::new(output).current_dir(dir), 2)?;
    Ok(Metrics::from([(
        "executable_wall_ms".into(),
        elapsed_ms(start),
    )]))
}
fn collect(args: &Args, hue: &Path, dir: &Path, target: usize) -> Result<()> {
    let (externs, lines, lanes) = generate(dir, target)?;
    let output = dir.join(binary("app"));
    let cache = dir.join("proof.hue-cache");
    let command = |profile: &str, cached: bool| {
        let mut command = Command::new(hue);
        command
            .current_dir(dir)
            .arg("build")
            .arg(dir.join("main.hue"))
            .arg("--out")
            .arg(&output)
            .args(["--timings", "--json"])
            .args(&externs);
        if let Some(cc) = &args.cc {
            command.arg("--cc").arg(cc);
        }
        if let Some(jobs) = args.jobs {
            command.arg("--jobs").arg(jobs.to_string());
        }
        if profile == "release" {
            command.arg("--release");
        }
        if cached {
            command
                .arg("--proof-cache")
                .arg(&cache)
                .arg("--proof-cache-budget")
                .arg(args.budget.to_string());
        } else {
            command.arg("--clean");
        }
        command
    };
    for profile in &args.profiles {
        for mode in &args.modes {
            let mut cmd = command(profile, mode == "proof");
            if mode == "proof" {
                build(&mut cmd)?;
            }
            let mut samples = vec![];
            for _ in 0..args.samples {
                samples.push(build(&mut cmd)?);
            }
            if samples
                .last()
                .unwrap()
                .get("functions")
                .copied()
                .unwrap_or(0.)
                < lanes as f64
            {
                return Err("the emitted runtime must include every lane".into());
            }
            let mut executable = vec![];
            for _ in 0..args.run_samples.max(1) {
                executable.push(execute(&output, dir)?);
            }
            let mut metrics = summarize(&samples);
            if args.run_samples != 0 {
                metrics = merge(metrics, summarize(&executable));
            }
            println!(
                "{}",
                json!({"target_lines":target,"lines":lines,"lanes":lanes,"profile":profile,
            "mode":mode,"samples":args.samples,"run_samples":args.run_samples,"metrics":metrics})
            );
        }
    }
    if args.edits > 0 {
        let source = dir.join("telemetry_0.hue");
        let original = fs::read_to_string(&source)?;
        let mut peak = 0;
        let mut plateau = vec![];
        let mut rows = vec![];
        let mut cmd = command("dev", true);
        for i in 0..args.edits {
            fs::write(
                &source,
                original.replacen("*address = 7;", &format!("*address = {};", i + 7), 1),
            )?;
            let row = build(&mut cmd)?;
            let retained = fs::metadata(&cache).map(|m| m.len()).unwrap_or(0);
            if retained as f64 != row["proof_bytes"] || retained > args.budget {
                return Err("retained cache size differs from report or exceeds budget".into());
            }
            let names = fs::read_dir(dir.join(".hue-native"))?
                .filter_map(|f| f.ok())
                .map(|f| f.file_name())
                .collect::<Vec<_>>();
            if names != [OsString::from("owner")] {
                return Err(
                    format!("native scratch outputs remained after build: {names:?}").into(),
                );
            }
            if fs::read_dir(dir)?.filter_map(|f| f.ok()).any(|f| {
                let name = f.file_name();
                let s = name.to_string_lossy();
                s.starts_with(".hue-proof-") && s.ends_with(".tmp")
            }) {
                return Err("temporary proof file remained after build".into());
            }
            peak = peak.max(retained + fs::metadata(&output)?.len());
            plateau.push(retained);
            rows.push(row);
        }
        execute(&output, dir)?;
        println!(
            "{}",
            json!({"target_lines":target,"mode":"edits","cycles":args.edits,
            "peak_retained_executable_and_proof_bytes":peak,"last_20_proof_bytes":&plateau[plateau.len().saturating_sub(20)..],
            "metrics":summarize(&rows)})
        );
    }
    Ok(())
}
fn main() -> Result<()> {
    let args = Args::parse();
    if args.samples == 0 || args.lines.contains(&0) {
        return Err("--samples and line counts must be positive".into());
    }
    let hue = fs::canonicalize(
        args.hue
            .clone()
            .unwrap_or_else(|| bench::repo().join("target/release").join(binary("hue"))),
    )?;
    for target in &args.lines {
        let dir = tempfile::Builder::new()
            .prefix("hue-native-bench-")
            .tempdir()?;
        collect(&args, &hue, dir.path(), *target)?;
    }
    Ok(())
}
