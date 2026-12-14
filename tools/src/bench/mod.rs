#![allow(dead_code)]

use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};

#[path = "rss.rs"]
mod rss;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub type Metrics = BTreeMap<String, f64>;

pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}
pub fn binary(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}
pub fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

pub fn checked_output(cmd: &Command, out: Output, expected: i32) -> Result<Output> {
    if out.status.code() != Some(expected) {
        return Err(format!(
            "{cmd:?}: expected exit {expected}, got {}\n{}{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(out)
}

pub fn run(cmd: &mut Command, expected: i32) -> Result<Output> {
    let (out, _, _) = measured(cmd, false, Duration::from_secs(180))?;
    checked_output(cmd, out, expected)
}

pub fn measured(
    cmd: &mut Command,
    sample_rss: bool,
    timeout: Duration,
) -> Result<(Output, f64, Option<u64>)> {
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    cmd.stdout(stdout.try_clone()?).stderr(stderr.try_clone()?);
    let start = Instant::now();
    let mut child = cmd.spawn()?;
    let mut peak = None;
    let status = loop {
        if let Some(bytes) = sample_rss.then(|| rss::tree(child.id())).flatten() {
            peak = Some(peak.unwrap_or(0).max(bytes));
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{cmd:?}: exceeded {}s timeout", timeout.as_secs()).into());
        }
        thread::sleep(Duration::from_millis(2));
    };
    let ms = elapsed_ms(start);
    stdout.seek(SeekFrom::Start(0))?;
    stderr.seek(SeekFrom::Start(0))?;
    let mut out = Output {
        status,
        stdout: Vec::new(),
        stderr: Vec::new(),
    };
    stdout.read_to_end(&mut out.stdout)?;
    stderr.read_to_end(&mut out.stderr)?;
    Ok((out, ms, peak))
}

pub fn compiler(cmd: &mut Command) -> Result<(f64, Option<u64>)> {
    let (out, ms, peak) = measured(cmd, true, Duration::from_secs(180))?;
    checked_output(cmd, out, 0)?;
    Ok((ms, peak))
}

pub fn versioned_build(cmd: &mut Command, peak_rss: bool) -> Result<(Value, f64, Option<u64>)> {
    let (out, ms, peak) = measured(cmd, peak_rss, Duration::from_secs(180))?;
    let out = checked_output(cmd, out, 0)?;
    Ok((serde_json::from_slice(&out.stdout)?, ms, peak))
}

pub fn build(cmd: &mut Command, sample_rss: bool) -> Result<Metrics> {
    let (out, ms, peak) = versioned_build(cmd, sample_rss)?;
    let phase = &out["timings"][0];
    let mut row = numeric_fields(&[phase, &out["native"]]);
    row.insert("wall_ms".into(), ms);
    row.insert(
        "proof_cache_hits".into(),
        phase["persistent_cache"]["hits"].as_f64().unwrap_or(0.0),
    );
    if let Some(peak) = peak {
        row.insert("sampled_process_tree_rss_bytes".into(), peak as f64);
    }
    Ok(row)
}

pub fn numeric_fields(objects: &[&Value]) -> Metrics {
    objects
        .iter()
        .filter_map(|v| v.as_object())
        .flat_map(|o| o.iter())
        .filter_map(|(k, v)| v.as_f64().map(|n| (k.clone(), n)))
        .collect()
}

pub fn stats(values: impl IntoIterator<Item = f64>) -> Option<(f64, f64)> {
    let mut values: Vec<f64> = values.into_iter().filter(|n| n.is_finite()).collect();
    values.sort_by(f64::total_cmp);
    let n = values.len();
    if n == 0 {
        return None;
    }
    let median = if n & 1 == 0 {
        (values[n / 2 - 1] + values[n / 2]) / 2.0
    } else {
        values[n / 2]
    };
    Some((median, values[(0.95 * n as f64).ceil() as usize - 1]))
}
pub fn summarize(rows: &[Metrics]) -> Value {
    let keys = rows
        .iter()
        .flat_map(|row| row.keys())
        .collect::<std::collections::BTreeSet<_>>();
    Value::Object(
        keys.into_iter()
            .filter_map(|key| {
                stats(rows.iter().filter_map(|row| row.get(key).copied()))
                    .map(|(median, p95)| (key.clone(), json!({ "median": median, "p95": p95 })))
            })
            .collect(),
    )
}
pub fn merge(mut first: Value, second: Value) -> Value {
    if let (Some(out), Some(more)) = (first.as_object_mut(), second.as_object()) {
        out.extend(more.clone());
    }
    first
}
pub fn executable_image(path: &Path) -> Result<Vec<u8>> {
    let mut image = fs::read(path)?;
    if image.starts_with(b"MZ") && image.len() >= 0x40 {
        let offset = u32::from_le_bytes(image[0x3c..0x40].try_into()?) as usize + 8;
        image
            .get_mut(offset..offset + 4)
            .ok_or("invalid PE timestamp offset")?
            .fill(0);
    }
    Ok(image)
}
pub fn build_args(
    language: &str,
    tool: &Path,
    source: &Path,
    mode: &str,
    rust_cranelift: Option<&str>,
) -> Command {
    let mut cmd = Command::new(tool);
    if language.starts_with("Hue") {
        cmd.arg("build").arg(source).args([
            "--backend",
            if language.ends_with("Cranelift") {
                "cranelift"
            } else {
                "c"
            },
            "--release",
            "--out",
            "app.exe",
        ]);
        if mode == "edit" {
            cmd.args(["--proof-cache", "proofs.json"]);
        } else {
            cmd.arg("--clean");
        }
    } else if matches!(language, "C" | "C++") {
        cmd.args([
            "-O2",
            "-fno-inline",
            if language == "C++" {
                "-std=c++17"
            } else {
                "-std=c11"
            },
        ])
        .arg(source)
        .args(["-o", "app.exe"]);
    } else if matches!(language, "Rust" | "Rust Cranelift") {
        if let Some(backend) = rust_cranelift {
            cmd.arg("+nightly");
            if language == "Rust Cranelift" {
                cmd.arg(format!("-Zcodegen-backend={backend}"));
            }
        }
        cmd.args(["-C", "opt-level=2"]);
        if mode == "edit" {
            cmd.args(["-C", "incremental=incremental"]);
        }
        cmd.arg(source).args(["-o", "app.exe"]);
    } else if language == "Zig" {
        cmd.args([
            "build-exe",
            "-O",
            "ReleaseFast",
            "-femit-bin=app.exe",
            "--cache-dir",
            ".zig-cache",
        ])
        .arg(source);
    } else if language == "Odin" {
        cmd.arg("build")
            .arg(source)
            .args(["-file", "-o:speed", "-out:app.exe"]);
    } else {
        cmd.args(["build", "-trimpath", "-o", "app.exe"])
            .arg(source);
    }
    cmd
}

pub fn tool_path(tool: &Path) -> Result<PathBuf> {
    if tool.is_file() || tool.components().count() != 1 {
        return Ok(fs::canonicalize(tool)?);
    }
    let value = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&value) {
        let candidate = dir.join(tool);
        if candidate.is_file() {
            return Ok(candidate);
        }
        if cfg!(windows) && candidate.extension().is_none() {
            let exe = candidate.with_extension("exe");
            if exe.is_file() {
                return Ok(exe);
            }
        }
    }
    Err(format!("could not find {} in PATH", tool.display()).into())
}

pub fn files_under(root: &Path) -> Result<Vec<PathBuf>> {
    let mut result = vec![];
    let mut queue = vec![root.to_owned()];
    while let Some(dir) = queue.pop() {
        for file in fs::read_dir(dir)? {
            let file = file?;
            let ty = file.file_type()?;
            if ty.is_dir() {
                queue.push(file.path());
            }
            if ty.is_file() {
                result.push(file.path());
            }
        }
    }
    Ok(result)
}

pub fn restricted_windows_environment() -> Result<Option<OsString>> {
    if !cfg!(windows) {
        return Ok(None);
    }
    let root = PathBuf::from(std::env::var_os("SystemRoot").ok_or("SystemRoot not set")?);
    Ok(Some(std::env::join_paths([root.join("System32"), root])?))
}
