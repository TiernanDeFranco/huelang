#[path = "../bench/mod.rs"]
mod bench;
use bench::Result;
use clap::Parser;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(about = "Compare matching metrics from representative benchmark CSVs")]
struct Args {
    baseline: PathBuf,
    improved: PathBuf,
    #[arg(long, default_value = "wall_ms")]
    metric: String,
}

fn csv(source: &str) -> Result<Vec<Vec<String>>> {
    let normalized = source.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut chars = normalized.chars().peekable();
    let mut rows = vec![];
    let mut row = vec![];
    let mut field = String::new();
    let mut quoted = false;
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            '"' => quoted = !quoted,
            ',' | '\n' if !quoted => {
                row.push(std::mem::take(&mut field));
                if ch == '\n' {
                    rows.push(std::mem::take(&mut row));
                }
            }
            _ => field.push(ch),
        }
    }
    if quoted {
        return Err("unclosed quoted CSV field".into());
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    Ok(rows)
}

fn read(path: &Path, metric: &str) -> Result<BTreeMap<String, (usize, f64, f64)>> {
    let rows = csv(&fs::read_to_string(path)?)?;
    let header = rows.first().ok_or("empty CSV input")?;
    let idx: Vec<_> = ["metric", "scenario", "samples", "median", "p95"]
        .iter()
        .map(|key| {
            header
                .iter()
                .position(|h| h == key)
                .ok_or_else(|| format!("missing column {key}"))
        })
        .collect::<std::result::Result<_, _>>()?;
    let mut output = BTreeMap::new();
    for row in rows.iter().skip(1) {
        if row.get(idx[0]).map(String::as_str) != Some(metric) {
            continue;
        }
        let field = |i: usize| row.get(idx[i]).ok_or("missing CSV field");
        let key = field(1)?.clone();
        let values = (field(2)?.parse()?, field(3)?.parse()?, field(4)?.parse()?);
        if output.insert(key.clone(), values).is_some() {
            return Err(format!("{}: duplicate {key}, {metric}", path.display()).into());
        }
    }
    if output.is_empty() {
        return Err(format!("{}: no rows for {metric}", path.display()).into());
    }
    Ok(output)
}

fn main() -> Result<()> {
    let args = Args::parse();
    let first = read(&args.baseline, &args.metric)?;
    let second = read(&args.improved, &args.metric)?;
    if first.keys().ne(second.keys()) {
        return Err("runs must contain identical scenarios".into());
    }
    println!("### {}\n", args.metric);
    println!(
        "| Scenario | Samples | Baseline median | Current median | Baseline p95 | Current p95 |"
    );
    println!("| --- | ---: | ---: | ---: | ---: | ---: |");
    for (case, (n, old_median, old_p95)) in first {
        let (m, new_median, new_p95) = second[&case];
        if n != m {
            return Err(format!("{case}: sample count differs ({n} vs {m})").into());
        }
        println!(
            "| {case} | {n} | {old_median:.3} | {new_median:.3} | {old_p95:.3} | {new_p95:.3} |"
        );
    }
    Ok(())
}
