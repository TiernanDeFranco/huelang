//! Compare native counted loops and lazy Range traversal in a particle update.
#[path = "../bench/mod.rs"]
mod bench;

use bench::{Result, binary, merge};
use clap::Parser;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[path = "../bench/callback.rs"]
mod callback_impl;
use callback_impl::{build, compiler_path, measurement, median, order, output_size, text};

const HARNESS: &str = include_str!("../../../benchmarks/iterators/harness.c");
const PROGRAM: &str = include_str!("../../../benchmarks/iterators/particle.hue.in");

#[derive(Parser)]
#[command(about = "Compare native counted loops and lazy Range traversal in a particle update.")]
struct Args {
    hue: PathBuf,
    #[arg(long, default_value_t = 9)]
    samples: usize,
}

fn measure(hue: &Path, root: &Path, backend: &str, samples: usize) -> Result<Value> {
    let source = root.join("main.hue");
    let variants = [("direct", "0..16"), ("cursor", "range(0, 32).take(16)")];
    let exe = variants.map(|(name, _)| root.join(binary(name)));
    let mut builds: [Vec<f64>; 2] = Default::default();
    let mut runtimes: [Vec<f64>; 2] = Default::default();
    let mut checksum: Option<String> = None;
    for sample in 0..samples {
        for index in order::<2>(sample) {
            fs::write(&source, PROGRAM.replace("ITERATION", variants[index].1))?;
            builds[index].push(build(hue, root, backend, &exe[index])?.0);
        }
    }
    for sample in 0..=samples {
        for index in order::<2>(sample) {
            let run = text(Command::new(&exe[index]).current_dir(root))?;
            let (elapsed, sum) = measurement(&run)?;
            if let Some(expected) = &checksum {
                if sum != expected {
                    return Err(format!("{backend}: checksum {sum} != {expected}").into());
                }
            } else {
                checksum = Some(sum.to_owned());
            }
            if sample != 0 {
                runtimes[index].push(elapsed);
            }
        }
    }
    let mut paths = json!({});
    for (index, (name, _)) in variants.iter().enumerate() {
        paths[*name] = merge(
            json!({
                "median_clean_build_ms": median(&builds[index])?,
                "median_ns_per_particle": median(&runtimes[index])?
            }),
            output_size(hue, root, &exe[index])?,
        );
    }
    let output = root.join(binary("tiny"));
    let mut images = Vec::new();
    for imports in ["", "use std::iter::range;\n"] {
        fs::write(&source, format!("{imports}fn main() -> i32 {{ 0 }}\n"))?;
        build(hue, root, backend, &output)?;
        images.push(fs::read(&output)?);
    }
    Ok(json!({
        "checksum": checksum.ok_or("no particle checksum")?,
        "paths": paths,
        "unused_iterator_import_bytes": images[1].len() as i64 - images[0].len() as i64,
        "unused_iterator_import_image_equal": images[0] == images[1]
    }))
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.samples == 0 {
        return Err("--samples must be positive".into());
    }
    let hue = compiler_path(&args.hue)?;
    let work = tempfile::Builder::new()
        .prefix("hue-iterator-bench-")
        .tempdir()?;
    let root = work.path();
    fs::write(root.join("harness.c"), HARNESS)?;
    let mut result = json!({});
    for backend in ["cranelift", "c"] {
        result[backend] = measure(&hue, root, backend, args.samples)?;
    }
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
