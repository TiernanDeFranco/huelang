//! Runtime measurement helpers for source benchmarks.
#![allow(dead_code)] // Each benchmark binary uses a different subset of these helpers.

use serde_json::{Value, json};
use std::{
    error::Error,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;
pub type Row = std::collections::BTreeMap<String, f64>;

pub const EXE_NAME: &str = if cfg!(windows) { "app.exe" } else { "app" };
pub fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("tools package is inside the Hue repository")
        .to_owned()
}

pub fn samples_at_least(samples: usize, minimum: usize) -> Result<()> {
    if samples < minimum {
        return Err(format!("--samples must be at least {minimum}").into());
    }
    Ok(())
}

pub fn stats(values: impl IntoIterator<Item = f64>) -> Value {
    let mut values: Vec<f64> = values.into_iter().collect();
    if values.is_empty() {
        return Value::Null;
    }
    values.sort_by(f64::total_cmp);
    let n = values.len();
    let middle = n / 2;
    let median = if n.is_multiple_of(2) {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    };
    // ceil(0.95 * n) - 1, requiring no conversions through floating-point.
    let p95 = values[n - n / 20 - 1];
    json!({ "median": median, "p95": p95 })
}

pub fn tool_path(name: &Path) -> PathBuf {
    if name.is_absolute() || name.components().count() == 1 {
        name.to_owned()
    } else {
        std::env::current_dir()
            .expect("current directory")
            .join(name)
    }
}

pub fn required_executable(path: &Path) -> Result<PathBuf> {
    // Unlike canonicalize, preserve a symlink basename used by multicall tools such as rustup.
    let path = std::env::current_dir()?.join(path);
    if !path.is_file() {
        return Err(format!("executable not found: {}", path.display()).into());
    }
    Ok(path)
}

pub struct Execution {
    pub stdout: Vec<u8>,
    pub ms: f64,
    pub windows_cycles: Option<u64>,
    pub peak_rss_bytes: Option<u64>,
}

pub fn execute(
    path: &Path,
    args: &[String],
    expected: i32,
    capture: bool,
    rss: bool,
    cycles: bool,
    timeout: Duration,
) -> Result<Execution> {
    let cwd = path
        .parent()
        .ok_or("workload has no containing directory")?;
    #[cfg(not(windows))]
    let stats_file = if rss && cfg!(target_os = "linux") && Path::new("/usr/bin/time").is_file() {
        Some(tempfile::NamedTempFile::new()?)
    } else {
        None
    };
    #[cfg(not(windows))]
    let mut command = if let Some(stats) = &stats_file {
        let mut command = Command::new("/usr/bin/time");
        command.args(["-f", "%M", "-o"]).arg(stats.path()).arg(path);
        command
    } else {
        Command::new(path)
    };
    #[cfg(windows)]
    let mut command = Command::new(path);
    command.current_dir(cwd).args(args);
    if capture {
        command.stdout(Stdio::piped());
    }
    let start = Instant::now();
    let mut child = command.spawn()?;
    let output = child.stdout.take().map(|mut stream| {
        std::thread::spawn(move || {
            let mut output = Vec::new();
            stream.read_to_end(&mut output)?;
            Ok::<_, io::Error>(output)
        })
    });
    let status = wait(&mut child, timeout)?;
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    let stdout = if let Some(thread) = output {
        thread
            .join()
            .map_err(|_| "workload output reader panicked")??
    } else {
        Vec::new()
    };
    if status.code() != Some(expected) {
        return Err(format!("{} returned {status}, expected {expected}", path.display()).into());
    }
    #[cfg(windows)]
    let (windows_cycles, peak_rss_bytes) = windows_metrics(&child, rss, cycles)?;
    #[cfg(not(windows))]
    let (windows_cycles, peak_rss_bytes) = (
        {
            let _ = cycles;
            None
        },
        stats_file
            .and_then(|file| std::fs::read_to_string(file.path()).ok())
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .and_then(|kb| kb.checked_mul(1024)),
    );
    Ok(Execution {
        stdout,
        ms,
        windows_cycles,
        peak_rss_bytes,
    })
}

pub fn run_executable(path: &Path, expected: i32) -> Result<Row> {
    let result = execute(
        path,
        &[],
        expected,
        false,
        false,
        true,
        Duration::from_secs(60),
    )?;
    let mut row = Row::new();
    row.insert("executable_wall_ms".into(), result.ms);
    if let Some(cycles) = result.windows_cycles {
        row.insert("windows_process_cycles".into(), cycles as f64);
    }
    Ok(row)
}

fn timeout_error(child: &mut Child) -> io::Error {
    let _ = child.kill();
    let _ = child.wait();
    io::Error::new(io::ErrorKind::TimedOut, "benchmark workload timed out")
}

#[cfg(not(windows))]
fn wait(child: &mut Child, timeout: Duration) -> io::Result<ExitStatus> {
    // Poll only on Unix. The Windows path below waits without a polling interval.
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if start.elapsed() >= timeout {
            return Err(timeout_error(child));
        }
        std::thread::sleep(Duration::from_micros(100));
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Default)]
    pub struct ProcessMemoryCounters {
        pub cb: u32,
        pub page_fault_count: u32,
        pub peak_working_set_size: usize,
        pub working_set_size: usize,
        pub quota_peak_paged_pool_usage: usize,
        pub quota_paged_pool_usage: usize,
        pub quota_peak_non_paged_pool_usage: usize,
        pub quota_non_paged_pool_usage: usize,
        pub pagefile_usage: usize,
        pub peak_pagefile_usage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn QueryProcessCycleTime(process: *mut c_void, cycles: *mut u64) -> i32;
        pub fn WaitForSingleObject(handle: *mut c_void, timeout: u32) -> u32;
    }

    #[link(name = "psapi")]
    unsafe extern "system" {
        pub fn GetProcessMemoryInfo(
            process: *mut c_void,
            memory: *mut ProcessMemoryCounters,
            bytes: u32,
        ) -> i32;
    }
}

#[cfg(windows)]
fn wait(child: &mut Child, timeout: Duration) -> io::Result<ExitStatus> {
    use std::os::windows::io::AsRawHandle;
    let timeout_ms = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    // Child owns the process handle throughout the wait.
    match unsafe { win::WaitForSingleObject(child.as_raw_handle(), timeout_ms) } {
        0 => child.wait(),
        258 => Err(timeout_error(child)),
        _ => {
            let error = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            Err(error)
        }
    }
}

#[cfg(windows)]
fn windows_metrics(child: &Child, rss: bool, cycles: bool) -> Result<(Option<u64>, Option<u64>)> {
    use std::os::windows::io::AsRawHandle;
    let handle = child.as_raw_handle();
    let mut queried_cycles = 0_u64;
    // The handle remains owned by Child after wait; the FFI outputs are live stack storage.
    if cycles && unsafe { win::QueryProcessCycleTime(handle, &mut queried_cycles) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    let bytes = size_of::<win::ProcessMemoryCounters>() as u32;
    let mut counters = win::ProcessMemoryCounters {
        cb: bytes,
        ..Default::default()
    };
    let peak_rss = (rss && unsafe { win::GetProcessMemoryInfo(handle, &mut counters, bytes) } != 0)
        .then_some(counters.peak_working_set_size as u64);
    Ok((cycles.then_some(queried_cycles), peak_rss))
}
