//! Compare concrete and dynamic trait dispatch across Hue and Rust.
#[path = "../bench/mod.rs"]
mod bench;
#[path = "../benchmark_process.rs"]
mod process;
use bench::{Metrics, build, compiler, summarize};
use clap::Parser;
use process::{EXE_NAME, Result, required_executable, run_executable, samples_at_least, tool_path};
use serde_json::json;
use std::{fmt::Write, fs, path::PathBuf, process::Command};

const VALUES: [u32; 8] = [4, 22, 7, 18, 1, 5, 31, 26];
const SEED: u32 = 0x31415927;
const WIDTH: usize = VALUES.len();

#[derive(Parser)]
#[command(about = "Measure matched Hue and Rust trait dispatch on ordered slice references")]
struct Options {
    #[arg(long)]
    hue: PathBuf,
    #[arg(long, default_value = "rustc")]
    rustc: PathBuf,
    #[arg(long, default_value_t = 6)]
    depth: u32,
    #[arg(long, default_value_t = 7)]
    samples: usize,
    #[arg(long)]
    assembly_input: Option<PathBuf>,
    #[arg(long)]
    rss: bool,
}

fn expected(depth: u32, values: &[u32]) -> i32 {
    let mut value = SEED;
    for _ in 0..WIDTH.pow(depth) {
        for lane in values {
            value = (value << 5) ^ (value >> 3) ^ (lane << 1);
        }
    }
    (value % 251) as i32
}

fn source(hue: bool, descriptor: bool, depth: u32) -> Result<String> {
    let mut code = String::new();
    if !hue {
        code.push_str("use std::hint::black_box;\n");
    }
    code.push_str("trait Score { fn score(&self) -> u32; }\n");
    if !hue {
        code.push_str("#[repr(C)]\n");
    }
    code.push_str("struct Circle { value: u32 }\n");
    code.push_str(if hue {
        "impl Score for Circle { fn score(&self) -> u32 { (*self).value } }\n"
    } else {
        "impl Score for Circle { #[inline(never)] fn score(&self) -> u32 { self.value } }\n"
    });
    if descriptor {
        if !hue {
            code.push_str("#[repr(C)]\n");
        }
        code.push_str("struct Block { padding: u32, value: u32 }\n");
        code.push_str(if hue {
            "impl Score for Block { fn score(&self) -> u32 { (*self).value } }\n"
        } else {
            "impl Score for Block { #[inline(never)] fn score(&self) -> u32 { self.value } }\n"
        });
    }
    let element = if !descriptor {
        "Circle"
    } else if hue {
        "&Score"
    } else {
        "&dyn Score"
    };
    let signature = if descriptor {
        format!("fn walk(items: &[{element}], seed: u32)")
    } else {
        "fn walk<T: Score>(items: &[T], seed: u32)".to_owned()
    };
    let attr = if hue { "" } else { "#[inline(never)] " };
    let proof = if hue {
        format!(" req: [items.len() == {WIDTH}]")
    } else {
        String::new()
    };
    writeln!(
        code,
        "{attr}{signature} -> u32{proof} {{\n    let mut reading = seed;"
    )?;
    for lane in 0..WIDTH {
        if hue {
            let item = if descriptor {
                format!("items[{lane}]")
            } else {
                format!("(&items[{lane}])")
            };
            writeln!(
                code,
                "    reading = reading.bit_and(134217727).shl(5).bit_xor(reading.shr(3)).bit_xor({item}.score().bit_and(2147483647).shl(1));"
            )?;
        } else {
            writeln!(
                code,
                "    reading = ((reading & 134217727) << 5) ^ (reading >> 3) ^ ((items[{lane}].score() & 2147483647) << 1);"
            )?;
        }
    }
    code.push_str("    reading\n}\n");
    let mut previous = "walk".to_owned();
    for layer in 0..depth {
        let name = format!("batch_{layer}");
        writeln!(
            code,
            "{attr}fn {name}(items: &[{element}], seed: u32) -> u32{proof} {{\n    let mut reading = seed;"
        )?;
        for _ in 0..WIDTH {
            writeln!(code, "    reading = {previous}(items, reading);")?;
        }
        code.push_str("    reading\n}\n");
        previous = name;
    }
    code.push_str(if hue {
        "fn main() -> i32 {\n"
    } else {
        "fn main() {\n"
    });
    if descriptor {
        for (lane, value) in VALUES.into_iter().enumerate() {
            let item = if lane.is_multiple_of(2) {
                format!("Circle {{ value: {value} }}")
            } else {
                format!("Block {{ padding: 0, value: {value} }}")
            };
            writeln!(code, "    let item_{lane} = {item};")?;
        }
        let references = (0..WIDTH)
            .map(|lane| format!("&item_{lane}"))
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(
            code,
            "    let items: [{element}; {WIDTH}] = [{references}];"
        )?;
    } else {
        let records = VALUES
            .map(|value| format!("Circle {{ value: {value} }}"))
            .join(", ");
        writeln!(code, "    let items = [{records}];")?;
    }
    if hue {
        writeln!(code, "    i32({previous}(&items, {SEED}) % 251)\n}}")?;
    } else {
        writeln!(
            code,
            "    std::process::exit(({previous}(black_box(&items), black_box({SEED})) % 251) as i32);\n}}"
        )?;
    }
    Ok(code)
}

fn main() -> Result<()> {
    let opts = Options::parse();
    if opts.depth > 7 {
        return Err("--depth must be 0..7".into());
    }
    samples_at_least(opts.samples, 3)?;
    let hue = required_executable(&opts.hue)?;
    let rustc = tool_path(&opts.rustc);
    let checksum = expected(opts.depth, &VALUES);
    let mut reverse = VALUES;
    reverse.reverse();
    if checksum == expected(opts.depth, &reverse) {
        return Err("order-sensitive checksum must differ on reversed input".into());
    }
    if let Some(artifacts) = &opts.assembly_input {
        fs::create_dir_all(artifacts)?;
    }

    for descriptor in [false, true] {
        let mode = if descriptor {
            "borrowed-descriptors"
        } else {
            "concrete-slice"
        };
        for (language, backend) in [("Hue", "c"), ("Hue", "cranelift"), ("Rust", "llvm")] {
            let temporary = tempfile::Builder::new()
                .prefix("hue-dispatch-bench-")
                .tempdir()?;
            let cwd = temporary.path();
            let executable = cwd.join(EXE_NAME);
            let is_hue = language == "Hue";
            let (file, suffix) = if is_hue {
                ("main.hue", ".hue")
            } else {
                ("main.rs", ".rs")
            };
            let source_path = cwd.join(file);
            let code = source(is_hue, descriptor, opts.depth)?;
            fs::write(&source_path, &code)?;
            let mut command = if is_hue {
                let mut command = Command::new(&hue);
                command
                    .arg("build")
                    .arg(&source_path)
                    .args([
                        "--backend",
                        backend,
                        "--release",
                        "--clean",
                        "--timings",
                        "--json",
                        "--out",
                    ])
                    .arg(&executable);
                command
            } else {
                let mut command = Command::new(&rustc);
                command
                    .args(["--edition=2024", "-C", "opt-level=2", "-o"])
                    .arg(&executable)
                    .arg(&source_path);
                command
            };
            command.current_dir(cwd);
            let mut rows = Vec::new();
            for sample in 0..=opts.samples {
                let mut row = if is_hue {
                    build(&mut command, opts.rss)?
                } else {
                    let (wall, rss) = compiler(&mut command)?;
                    let mut row = Metrics::from([("wall_ms".into(), wall)]);
                    if let Some(rss) = rss.filter(|_| opts.rss) {
                        row.insert("sampled_process_tree_rss_bytes".into(), rss as f64);
                    }
                    row
                };
                row.extend(run_executable(&executable, checksum)?);
                if sample != 0 {
                    rows.push(row);
                }
            }
            let (indirect, ir) = if backend == "cranelift" {
                let result = Command::new(&hue)
                    .current_dir(cwd)
                    .arg("ir")
                    .arg(&source_path)
                    .args(["--cranelift", "--release"])
                    .output()?;
                if !result.status.success() {
                    return Err(format!(
                        "Cranelift IR failed: {}",
                        String::from_utf8_lossy(&result.stderr)
                    )
                    .into());
                }
                let ir = String::from_utf8(result.stdout)?;
                let indirect = ir.matches("call_indirect").count();
                if (indirect != 0) != descriptor {
                    return Err(format!(
                        "unexpected Cranelift dispatch in {mode}: {indirect} indirect instructions"
                    )
                    .into());
                }
                (Some(indirect), Some(ir))
            } else {
                (None, None)
            };
            if let Some(artifacts) = &opts.assembly_input {
                let name = format!("{mode}-{}-{backend}", language.to_lowercase());
                let extension = if cfg!(windows) { ".exe" } else { "" };
                fs::copy(&executable, artifacts.join(format!("{name}{extension}")))?;
                fs::copy(source_path, artifacts.join(format!("{name}{suffix}")))?;
                if let Some(ir) = ir {
                    fs::write(artifacts.join(format!("{name}.clif")), ir)?;
                }
            }
            println!(
                "{}",
                json!({
                    "mode":mode, "language":language, "backend":backend, "samples":opts.samples, "visits":WIDTH.pow(opts.depth + 1),
                    "expected_status":checksum, "source_lines":code.lines().count(), "exe_bytes":fs::metadata(executable)?.len(),
                    "clif_indirect_calls":indirect, "metrics":summarize(&rows),
                })
            );
        }
    }
    Ok(())
}
