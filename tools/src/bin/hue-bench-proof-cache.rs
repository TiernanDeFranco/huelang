#[path = "../bench/mod.rs"]
mod bench;
use bench::{Metrics, Result, repo, summarize, versioned_build};
use clap::Parser;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Parser)]
#[command(about = "Measure clean and warm persistent proof-cache verification")]
struct Args {
    #[arg(long)]
    cli: Vec<PathBuf>,
    #[arg(long, default_value_t = 25)]
    samples: usize,
    #[arg(long)]
    project: Option<PathBuf>,
}
const FIELDS: [&str; 4] = ["ok", "status", "diagnostics", "verification"];
const MODES: [&str; 2] = ["clean", "persistent-warm"];

fn verify(cli: &Path, project: &Path, cache: &Path, mode: &str) -> Result<(Metrics, Value)> {
    let mut cmd = Command::new(cli);
    cmd.current_dir(repo())
        .arg("verify")
        .arg(project)
        .args([
            "--assume-allocation-success",
            "--timings",
            "--json",
            "--proof-cache",
        ])
        .arg(cache);
    if mode == "clean" {
        cmd.arg("--clean");
    }
    let (result, wall, _) = versioned_build(&mut cmd, false)?;
    if result["ok"] != true {
        return Err(format!("{cli:?} {mode}: {}", result["diagnostics"]).into());
    }
    let [timing] = result["timings"]
        .as_array()
        .ok_or("expected timing array")?
        .as_slice()
    else {
        return Err("expected one timing report".into());
    };
    let cache = &timing["persistent_cache"];
    if mode == "clean" && !cache.is_null() {
        return Err("persistent cache loaded in a clean run".into());
    }
    if mode == "persistent-warm" && cache["status"] != "loaded" {
        return Err("persistent cache did not load".into());
    }
    let mut out = Metrics::new();
    out.insert("wall_ms".into(), wall);
    for (name, field) in [
        ("verify_ms", "verify_ms"),
        ("cache_ms", "cache_ms"),
        ("proof_hits", "cache_hits"),
        ("proof_misses", "cache_misses"),
    ] {
        out.insert(
            name.into(),
            timing[field].as_f64().ok_or("missing timing field")?,
        );
    }
    Ok((out, result))
}
fn same(actual: &Value, expected: &Value, label: &str) -> Result<()> {
    for field in FIELDS {
        if actual[field] != expected[field] {
            return Err(format!("{label}: verification differs in {field}").into());
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.samples == 0 {
        return Err("--samples must be positive".into());
    }
    let clis = if args.cli.is_empty() {
        vec![repo().join("target/release").join(bench::binary("hue"))]
    } else {
        args.cli
    };
    let clis: Vec<_> = clis
        .iter()
        .map(std::fs::canonicalize)
        .collect::<std::io::Result<_>>()?;
    if clis.iter().collect::<std::collections::BTreeSet<_>>().len() != clis.len() {
        return Err("each --cli must resolve to a different file".into());
    }
    let project = std::fs::canonicalize(
        args.project
            .unwrap_or_else(|| repo().join("examples/representative")),
    )?;
    let dir = tempfile::Builder::new()
        .prefix("hue-proof-bench-")
        .tempdir()?;
    let mut cases = vec![];
    let mut reference = None;
    for (i, cli) in clis.iter().enumerate() {
        let cache = dir.path().join(format!("proofs-{i}.json"));
        let (_, clean) = verify(cli, &project, &cache, "clean")?;
        let (_, prime) = verify(cli, &project, &cache, "prime")?;
        same(&prime, &clean, &format!("{cli:?} prime"))?;
        if let Some(previous) = &reference {
            same(&clean, previous, &format!("{cli:?}"))?;
        } else {
            reference = Some(clean);
        }
        for mode in MODES {
            cases.push((cli, cache.clone(), mode, vec![]));
        }
    }
    for i in 0..args.samples {
        for j in 0..cases.len() {
            let index = if i % 2 == 0 { j } else { cases.len() - j - 1 };
            let (cli, cache, mode, rows) = &mut cases[index];
            let (sample, proof) = verify(cli, &project, cache, mode)?;
            same(
                &proof,
                reference.as_ref().unwrap(),
                &format!("{cli:?} {mode}, sample {}", i + 1),
            )?;
            rows.push(sample);
        }
    }
    for (cli, _, mode, samples) in cases {
        println!(
            "{}",
            bench::merge(
                json!({ "cli":cli, "mode":mode,"samples":args.samples }),
                summarize(&samples)
            )
        );
    }
    Ok(())
}
