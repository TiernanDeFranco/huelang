#[path = "../bench/mod.rs"]
mod bench;
use bench::{Result, binary, elapsed_ms, executable_image, repo, run, stats};
use clap::Parser;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

#[derive(Parser)]
#[command(about = "Verify hosted worker executables and measure clean/warm builds")]
struct Args {
    hue: PathBuf,
    #[arg(long, default_value_t = 5)]
    samples: usize,
}
fn measure(hue: &Path, dir: &Path, backend: &str, samples: usize) -> Result<Value> {
    let exe = dir.join(binary("main"));
    let sample = |clean: bool| -> Result<(f64, Value)> {
        let mut cmd = Command::new(hue);
        cmd.current_dir(dir)
            .args([
                "build",
                "main.hue",
                "--backend",
                backend,
                "--release",
                "--out",
            ])
            .arg(&exe)
            .args(["--timings", "--json"]);
        if clean {
            cmd.arg("--clean");
        } else {
            cmd.arg("--proof-cache").arg(dir.join("build.proofs"));
        }
        let start = Instant::now();
        let out = run(&mut cmd, 0)?;
        Ok((elapsed_ms(start), serde_json::from_slice(&out.stdout)?))
    };
    let mut cold = vec![];
    for _ in 0..samples {
        cold.push(sample(true)?.0);
    }
    sample(false)?;
    let mut warm = vec![];
    for _ in 0..samples {
        warm.push(sample(false)?);
    }
    run(Command::new(&exe).current_dir(dir), 0)?;
    let report = &warm.last().ok_or("no warm sample")?.1;
    let out = run(
        Command::new(hue)
            .current_dir(dir)
            .arg("size")
            .arg(&exe)
            .arg("--json"),
        0,
    )?;
    let sections: Value = serde_json::from_slice(&out.stdout)?;
    let code_bytes: u64 = sections["current"]["sections"]
        .as_array()
        .ok_or("missing sections")?
        .iter()
        .filter(|s| s["kind"] == "code")
        .filter_map(|s| s["virtual_bytes"].as_u64())
        .sum();
    let rounded = |v: f64| (v * 10.).round() / 10.;
    Ok(json!({
        "clean_ms":rounded(stats(cold).unwrap().0), "warm_ms":rounded(stats(warm.iter().map(|s|s.0)).unwrap().0),
        "reused_proofs":report["verification_cache"]["persistent"]["hits"], "c_units":report["native"]["c_units"],
        "file_bytes":fs::metadata(exe)?.len(),"code_bytes":code_bytes
    }))
}
fn main() -> Result<()> {
    let args = Args::parse();
    if args.samples == 0 {
        return Err("--samples must be positive".into());
    }
    let hue = fs::canonicalize(args.hue)?;
    let tmp = tempfile::Builder::new()
        .prefix("hue-parallel-build-")
        .tempdir()?;
    let tiny = "fn main() -> i32 { 0 }\n";
    let unused = format!("use std::parallel::pool_open; use std::thread::start_u64;\n{tiny}");
    let mut cases = vec![("tiny", tiny.into()), ("unused_imports", unused.clone())];
    for case in [
        "parallel_pool",
        "parallel_particles",
        "thread",
        "worker_channel",
    ] {
        cases.push((
            case,
            fs::read_to_string(repo().join("examples").join(case).join("main.hue"))?,
        ));
    }
    let mut result = json!({});
    for backend in ["cranelift", "c"] {
        for (name, source) in &cases {
            let dir = tmp.path().join(backend).join(name);
            fs::create_dir_all(&dir)?;
            fs::write(dir.join("main.hue"), source)?;
            result[backend][*name] = measure(&hue, &dir, backend, args.samples)?;
        }
        let dir = tmp.path().join(backend).join("tiny");
        let exe = dir.join(binary("main"));
        let before = executable_image(&exe)?;
        fs::write(dir.join("main.hue"), &unused)?;
        run(
            Command::new(&hue)
                .current_dir(&dir)
                .args([
                    "build",
                    "main.hue",
                    "--backend",
                    backend,
                    "--release",
                    "--out",
                ])
                .arg(&exe)
                .args(["--clean", "--json"]),
            0,
        )?;
        result[backend]["unused_imports_image_equal_ignoring_pe_timestamp"] =
            json!(before == executable_image(&exe)?);
    }
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
