//! Compare trait layouts against matching values, calls, and checksums.
#[path = "../bench/mod.rs"]
mod bench;
#[path = "../benchmark_process.rs"]
mod process;
use bench::compiler;
use clap::{Parser, ValueEnum};
use process::{Result, execute, samples_at_least, stats, tool_path, workspace};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
enum Workload {
    Homogeneous,
    Predictable,
    Randomized,
    All,
}
impl Workload {
    fn name(self) -> &'static str {
        match self {
            Self::Homogeneous => "homogeneous",
            Self::Predictable => "predictable",
            Self::Randomized => "randomized",
            Self::All => "all",
        }
    }
}
const WORKLOADS: [Workload; 3] = [
    Workload::Homogeneous,
    Workload::Predictable,
    Workload::Randomized,
];
const DESIGNS: [(&str, &str); 5] = [
    ("boxed", "boxed"),
    ("grouped", "grouped"),
    ("borrowed", "borrowed"),
    ("enum", "enum_storage"),
    ("generic", "generic"),
];

#[derive(Parser)]
#[command(about = "Compare trait-value representations with matching values and calls")]
struct Options {
    #[arg(long, default_value = "rustc")]
    rustc: PathBuf,
    #[arg(long, default_value_t = 100_000)]
    items: usize,
    #[arg(long, default_value_t = 24)]
    rounds: usize,
    #[arg(long, default_value_t = 9)]
    samples: usize,
    #[arg(long, value_enum, default_value = "predictable")]
    workload: Workload,
}

fn reference(items: usize, rounds: usize, workload: Workload) -> (u64, u64, usize) {
    let mut circles = (0..items)
        .map(|i| workload == Workload::Homogeneous || i % 7 < 5)
        .collect::<Vec<_>>();
    if workload == Workload::Randomized {
        let mut state = 0x4D595DF4D0F33173_u64;
        for tail in (1..items).rev() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            circles.swap(tail, (state % (tail + 1) as u64) as usize);
        }
    }
    let scores = circles
        .iter()
        .enumerate()
        .map(|(i, circle)| {
            let base = (i % 251) as u64;
            if *circle { 3 * base + 1 } else { base + 15 }
        })
        .collect::<Vec<_>>();
    let mut checksum = 0_u64;
    for _ in 0..rounds {
        for score in &scores {
            checksum = checksum.rotate_left(7).wrapping_add(*score);
        }
    }
    (
        checksum,
        scores.iter().sum::<u64>() * rounds as u64,
        circles.into_iter().filter(|c| *c).count(),
    )
}
fn run(
    program: &Path,
    items: usize,
    rounds: usize,
    workload: Workload,
) -> Result<Map<String, Value>> {
    let args = [
        items.to_string(),
        rounds.to_string(),
        workload.name().into(),
    ];
    let result = execute(
        program,
        &args,
        0,
        true,
        true,
        false,
        Duration::from_secs(60),
    )?;
    let mut row = serde_json::from_slice::<Map<String, Value>>(&result.stdout)?;
    row.insert("process_ms".into(), json!(result.ms));
    row.insert("rss".into(), json!(result.peak_rss_bytes));
    Ok(row)
}

fn main() -> Result<()> {
    let opts = Options::parse();
    if !(1..=1_000_000).contains(&opts.items) || !(1..=100).contains(&opts.rounds) {
        return Err("use 1..1000000 items and 1..100 rounds".into());
    }
    samples_at_least(opts.samples, 1)?;
    let rustc = tool_path(&opts.rustc);
    let workloads = if opts.workload == Workload::All {
        WORKLOADS.to_vec()
    } else {
        vec![opts.workload]
    };
    let source = workspace().join("benchmarks/trait_representations.rs");
    let expected = workloads
        .iter()
        .map(|&name| (name, reference(opts.items, opts.rounds, name)))
        .collect::<Vec<_>>();
    let temporary = tempfile::Builder::new()
        .prefix("hue-trait-layout-")
        .tempdir()?;
    for (design, config) in DESIGNS {
        let selected = expected
            .iter()
            .filter(|(name, _)| design != "generic" || *name == Workload::Homogeneous)
            .collect::<Vec<_>>();
        if selected.is_empty() {
            continue;
        }
        let extension = if cfg!(windows) { ".exe" } else { "" };
        let program = temporary.path().join(format!("{design}{extension}"));
        let mut command = Command::new(&rustc);
        command
            .current_dir(temporary.path())
            .args(["--edition=2024", "--cfg", config, "-C", "opt-level=2"])
            .arg(&source)
            .arg("-o")
            .arg(&program);
        let mut observations: Vec<BTreeMap<String, Vec<f64>>> =
            vec![BTreeMap::new(); selected.len()];
        for sample in 0..=opts.samples {
            let (build_ms, compiler_rss) = compiler(&mut command)?;
            for (i, (workload, (checksum, batch, _))) in selected.iter().copied().enumerate() {
                let mut row = run(&program, opts.items, opts.rounds, *workload)?;
                let observed = row.remove("checksum").and_then(|value| value.as_u64());
                if observed != Some(*checksum) {
                    return Err(format!(
                        "{design}/{} checksum differs from the reference",
                        workload.name()
                    )
                    .into());
                }
                for key in ["batch_sum", "ordered_sum"] {
                    match row.remove(key) {
                        Some(Value::Null) => {}
                        Some(value) if value.as_u64() == Some(*batch) => {}
                        _ => {
                            return Err(format!(
                                "{design}/{} {key} differs from the reference",
                                workload.name()
                            )
                            .into());
                        }
                    }
                }
                if sample != 0 {
                    row.insert("build_ms".into(), json!(build_ms));
                    row.insert("compiler_rss".into(), json!(compiler_rss));
                    for (key, value) in row {
                        let column = observations[i].entry(key).or_default();
                        if let Some(value) = value.as_f64() {
                            column.push(value);
                        }
                    }
                }
            }
        }
        for ((workload, (checksum, _, circles)), columns) in selected.into_iter().zip(observations)
        {
            let metrics = columns
                .into_iter()
                .map(|(key, series)| (key, stats(series)))
                .collect::<Map<_, _>>();
            println!(
                "{}",
                json!({
                    "design":design, "workload":workload.name(), "items":opts.items, "circles":circles, "rectangles":opts.items - circles,
                    "rounds":opts.rounds, "samples":opts.samples, "checksum":checksum, "exe_bytes":fs::metadata(&program)?.len(), "metrics":metrics,
                })
            );
        }
    }
    Ok(())
}
