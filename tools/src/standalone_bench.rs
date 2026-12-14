#![allow(dead_code)]

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

pub fn executable(path: &Path) -> Result<PathBuf> {
    let path = fs::canonicalize(path)?;
    // Keep normal Windows paths for compilers that do not understand the verbatim prefix.
    #[cfg(windows)]
    let path = match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(unc) if unc.starts_with(r"UNC\") => PathBuf::from(format!(r"\\{}", &unc[4..])),
        Some(path) => PathBuf::from(path),
        None => path,
    };
    if !path.is_file() {
        return Err(format!("{} is not a file", path.display()).into());
    }
    Ok(path)
}

pub fn checked(command: &mut Command) -> Result<Output> {
    let output = command
        .output()
        .map_err(|error| format!("{command:?}: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "{command:?} exited with {}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(output)
}

pub fn text(command: &mut Command) -> Result<String> {
    Ok(String::from_utf8(checked(command)?.stdout)?)
}

pub fn elapsed(command: &mut Command) -> Result<(Output, Duration)> {
    let start = Instant::now();
    let output = command
        .output()
        .map_err(|error| format!("{command:?}: {error}"))?;
    Ok((output, start.elapsed()))
}

pub fn positive(value: &str) -> std::result::Result<usize, String> {
    let value = value.parse::<usize>().map_err(|error| error.to_string())?;
    if value == 0 {
        Err("expected a positive integer".into())
    } else {
        Ok(value)
    }
}

pub fn sorted(mut samples: Vec<f64>) -> Vec<f64> {
    samples.sort_by(f64::total_cmp);
    samples
}

pub fn median_sorted(samples: &[f64]) -> f64 {
    let mid = samples.len() / 2;
    if samples.len().is_multiple_of(2) {
        (samples[mid - 1] + samples[mid]) / 2.0
    } else {
        samples[mid]
    }
}

pub fn median(samples: Vec<f64>) -> f64 {
    median_sorted(&sorted(samples))
}

pub fn p95_sorted(samples: &[f64]) -> f64 {
    samples[(samples.len() * 95).div_ceil(100) - 1]
}

pub fn rotate_indices(count: usize, index: usize) -> impl Iterator<Item = usize> {
    let offset = index % count;
    (offset..count).chain(0..offset)
}

pub fn require_windows_x64() -> Result<()> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Ok(())
    } else {
        Err("this benchmark requires Windows x64".into())
    }
}
