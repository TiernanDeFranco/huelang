//! Compare native global updates and scalar allocation across five languages.
#[path = "../bench/mod.rs"]
mod bench;
#[path = "../benchmark_process.rs"]
mod process;
#[path = "../allocation_storage_sources.rs"]
mod templates;
use bench::{build_args, compiler};
use clap::{Parser, ValueEnum};
use process::{Result, execute, samples_at_least, stats, tool_path};
use serde_json::json;
use std::{fmt::Write, fs, path::PathBuf, time::Duration};

const INITIAL: u32 = 2166136261;
const SEED: u32 = 123456789;
const WIDTH: usize = 8;

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Static,
    Heap,
    Arena,
}
impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Heap => "heap",
            Self::Arena => "arena",
        }
    }
}

#[derive(Parser)]
#[command(
    about = "Match native global updates and scalar allocation across Hue, C, Rust, Zig and Odin"
)]
struct Options {
    #[arg(long)]
    hue: Option<PathBuf>,
    #[arg(long)]
    cc: Option<PathBuf>,
    #[arg(long)]
    rustc: Option<PathBuf>,
    #[arg(long)]
    zig: Option<PathBuf>,
    #[arg(long)]
    odin: Option<PathBuf>,
    #[arg(long)]
    kind: Vec<Kind>,
    #[arg(long, default_value_t = 7)]
    depth: u32,
    #[arg(long, default_value_t = 7)]
    samples: usize,
    #[arg(long)]
    explicit_heap: bool,
    #[arg(long)]
    assembly_input: Option<PathBuf>,
}
fn generate(ext: &str, kind: Kind, depth: u32) -> Result<String> {
    let mut source = templates::leaf(ext, kind.name())
        .ok_or("missing workload template")?
        .replace("{initial}", &INITIAL.to_string());
    let mut previous = "step".to_owned();
    let mark = if ext == "hue" && kind == Kind::Heap {
        "@"
    } else {
        ""
    };
    let semicolon = if ext == "odin" { "" } else { ";" };
    for level in 0..depth {
        let name = format!("batch_{level}");
        let calls = format!("    value = {previous}{mark}(value){semicolon}\n").repeat(WIDTH);
        match ext {
            "hue" => writeln!(
                source,
                "\n{mark}fn {name}(seed: u32) -> u32 {{\n    let mut value = seed;\n{calls}    value\n}}"
            )?,
            "c" => writeln!(
                source,
                "\nstatic uint32_t {name}(uint32_t value) {{\n{calls}    return value;\n}}"
            )?,
            "rs" => writeln!(
                source,
                "\n#[inline(never)] fn {name}(mut value: u32) -> u32 {{\n{calls}    value\n}}"
            )?,
            "zig" => writeln!(
                source,
                "\nnoinline fn {name}(seed: u32) u32 {{\n    var value = seed;\n{calls}    return value;\n}}"
            )?,
            "odin" => writeln!(
                source,
                "\n{name} :: #force_no_inline proc(seed: u32) -> u32 {{\n    value := seed\n{calls}    return value\n}}"
            )?,
            _ => return Err("unknown source extension".into()),
        }
        previous = name;
    }
    match ext {
        "hue" => writeln!(
            source,
            "\n{mark}fn main() -> i32 {{ i32({previous}{mark}({SEED}) % 251) }}"
        )?,
        "c" => writeln!(
            source,
            "\nint main(void) {{ return (int)({previous}({SEED}u) % 251u); }}"
        )?,
        "rs" => writeln!(
            source,
            "\nfn main() {{ std::process::exit(({previous}({SEED}) % 251) as i32); }}"
        )?,
        "zig" => writeln!(
            source,
            "\npub fn main() u8 {{ return @intCast({previous}({SEED}) % 251); }}"
        )?,
        "odin" => writeln!(
            source,
            "\nmain :: proc() {{ os.exit(int({previous}({SEED}) % 251)) }}"
        )?,
        _ => return Err("unknown source extension".into()),
    }
    Ok(source)
}
fn checksum(kind: Kind, work: usize) -> i32 {
    let mut seed = SEED;
    let mut storage = INITIAL;
    for _ in 0..work {
        match kind {
            Kind::Static => {
                storage = (storage >> 2) ^ seed;
                seed = storage ^ (seed >> 3);
            }
            Kind::Arena => seed = (seed >> 2) ^ (seed % 251) ^ 8191,
            Kind::Heap => seed = (seed >> 2) ^ seed ^ 8191,
        }
    }
    (seed % 251) as i32
}
fn main() -> Result<()> {
    let opts = Options::parse();
    if opts.depth > 8 {
        return Err("--depth must be 0..8".into());
    }
    samples_at_least(opts.samples, 3)?;
    if let Some(dir) = &opts.assembly_input {
        fs::create_dir_all(dir)?;
    }
    let runners = [
        ("Hue C", &opts.hue, "hue"),
        ("Hue Cranelift", &opts.hue, "hue"),
        ("C", &opts.cc, "c"),
        ("Rust", &opts.rustc, "rs"),
        ("Zig", &opts.zig, "zig"),
        ("Odin", &opts.odin, "odin"),
    ];
    if runners.iter().all(|(_, tool, _)| tool.is_none()) {
        return Err("provide at least one compiler: --hue, --cc, --rustc, --zig or --odin".into());
    }
    let kinds = if opts.kind.is_empty() {
        vec![Kind::Static, Kind::Heap, Kind::Arena]
    } else {
        opts.kind.clone()
    };
    for kind in kinds {
        let work = WIDTH.pow(opts.depth);
        let expected = checksum(kind, work);
        for (language, tool, ext) in runners {
            let Some(tool) = tool else {
                continue;
            };
            let tool = tool_path(tool);
            let temporary = tempfile::Builder::new()
                .prefix("hue-bench-storage-")
                .tempdir()?;
            let mut source = generate(ext, kind, opts.depth)?;
            let explicit_heap = opts.explicit_heap && kind == Kind::Heap && ext == "hue";
            if explicit_heap {
                source.insert_str(0, "[#allocator: { std::alloc::Heap }]\n");
            }
            let file = PathBuf::from(format!("main.{ext}"));
            let executable = temporary.path().join("app.exe");
            fs::write(temporary.path().join(&file), &source)?;
            let mut command = build_args(language, &tool, &file, "clean", None);
            command.current_dir(temporary.path());
            if ext == "zig" && kind == Kind::Heap {
                command.arg("-lc");
            }
            let mut builds = Vec::new();
            let mut launches = Vec::new();
            let mut peak = None;
            for sample in 0..=opts.samples {
                let (build, rss) = compiler(&mut command)?;
                let launched = execute(
                    &executable,
                    &[],
                    expected,
                    false,
                    false,
                    false,
                    Duration::from_secs(30),
                )?;
                if sample != 0 {
                    builds.push(build);
                    launches.push(launched.ms);
                    peak = peak.max(rss);
                }
            }
            if let Some(dir) = &opts.assembly_input {
                let edition = language.to_lowercase().replace(' ', "-");
                let prefix = if explicit_heap {
                    "heap-explicit"
                } else {
                    kind.name()
                };
                fs::copy(&executable, dir.join(format!("{prefix}-{edition}.exe")))?;
            }
            let build = stats(builds);
            let run = stats(launches);
            println!(
                "{}",
                json!({
                    "workload":kind.name(), "language":language, "operations":work, "source_lines":source.lines().count(), "samples":opts.samples,
                    "build_median_ms":build["median"], "build_p95_ms":build["p95"], "run_median_ms":run["median"], "run_p95_ms":run["p95"],
                    "build_peak_sampled_rss_bytes":peak, "exe_bytes":fs::metadata(&executable)?.len(), "expected_status":expected, "explicit_heap":explicit_heap,
                })
            );
        }
    }
    Ok(())
}
