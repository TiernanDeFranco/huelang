#[path = "../standalone_bench.rs"]
mod bench;

use bench::{Result, elapsed, executable, median, positive, repo};
use clap::{Parser, ValueEnum};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone, Copy, ValueEnum)]
enum Backend {
    C,
    Cranelift,
}

impl Backend {
    fn name(self) -> &'static str {
        match self {
            Self::C => "c",
            Self::Cranelift => "cranelift",
        }
    }
}

#[derive(Parser)]
#[command(
    about = "Measure native Hue build time, executable size, and runtime on matched workloads"
)]
struct Args {
    hue: PathBuf,
    output: PathBuf,
    #[arg(long, default_value = "5", value_parser = positive)]
    samples: usize,
    #[arg(long, default_value = "15", value_parser = positive)]
    runtime_samples: usize,
    #[arg(long, value_enum)]
    backend: Vec<Backend>,
    #[arg(long)]
    case: Vec<String>,
    /// Time Windows foreign object reuse too.
    #[arg(long)]
    c_cache: bool,
}

fn write(path: &Path, source: impl AsRef<[u8]>) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, source)?;
    Ok(())
}

fn fixtures(dir: &Path) -> Result<Vec<(&'static str, PathBuf)>> {
    let tiny = dir.join("tiny.hue");
    write(&tiny, "fn main() -> i32 { 0 }\n")?;

    let dep = dir.join("unused_dependency");
    write(
        &dep.join("hue.toml"),
        "format = 1\nname = \"client\"\n\n[dependencies]\nlibrary = \"deps/library\"\n",
    )?;
    write(
        &dep.join("deps/library/hue.toml"),
        "format = 1\nname = \"library\"\n",
    )?;
    let mut unused = String::from("export fn used() -> i32 { 7 }\n");
    for i in 0..180 {
        unused.push_str(&format!("export fn unused_{i}() -> i32 {{ {i} }}\n"));
    }
    write(&dep.join("deps/library/src/lib.hue"), unused)?;
    write(
        &dep.join("src/main.hue"),
        "use library::lib::used;\nfn main() -> i32 { if used() == 7 { 0 } else { 1 } }\n",
    )?;

    let generics = dir.join("specializations.hue");
    let mut generic_source = String::from(
        r#"
enum Event<T> { Quit, Data(T), Move { x: i32 } }
impl<T> Event<T>::Quit { fn is_terminal(&self) -> bool { true } }
impl<T> Event<T>::Move { fn get(&self) -> i32 { self.x } }
"#,
    );
    for i in 0..160 {
        generic_source.push_str(&format!("struct Tag{i} {{ id: i32 }}\n"));
    }
    generic_source.push_str("fn main() -> i32 {\n    let mut terminal = true;\n");
    for i in 0..160 {
        generic_source.push_str(&format!(
            "    let quit{i}: Event<Tag{i}>::Quit = Event::Quit;\n\
             \x20   let point{i}: Event<Tag{i}>::Move = Event::Move {{ x: 7 }};\n\
             \x20   terminal = quit{i}.is_terminal() && terminal;\n\
             \x20   terminal = point{i}.get() == 7 && terminal;\n"
        ));
    }
    generic_source.push_str("    if terminal { 0 } else { 1 }\n}\n");
    write(&generics, generic_source)?;

    let repeated = dir.join("repeated.hue");
    let literal =
        "asset://textures/ui/shared/hud/".to_owned() + &"sprite-atlas-".repeat(8) + "diffuse.png";
    write(
        &repeated,
        format!(
            r#"
use std::ffi::{{CSize, CStr}};
trusted ffi fn strlen(text: &CStr) -> CSize effects: [Read(text)];
fn main() -> i32 {{
    let mut good = true;
{}    if good {{ 0 }} else {{ 1 }}
}}
"#,
            format!(
                "    good = strlen(CStr::literal(\"{literal}\")) == {} && good;\n",
                literal.len()
            )
            .repeat(128)
        ),
    )?;

    let immutable = dir.join("immutable.hue");
    let keys: Vec<u32> = (0..256u64)
        .map(|i| ((i * 2654435761) % (1 << 31)) as u32)
        .collect();
    let mut key_source = String::new();
    for (i, key) in keys.iter().enumerate() {
        key_source.push_str(&format!("static KEY_{i}: u32 = {key};\n"));
    }
    key_source.push_str("fn main() -> i32 {\n    let mut state: u32 = 0;\n");
    for i in 0..keys.len() {
        key_source.push_str(&format!("    state = state.bit_xor(KEY_{i});\n"));
    }
    let checksum = keys.into_iter().fold(0, |state, key| state ^ key);
    key_source.push_str(&format!(
        "    if state == {checksum} {{ 0 }} else {{ 1 }}\n}}\n"
    ));
    write(&immutable, key_source)?;

    let scene = dir.join("scene");
    for i in 0..16 {
        write(
            &scene.join(format!("layer{i}.hue")),
            format!(
                r#"
enum Command {{ Draw {{ layer: u32 }}, Clear, Offset(u32) }}
static DRAW_LAYER: u32 = {};
fn encode(command: Command) -> u32 {{
    match command {{
        Command::Draw {{ layer }} => layer,
        Command::Clear => 0,
        Command::Offset(amount) => amount,
    }}
}}
pkg fn step(score: u32, frame: u32) -> u32 {{
    let command: Command = if frame % {} == 0 {{ Command::Draw {{ layer: DRAW_LAYER }} }}
        else if frame % 2 == 0 {{ Command::Offset(frame) }} else {{ Command::Clear }};
    score.bit_xor(encode(command))
}}
"#,
                i + 1,
                i + 3
            ),
        )?;
    }
    let mut expected = 0;
    for frame in 0..2_000_000 {
        for i in 0..16 {
            expected ^= if frame % (i + 3) == 0 {
                i + 1
            } else if frame % 2 == 0 {
                frame
            } else {
                0
            };
        }
    }
    let calls = (0..16)
        .map(|i| format!("    score = layer{i}::step(score, frame);\n"))
        .collect::<String>();
    write(
        &scene.join("main.hue"),
        format!(
            r#"
use C "replay.c";
trusted ffi fn replay_run() -> i32 effects: [];

ffi export fn replay_frame(frame: u32) -> u32 abi: C {{
    let mut score: u32 = 0;
{calls}    score
}}

fn main() -> i32 {{ replay_run() }}
"#
        ),
    )?;
    write(
        &scene.join("replay.c"),
        format!(
            r#"
#include <stdint.h>
extern uint32_t replay_frame(uint32_t frame);
int32_t replay_run(void) {{
    uint32_t checksum = 0;
    for (uint32_t frame = 0; frame < 2000000; ++frame)
        checksum ^= replay_frame(frame);
    return checksum == {expected} ? 0 : 1;
}}
"#
        ),
    )?;
    Ok(vec![
        ("tiny", tiny),
        ("dependency", dep),
        ("generic", generics),
        ("repeated", repeated),
        ("immutable", immutable),
        ("scene", scene),
        ("variants", repo().join("examples/variant_methods")),
        ("data_stacks", repo().join("examples/data_stacks")),
        ("modules", repo().join("examples/modules_and_packages")),
    ])
}

fn pe_sections(path: &Path) -> Result<Value> {
    let data = fs::read(path)?;
    if !data.starts_with(b"MZ") {
        return Ok(json!({}));
    }
    let read = |offset: usize, length: usize| data.get(offset..offset.checked_add(length)?);
    let u16_at = |offset| -> Option<usize> {
        Some(u16::from_le_bytes(read(offset, 2)?.try_into().ok()?) as usize)
    };
    let u32_at = |offset| -> Option<usize> {
        Some(u32::from_le_bytes(read(offset, 4)?.try_into().ok()?) as usize)
    };
    let parse = || -> Option<Vec<(String, usize, usize)>> {
        let pe = u32_at(60)?;
        if read(pe, 4)? != b"PE\0\0" {
            return None;
        }
        let count = u16_at(pe + 6)?;
        let symbol_offset = u32_at(pe + 12)?;
        let symbols = u32_at(pe + 16)?;
        let option_size = u16_at(pe + 20)?;
        let strings = symbol_offset.checked_add(18_usize.checked_mul(symbols)?)?;
        (0..count)
            .map(|i| {
                let offset = pe + 24 + option_size + 40 * i;
                let mut name = std::str::from_utf8(read(offset, 8)?)
                    .ok()?
                    .trim_end_matches('\0');
                if symbol_offset != 0
                    && let Some(decimal) = name.strip_prefix('/')
                    && !decimal.is_empty()
                    && decimal.bytes().all(|c| c.is_ascii_digit())
                {
                    let start = strings.checked_add(decimal.parse::<usize>().ok()?)?;
                    let tail = data.get(start..)?;
                    let end = tail.iter().position(|&byte| byte == 0)?;
                    name = std::str::from_utf8(&tail[..end]).ok()?;
                }
                Some((name.to_owned(), u32_at(offset + 16)?, u32_at(offset + 8)?))
            })
            .collect()
    };
    let sections = parse().ok_or_else(|| format!("Invalid PE headers in {}", path.display()))?;
    Ok(json!(sections))
}

fn rounded(ms: f64) -> f64 {
    (ms * 100.0).round() / 100.0
}

fn run(
    hue: &Path,
    cases: &[(&str, PathBuf)],
    output: &Path,
    backend: &str,
    args: &Args,
) -> Result<Value> {
    fs::create_dir_all(output)?;
    let mut result = serde_json::Map::new();
    for (name, source) in cases {
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        let exe = output.join(format!("{name}{suffix}"));
        let proof = output.join(format!("{name}.proof"));
        let mut clean: f64 = 0.0;
        let mut incremental: f64 = 0.0;
        let mut report = Value::Null;
        for use_cache in [false, true] {
            let mut durations = Vec::with_capacity(args.samples);
            for index in 0..=args.samples {
                let mut cmd = Command::new(hue);
                cmd.current_dir(output)
                    .arg("build")
                    .arg(source)
                    .args(["--backend", backend, "--release", "--out"])
                    .arg(&exe)
                    .args(["--timings", "--json"]);
                if use_cache {
                    cmd.arg("--proof-cache").arg(&proof);
                    if args.c_cache {
                        cmd.arg("--c-cache");
                    }
                } else {
                    cmd.arg("--clean");
                }
                let (child, duration) = elapsed(&mut cmd)?;
                report = serde_json::from_slice(&child.stdout).map_err(|error| {
                    format!(
                        "{name} {backend}: JSON error {error}; {}\n{}",
                        String::from_utf8_lossy(&child.stdout),
                        String::from_utf8_lossy(&child.stderr)
                    )
                })?;
                if !child.status.success() || report["native"].is_null() {
                    return Err(format!(
                        "{name} {backend}: {} {}",
                        report["diagnostics"],
                        String::from_utf8_lossy(&child.stderr)
                    )
                    .into());
                }
                if index > 0 {
                    durations.push(duration.as_secs_f64() * 1000.0);
                }
            }
            let ms = rounded(median(durations));
            if use_cache {
                incremental = ms;
            } else {
                clean = ms;
            }
        }
        let mut durations = Vec::with_capacity(args.runtime_samples);
        for index in 0..=args.runtime_samples {
            let (child, duration) =
                elapsed(Command::new(&exe).current_dir(output).stdout(Stdio::null()))?;
            if !child.status.success() {
                return Err(format!(
                    "{name} {backend}: {} {}",
                    child.status,
                    String::from_utf8_lossy(&child.stderr)
                )
                .into());
            }
            if index > 0 {
                durations.push(duration.as_secs_f64() * 1000.0);
            }
        }
        let native = &report["native"];
        let run_ms = rounded(median(durations));
        let bytes = fs::metadata(&exe)?.len();
        let functions = native["functions"]
            .as_u64()
            .ok_or("missing native function count")?;
        println!(
            "{backend:9} {name:12} {bytes:7} B  {functions:3} IR entries  {clean:7.2} ms clean  {incremental:7.2} ms warm  {run_ms:7.2} ms run"
        );
        result.insert((*name).into(), json!({
            "clean":clean, "incremental":incremental, "proof_hits":report["verification_cache"]["hits"],
            "run_ms":run_ms, "exit":0, "bytes":bytes, "sections":pe_sections(&exe)?, "functions":functions,
            "object_bytes":native["object_bytes"], "codegen_ms":native["codegen_ms"],
            "c_cache_hits":native["c_cache_hits"]
        }));
    }
    Ok(Value::Object(result))
}

fn main() -> Result<()> {
    let args = Args::parse();
    let hue = executable(&args.hue)?;
    let output = env::current_dir()?.join(&args.output);
    if args.c_cache && !cfg!(windows) {
        return Err("--c-cache is supported on Windows".into());
    }
    let cases = fixtures(&output.join("input"))?;
    let selected = if args.case.is_empty() {
        cases
    } else {
        args.case
            .iter()
            .map(|name| {
                cases
                    .iter()
                    .find(|(key, _)| key == name)
                    .cloned()
                    .ok_or_else(|| format!("Unknown case: {name}"))
            })
            .collect::<std::result::Result<_, _>>()?
    };
    let backends = if args.backend.is_empty() {
        &[Backend::C, Backend::Cranelift][..]
    } else {
        &args.backend
    };
    for backend in backends {
        let name = backend.name();
        let result = run(&hue, &selected, &output.join(name), name, &args)?;
        write(
            &output.join(format!("{name}.json")),
            serde_json::to_vec_pretty(&result)?,
        )?;
    }
    Ok(())
}
