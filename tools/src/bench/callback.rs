#![allow(dead_code)] // Async and iterator harnesses use different helpers.

use super::bench::{Result, checked_output, elapsed_ms, run, stats};
use serde_json::{Value, json};
use std::{path::Path, process::Command, time::Instant};

pub fn compiler_path(path: &Path) -> Result<std::path::PathBuf> {
    if path.is_file() {
        Ok(std::env::current_dir()?.join(path))
    } else {
        super::bench::tool_path(path)
    }
}

pub fn text(command: &mut Command) -> Result<String> {
    Ok(String::from_utf8(run(command, 0)?.stdout)?)
}

pub fn json_output(command: &mut Command) -> Result<Value> {
    Ok(serde_json::from_slice(&run(command, 0)?.stdout)?)
}

pub fn u64_field(object: &Value, key: &str) -> Result<u64> {
    object[key]
        .as_u64()
        .ok_or_else(|| format!("expected integer {key} in {object}").into())
}

pub fn median(samples: &[f64]) -> Result<f64> {
    Ok(stats(samples.iter().copied())
        .ok_or("no finite measurements")?
        .0)
}

pub fn rounded(value: f64, digits: i32) -> f64 {
    let scale = 10f64.powi(digits);
    (value * scale).round() / scale
}

pub fn build(hue: &Path, root: &Path, backend: &str, output: &Path) -> Result<(f64, Value)> {
    let mut command = Command::new(hue);
    command
        .current_dir(root)
        .args(["build", "main.hue", "--out"])
        .arg(output)
        .args(["--backend", backend, "--release", "--clean", "--json"]);
    let start = Instant::now();
    let result = command.output()?;
    let ms = elapsed_ms(start);
    Ok((
        ms,
        serde_json::from_slice(&checked_output(&command, result, 0)?.stdout)?,
    ))
}

pub fn output_size(hue: &Path, root: &Path, output: &Path) -> Result<Value> {
    let report = json_output(
        Command::new(hue)
            .current_dir(root)
            .arg("size")
            .arg(output)
            .arg("--json"),
    )?;
    let size = &report["current"];
    let mut code = 0;
    for section in size["sections"].as_array().ok_or("missing size sections")? {
        if section["kind"] == "code" {
            code += u64_field(section, "virtual_bytes")?;
        }
    }
    Ok(json!({ "file_bytes": u64_field(size, "file_bytes")?, "code_bytes": code }))
}

pub fn measurement(output: &str) -> Result<(f64, &str)> {
    let mut fields = output.split_whitespace();
    let elapsed: f64 = fields.next().ok_or("no runtime measurement")?.parse()?;
    let checksum = fields.next().ok_or("missing checksum")?;
    if !elapsed.is_finite() || elapsed < 0.0 || fields.next().is_some() {
        return Err(format!("invalid harness output: {output:?}").into());
    }
    Ok((elapsed, checksum))
}

pub fn order<const N: usize>(sample: usize) -> [usize; N] {
    std::array::from_fn(|index| {
        if sample.is_multiple_of(2) {
            index
        } else {
            N - 1 - index
        }
    })
}
