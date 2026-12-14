//! Compare allocation-free timer and join tasks with synchronous Hue arithmetic.
#[path = "../bench/mod.rs"]
mod bench;

#[path = "../bench/callback.rs"]
mod callback;

use bench::{Result, binary, executable_image, merge};
use callback::{
    build, compiler_path, json_output, measurement, median, order, output_size, rounded, text,
    u64_field,
};
use clap::Parser;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const HARNESS: &str = include_str!("../../../benchmarks/async_tasks/harness.c");
const PROGRAM: &str = include_str!("../../../benchmarks/async_tasks/callbacks.hue.in");
const DIRECT: &str = include_str!("../../../benchmarks/async_tasks/direct.hue.inc");
const TIMER: &str = include_str!("../../../benchmarks/async_tasks/timer.hue.inc");

#[derive(Parser)]
#[command(about = "Compare allocation-free timer and join tasks with synchronous Hue arithmetic.")]
struct Args {
    hue: PathBuf,
    /// Build the ordinary program with this previous compiler.
    #[arg(long)]
    baseline: Option<PathBuf>,
    #[arg(long, default_value_t = 5)]
    samples: usize,
    #[arg(long, default_value_t = 500_000, value_parser = clap::value_parser!(u32).range(1..))]
    iterations: u32,
}

fn joined() -> String {
    TIMER.replace("fn step(input: u64)", r#"async fn marker() -> u64 {
    await sleep(2);
    0
}

async fn joined(value: u64) -> u64 {
    let results = await std::task::join(process(value), marker());
    let (answer, _) = results;
    answer
}

fn step(input: u64)"#)
        .replace("let task = process(value);", "let task = joined(value);")
        .replace("    match running.poll(value + 4) {",
            "    if !(running.poll(value + 2) is Poll::Pending) { return 0; }\n    match running.poll(value + 4) {")
}

fn write_program(root: &Path, body: &str, iterations: u32) -> Result<()> {
    fs::write(
        root.join("main.hue"),
        PROGRAM
            .replace("IMPLEMENTATION", body)
            .replace("ITERATIONS", &iterations.to_string()),
    )?;
    Ok(())
}

fn timed_callbacks(
    hue: &Path,
    root: &Path,
    backend: &str,
    samples: usize,
    iterations: u32,
) -> Result<Value> {
    let join = joined();
    let variants = [
        ("synchronous", DIRECT),
        ("timer_task", TIMER),
        ("joined_task", join.as_str()),
    ];
    let exe = variants.map(|(name, _)| root.join(binary(name)));
    let mut builds: [Vec<f64>; 3] = Default::default();
    let mut runtimes: [Vec<f64>; 3] = Default::default();
    let n = u64::from(iterations);
    let (cycles, tail) = (n / 10007, n % 10007);
    let expected = n + 3 * (cycles * 10007 * 10006 / 2 + tail * tail.saturating_sub(1) / 2);

    for sample in 0..samples {
        for index in order::<3>(sample) {
            write_program(root, variants[index].1, iterations)?;
            builds[index].push(build(hue, root, backend, &exe[index])?.0);
        }
    }
    for sample in 0..=samples {
        for index in order::<3>(sample) {
            let out = text(Command::new(&exe[index]).current_dir(root))?;
            let (elapsed, sum) = measurement(&out)?;
            if sum.parse::<u64>()? != expected {
                return Err(format!(
                    "{backend} {}: checksum {sum}, expected {expected}",
                    variants[index].0
                )
                .into());
            }
            if sample > 0 {
                runtimes[index].push(elapsed);
            }
        }
    }
    let mut result = json!({"checksum": expected, "iterations": iterations});
    for (index, (name, _)) in variants.iter().enumerate() {
        result[*name] = merge(
            json!({
                "median_clean_build_ms": rounded(median(&builds[index])?, 1),
                "median_ns_per_callback": rounded(median(&runtimes[index])?, 3)
            }),
            output_size(hue, root, &exe[index])?,
        );
    }
    Ok(result)
}

fn ordinary_sync(
    hue: &Path,
    baseline: Option<&Path>,
    root: &Path,
    backend: &str,
    samples: usize,
) -> Result<Value> {
    let source = root.join("main.hue");
    let output = root.join(binary("tiny"));
    fs::write(&source, "fn main() -> i32 { 0 }\n")?;
    let compilers: Vec<_> = baseline
        .map(|p| ("baseline", p))
        .into_iter()
        .chain([("current", hue)])
        .collect();
    let mut builds = vec![Vec::new(); compilers.len()];
    let mut images = vec![Vec::new(); compilers.len()];
    let mut results = json!({});
    for sample in 0..samples {
        for index in (0..compilers.len()).map(|i| {
            if sample.is_multiple_of(2) {
                i
            } else {
                compilers.len() - 1 - i
            }
        }) {
            let (name, compiler) = compilers[index];
            let (elapsed, report) = build(compiler, root, backend, &output)?;
            builds[index].push(elapsed);
            if sample == samples - 1 {
                text(Command::new(&output).current_dir(root))?;
                images[index] = executable_image(&output)?;
                results[name] = merge(
                    json!({
                        "foreign_c_units": u64_field(&report["native"], "c_units")?
                    }),
                    output_size(compiler, root, &output)?,
                );
            }
        }
    }
    for (index, (name, _)) in compilers.iter().enumerate() {
        results[*name]["median_clean_build_ms"] = json!(rounded(median(&builds[index])?, 1));
    }
    let current = images.last().ok_or("no current image")?;
    if baseline.is_some() {
        results["same_image_ignoring_pe_timestamp"] = json!(current == &images[0]);
    }
    fs::write(
        &source,
        "use std::task::sleep;\nuse std::fs::async_io::start_read;\nfn main() -> i32 { 0 }\n",
    )?;
    let (_, report) = build(hue, root, backend, &output)?;
    results["unused_task_import"] = merge(
        json!({
            "foreign_c_units": u64_field(&report["native"], "c_units")?,
            "same_image_ignoring_pe_timestamp": executable_image(&output)? == *current
        }),
        output_size(hue, root, &output)?,
    );
    Ok(results)
}

fn task_storage(hue: &Path, root: &Path, iterations: u32) -> Result<Value> {
    write_program(root, TIMER, iterations)?;
    let report = json_output(
        Command::new(hue)
            .current_dir(root)
            .args(["symbols", "main.hue", "--json"]),
    )?;
    let memory = json_output(
        Command::new(hue)
            .current_dir(root)
            .args(["check", "main.hue", "--memory", "--json"]),
    )?;
    if memory["memory"]["may_allocate_heap"] != false {
        return Err("timer benchmark must be heap-free".into());
    }
    let symbols = report["symbols"].as_array().ok_or("missing symbols")?;
    let step = symbols
        .iter()
        .find(|value| value["name"] == "pkg::main::step")
        .ok_or("missing step symbol")?;
    let locals = step["locals"].as_array().ok_or("missing step locals")?;
    let inline_bytes = |name: &str| -> Result<usize> {
        let ty = &locals
            .iter()
            .find(|value| value["name"] == name)
            .ok_or("missing local")?["type"];
        let record = symbols
            .iter()
            .find(|value| value["kind"] == "record" && value["name"] == *ty)
            .ok_or("missing task storage record")?;
        let mut offset = 0usize;
        let mut align = 1;
        for entry in record["fields"].as_array().ok_or("missing record fields")? {
            let width = match entry["type"].as_str() {
                Some("u8") => 1,
                Some("u16") => 2,
                Some("u32") => 4,
                Some("u64") => 8,
                _ => return Err("unexpected task storage member".into()),
            };
            offset = offset.next_multiple_of(width) + width;
            align = align.max(width);
        }
        Ok(offset.next_multiple_of(align))
    };
    let poll = report["enum_layouts"]
        .as_array()
        .ok_or("missing enum layouts")?
        .iter()
        .find(|entry| entry["name"] == "std::task::Poll<u64>")
        .ok_or("missing Poll<u64> layout")?;
    Ok(json!({
        "recipes_per_callback": 1, "schedules_per_callback": 1, "polls_per_callback": 2,
        "recipe_inline_bytes": inline_bytes("task")?,
        "scheduled_inline_bytes": inline_bytes("running")?,
        "poll_result_stride_bytes": u64_field(poll, "stride")?,
        "may_allocate_hue_heap": false
    }))
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.samples == 0 {
        return Err("--samples must be positive".into());
    }
    let hue = compiler_path(&args.hue)?;
    let baseline = args.baseline.as_deref().map(compiler_path).transpose()?;
    let work = tempfile::Builder::new()
        .prefix("hue-async-bench-")
        .tempdir()?;
    let root = work.path();
    fs::write(root.join("harness.c"), HARNESS)?;
    let mut result = json!({});
    for backend in ["cranelift", "c"] {
        result[backend] = json!({
            "callbacks": timed_callbacks(&hue, root, backend, args.samples, args.iterations)?,
            "ordinary_sync": ordinary_sync(&hue, baseline.as_deref(), root, backend, args.samples)?
        });
    }
    result["task_storage"] = task_storage(&hue, root, args.iterations)?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
