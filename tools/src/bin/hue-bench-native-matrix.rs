#[path = "../bench/mod.rs"]
mod bench;
#[path = "../bench/native_matrix_sources.rs"]
mod source;
use bench::{Result, build_args, compiler, elapsed_ms, run, stats, tool_path};
use clap::Parser;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

#[derive(Parser)]
#[command(about = "Build and run a matched integer workload with a source edit")]
struct Args {
    #[arg(long)]
    hue: PathBuf,
    #[arg(long)]
    cc: Option<PathBuf>,
    #[arg(long)]
    rustc: Option<PathBuf>,
    #[arg(long,num_args=0..=1,default_missing_value="cranelift")]
    rust_cranelift: Option<String>,
    #[arg(long)]
    zig: Option<PathBuf>,
    #[arg(long)]
    odin: Option<PathBuf>,
    #[arg(long)]
    go: Option<PathBuf>,
    #[arg(long, default_value_t = 64)]
    steps: usize,
    #[arg(long, default_value_t = 150_000)]
    rounds: u32,
    #[arg(long, default_value_t = 5)]
    runs: usize,
}
fn checksum(keys: &[u32], rounds: u32) -> i32 {
    let mut v = 305_419_896u32;
    for _ in 0..rounds {
        for key in keys {
            v = ((v & 65_535) << 7) ^ (v >> 9) ^ key;
        }
    }
    (v % 251) as i32
}
fn source(language: &str, keys: &[u32], rounds: u32) -> (String, &'static str) {
    let (template, file, ending) = match language {
        "Hue C" | "Hue Cranelift" => (source::HUE, "main.hue", ");"),
        "C" => (source::C, "main.c", "u);"),
        "C++" => (source::C, "main.cpp", "u);"),
        "Rust" | "Rust Cranelift" => (source::RUST, "main.rs", ");"),
        "Zig" => (source::ZIG, "main.zig", ");"),
        "Odin" => (source::ODIN, "main.odin", ")"),
        _ => (source::GO, "main.go", ")"),
    };
    let body = keys
        .iter()
        .map(|key| format!("    v = lane(v, {key}{ending}"))
        .collect::<Vec<_>>()
        .join("\n");
    (
        template
            .replace("@@BODY@@", &body)
            .replace("@@ROUNDS@@", &rounds.to_string())
            .replace("@@START@@", "305419896"),
        file,
    )
}
fn artifact_bytes(dir: &Path, excluding: &Path) -> Result<u64> {
    let mut total = 0;
    for file in bench::files_under(dir)? {
        if file != excluding {
            total += fs::metadata(file)?.len();
        }
    }
    Ok(total)
}
fn main() -> Result<()> {
    let args = Args::parse();
    if args.steps == 0 || args.steps > 200 || args.rounds == 0 || args.runs == 0 {
        return Err("use positive rounds/runs and 1..200 steps".into());
    }
    let backend = match args.rust_cranelift.as_deref() {
        None => None,
        Some(_) if args.rustc.is_none() => return Err("--rust-cranelift requires --rustc".into()),
        Some("cranelift") => Some("cranelift".into()),
        Some(path) => Some(fs::canonicalize(path)?.to_string_lossy().into_owned()),
    };
    let tools = [
        ("Hue C", Some(&args.hue)),
        ("Hue Cranelift", Some(&args.hue)),
        ("C", args.cc.as_ref()),
        ("C++", args.cc.as_ref()),
        ("Rust", args.rustc.as_ref()),
        ("Zig", args.zig.as_ref()),
        ("Odin", args.odin.as_ref()),
        ("Go", args.go.as_ref()),
        ("Rust Cranelift", backend.as_ref().and(args.rustc.as_ref())),
    ];
    let keys: Vec<_> = (0..args.steps)
        .map(|i| ((i * 4099 + 7001) % 65536) as u32)
        .collect();
    let mut variants = vec![];
    for n in 0..=args.runs {
        let mut keys = keys.clone();
        keys[0] = keys[0]
            .checked_add(u32::try_from(
                (n + 1).checked_mul(100).ok_or("sample count too large")?,
            )?)
            .ok_or("sample count too large")?;
        variants.push(keys);
    }
    let checksums: Vec<_> = variants.iter().map(|v| checksum(v, args.rounds)).collect();
    println!(
        "{}",
        json!({"steps":args.steps,"rounds":args.rounds,"work":args.steps as u64*u64::from(args.rounds),"samples":args.runs})
    );
    let mut failed = false;
    for (language, program) in tools {
        if let Some(program) = program {
            let tool = tool_path(program)?;
            let dir = tempfile::Builder::new()
                .prefix("hue-native-bench-")
                .tempdir()?;
            for mode in ["clean", "edit"] {
                let workspace = dir.path().join(mode);
                fs::create_dir(&workspace)?;
                let mut rows = vec![];
                for (i, keys) in variants.iter().enumerate() {
                    let (contents, file) = source(language, keys, args.rounds);
                    let cwd = if mode == "edit" {
                        workspace.clone()
                    } else {
                        workspace.join(i.to_string())
                    };
                    fs::create_dir_all(&cwd)?;
                    let path = cwd.join(file);
                    fs::write(&path, contents)?;
                    let sample = (|| -> Result<(f64, Option<u64>, f64, u64, u64)> {
                        let mut command =
                            build_args(language, &tool, Path::new(file), mode, backend.as_deref());
                        let (build, peak) = compiler(command.current_dir(&cwd))?;
                        let executable = cwd.join("app.exe");
                        let start = Instant::now();
                        run(Command::new(&executable).current_dir(&cwd), checksums[i])?;
                        let wall = elapsed_ms(start);
                        Ok((
                            build,
                            peak,
                            wall,
                            fs::metadata(executable)?.len(),
                            artifact_bytes(&cwd, &path)?,
                        ))
                    })();
                    match sample {
                        Ok(row) if i != 0 => rows.push(row),
                        Ok(_) => {}
                        Err(err) => {
                            failed = true;
                            println!(
                                "{}",
                                json!({"language":language,"mode":mode,"error":err.to_string()})
                            );
                            break;
                        }
                    }
                }
                if rows.len() == args.runs {
                    let (median, p95) = stats(rows.iter().map(|row| row.0)).unwrap();
                    println!(
                        "{}",
                        json!({"language":language,"mode":mode,"build_median_ms":median,"build_p95_ms":p95,
                    "peak_compiler_tree_bytes":rows.iter().filter_map(|row|row.1).max(),
                    "run_process_median_ms":stats(rows.iter().map(|row|row.2)).unwrap().0,
                    "exe_bytes":stats(rows.iter().map(|row|row.3 as f64)).unwrap().0 as u64,
                    "project_output_bytes":stats(rows.iter().map(|row|row.4 as f64)).unwrap().0 as u64})
                    );
                }
            }
        }
    }
    if failed {
        return Err("one or more build matrix scenarios failed".into());
    }
    Ok(())
}
