#![allow(dead_code)] // Each release binary uses a subset of these helpers.
use std::{
    env,
    error::Error,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::{Builder, TempDir};
#[path = "../../crates/huec/std_bundle.rs"]
pub mod std_bundle;

/// Check the extracted payload before publishing an installer or running
/// smoke tests. Never interpret a manifest string as an arbitrary path.
pub fn checked_std_dir(payload: &Path) -> Result<PathBuf> {
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(payload.join("hue-portable.json"))?)?;
    let digest = manifest["std_sha256"]
        .as_str()
        .ok_or("missing std digest")?;
    if manifest["format"] != 2
        || digest.len() != 64
        || !digest.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err("Invalid versioned Hue package".into());
    }
    let dir = payload.join("std").join(digest).join("src");
    if std_bundle::snapshot(&dir)?.0 != digest {
        return Err("Bundled std contents differ from the package manifest".into());
    }
    Ok(dir)
}

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("tools under repo")
        .to_owned()
}
pub fn windows_only() -> Result<()> {
    if !cfg!(windows) {
        return Err("run this release tool on Windows".into());
    }
    Ok(())
}
pub fn absolute(p: &Path) -> Result<PathBuf> {
    Ok(std::path::absolute(p)?)
}
pub fn scratch(parent: &Path, prefix: &str) -> Result<TempDir> {
    fs::create_dir_all(parent)?;
    Ok(Builder::new().prefix(prefix).tempdir_in(parent)?)
}
pub fn windows_env() -> Result<Vec<(OsString, OsString)>> {
    let windows = PathBuf::from(env::var_os("SystemRoot").ok_or("SystemRoot is not set")?);
    let path = env::join_paths([windows.join("System32"), windows])?;
    let mut result: Vec<_> = ["SystemRoot", "WINDIR", "TEMP", "TMP"]
        .into_iter()
        .filter_map(|k| env::var_os(k).map(|v| (k.into(), v)))
        .collect();
    result.push(("PATH".into(), path));
    Ok(result)
}
pub fn add_path(settings: &mut [(OsString, OsString)], extra: impl AsRef<Path>) -> Result<()> {
    if let Some((_, path)) = settings.iter_mut().find(|(k, _)| k == "PATH") {
        *path = env::join_paths(
            env::split_paths(path).chain(env::split_paths(extra.as_ref().as_os_str())),
        )?;
    }
    Ok(())
}
pub fn run(
    command: &mut Command,
    expected: i32,
    timeout: Duration,
    log: Option<&Path>,
) -> Result<Output> {
    let (mut child, label) = {
        let label = format!("{command:?}");
        let child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        (child, label)
    };
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let started = Instant::now();
    std::thread::scope(|scope| -> Result<Output> {
        fn collect(mut pipe: impl std::io::Read) -> std::io::Result<Vec<u8>> {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes)?;
            Ok(bytes)
        }
        let stdout = scope.spawn(move || collect(out));
        let stderr = scope.spawn(move || collect(err));
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if started.elapsed() >= timeout {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{label}: timed out after {timeout:?}").into());
            }
            thread::sleep(Duration::from_millis(20));
        };
        let stdout = stdout
            .join()
            .map_err(|_| "process output reader panicked")??;
        let stderr = stderr
            .join()
            .map_err(|_| "process error reader panicked")??;
        if status.code() != Some(expected) {
            let mut detail = format!(
                "{label}: {status}, expected {expected}\n{}{}",
                String::from_utf8_lossy(&stdout),
                String::from_utf8_lossy(&stderr)
            );
            if let Some(log) = log.and_then(|p| fs::read(p).ok()) {
                let decoded = decode_log(&log);
                detail.push('\n');
                detail.push_str(
                    &decoded
                        .lines()
                        .rev()
                        .take(35)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
            }
            return Err(detail.into());
        }
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    })
}
pub fn decode_log(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xff, 0xfe]) {
        return String::from_utf16_lossy(
            &rest
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect::<Vec<_>>(),
        );
    }
    String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes)).into_owned()
}
pub fn path_argument(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_owned()
    } else {
        cwd.join(path)
    }
}
pub fn portable_entry(path: &Path, prefix: &Path) -> String {
    path.strip_prefix(prefix)
        .expect("enumerated repository file")
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}
pub fn files(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut output = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            output.extend(files(&entry.path())?);
        } else if entry.file_type()?.is_file() {
            output.push(entry.path());
        }
    }
    output.sort();
    Ok(output)
}
pub fn publish(src: &Path, destination: &Path) -> Result<()> {
    fs::rename(src, destination)?;
    Ok(())
}

pub const TEST_PREFIX: &str = r"Software\HueInstallerTest";
pub fn test_id(key: &str) -> Result<&str> {
    let id = key
        .strip_prefix(TEST_PREFIX)
        .and_then(|s| s.strip_prefix('\\'))
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 40
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .ok_or("Use Software\\HueInstallerTest\\<id> with an ID of at most 40 characters")?;
    Ok(id)
}

pub fn extract_package<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    destination: &Path,
) -> Result<()> {
    let mut files = std::collections::HashSet::new();
    for index in 0..archive.len() {
        let item = archive.by_index(index)?;
        let name = item.name();
        let path = name.trim_end_matches('/');
        if item.is_symlink()
            || item.enclosed_name().is_none()
            || path.contains([':', '\\'])
            || path.split('/').any(|p| ["", ".", ".."].contains(&p))
            || !files.insert(path.to_ascii_lowercase())
        {
            return Err(format!("Unexpected ZIP member: {name}").into());
        }
    }
    archive.extract(destination)?;
    Ok(())
}
