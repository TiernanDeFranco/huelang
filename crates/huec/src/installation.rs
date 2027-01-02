use std::{env, path::PathBuf};

#[cfg(windows)]
pub const WINDOWS_C_TARGET: &str = "x86_64-w64-windows-gnu";

/// The actual running executable, not an invocation alias. On Darwin
/// _NSGetExecutablePath may report a managed symlink whose target can switch
/// while this process is still running. The kernel's proc_pidpath identifies
/// the already-executing vnode instead. A failed query must not select the
/// embedded source checkout for an otherwise portable installation.
pub fn executable_path() -> Result<PathBuf, String> {
    static PATH: std::sync::OnceLock<Result<PathBuf, String>> = std::sync::OnceLock::new();
    PATH.get_or_init(running_executable_path).clone()
}

#[cfg(target_os="macos")]
fn running_executable_path() -> Result<PathBuf,String> {
    use std::os::unix::ffi::OsStrExt;
    #[link(name="proc")]
    unsafe extern "C" { fn proc_pidpath(pid:i32, buffer:*mut std::ffi::c_void, buffersize:u32)->i32; }
    // PROC_PIDPATHINFO_MAXSIZE (4 * MAXPATHLEN), as declared by libproc.
    let mut bytes=[0u8;4096];
    let pid=i32::try_from(std::process::id()).map_err(|_|"invalid process ID")?;
    let count=unsafe{proc_pidpath(pid,bytes.as_mut_ptr().cast(),bytes.len() as u32)};
    let end=bytes.iter().position(|&b|b==0).ok_or("unterminated executable path")?;
    if count<=0 || end==0 || !(end==count as usize || end+1==count as usize) {
        return Err("cannot identify running Hue executable with proc_pidpath".into());
    }
    let path=PathBuf::from(std::ffi::OsStr::from_bytes(&bytes[..end]));
    if !path.is_absolute(){return Err("kernel returned nonabsolute Hue executable path".into())}
    Ok(path)
}

#[cfg(not(target_os="macos"))]
fn running_executable_path() -> Result<PathBuf,String> {
    env::current_exe().map_err(|e|format!("cannot identify running Hue executable: {e}"))
}

pub(crate) fn portable_root() -> Result<Option<PathBuf>,String> {
    let executable=executable_path()?;
    let directory=executable.parent().ok_or("Hue executable has no parent directory")?;
    let marker=directory.join("hue-portable.json");
    match std::fs::metadata(&marker){
        Ok(m) if m.is_file()=>Ok(Some(directory.to_owned())),
        Ok(_)=>Err("bundled standard-library manifest is not a file".into()),
        Err(e) if e.kind()==std::io::ErrorKind::NotFound=> {
            // A broken symlink at the manifest path is not an absent manifest.
            match std::fs::symlink_metadata(&marker){
                Ok(_)=>Err("bundled standard-library manifest is unreadable".into()),
                Err(e) if e.kind()==std::io::ErrorKind::NotFound=>Ok(None),
                Err(e)=>Err(format!("cannot inspect bundled standard-library manifest: {e}")),
            }
        },
        Err(e)=>Err(format!("cannot inspect bundled standard-library manifest: {e}")),
    }
}

/// Only the compiler's own content ID can select a versioned directory.
/// Keep legacy distributions usable without searching them on a v2 failure.
pub(crate) fn portable_std(root: &std::path::Path) -> Result<PathBuf, String> {
    let bytes = std::fs::read(root.join("hue-portable.json"))
        .map_err(|e| format!("cannot read bundled standard library manifest: {e}"))?;
    let manifest: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("invalid bundled standard library manifest: {e}"))?;
    let legacy = manifest == serde_json::json!({}) || manifest["format"] == 1;
    let dir = if legacy
        && manifest.get("std_sha256").is_none()
        && manifest.get("compiler_build").is_none()
    {
        root.join("std")
    } else if manifest["format"] == 2
        && manifest["version"] == env!("CARGO_PKG_VERSION")
        && manifest["compiler_build"] == env!("HUE_PROOF_BUILD")
        && manifest["std_sha256"] == env!("HUE_STD_SHA256")
    {
        root.join("std").join(env!("HUE_STD_SHA256"))
    } else {
        return Err("Hue's bundled standard library manifest does not match this compiler. Reinstall the complete package.".into());
    };
    Ok(dir.join("src/lib.hue"))
}

/// The installed std search order is shared by the resolver and CLI.
/// A development binary using source-tree std keeps local caching.
pub(crate) fn installed_std() -> Option<PathBuf> {
    let executable = executable_path().ok()?;
    executable
        .parent()?
        .ancestors()
        .take(2)
        .map(|dir| dir.join("std/src/lib.hue"))
        .find(|entry| entry.is_file())
}

/// Return a location only. The cache writer creates it on first use.
pub fn installed_cache_root() -> Option<PathBuf> {
    if portable_root().ok()?.is_none() {
        installed_std()?;
    }
    user_cache_root()
}

/// The cache stays independent of installed payloads and source checkouts.
pub fn user_cache_root() -> Option<PathBuf> {
    user_cache(env::consts::OS, |name| env::var_os(name).map(PathBuf::from))
}

fn user_cache(os: &str, get: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    let absolute = |name| get(name).filter(|p| p.is_absolute());
    match os {
        "windows" => Some(absolute("LOCALAPPDATA")?.join("Hue/cache")),
        "macos" => Some(absolute("HOME")?.join("Library/Caches/Hue")),
        "linux" => Some(
            absolute("XDG_CACHE_HOME")
                .or_else(|| absolute("HOME").map(|p| p.join(".cache")))?
                .join("hue"),
        ),
        _ => None,
    }
}

#[test]
fn cache_locations_follow_the_host_and_reject_relative_bases() {
    let home = env::current_dir().unwrap();
    let get = |name: &str| match name {
        "HOME" | "LOCALAPPDATA" => Some(home.clone()),
        "XDG_CACHE_HOME" => Some(PathBuf::from("relative")),
        _ => None,
    };
    assert_eq!(user_cache("windows", get), Some(home.join("Hue/cache")));
    assert_eq!(
        user_cache("macos", get),
        Some(home.join("Library/Caches/Hue"))
    );
    assert_eq!(user_cache("linux", get), Some(home.join(".cache/hue")));
    assert_eq!(
        user_cache("linux", |_| Some(home.clone())),
        Some(home.join("hue"))
    );
    for os in ["windows", "macos", "linux", "other"] {
        assert!(user_cache(os, |_| Some("relative".into())).is_none());
    }
}

/// Locate the native tools distributed alongside the Windows CLI.
#[cfg(windows)]
pub fn bundled_native_tools() -> Result<PathBuf, String> {
    if !cfg!(target_arch = "x86_64") {
        return Err("The portable Hue native build currently requires Windows x64.".into());
    }
    let executable = executable_path()?;
    let tools = executable
        .parent()
        .ok_or("Cannot locate the Hue installation directory")?
        .join("libexec/llvm-mingw/bin");
    if !tools.is_dir() {
        return Err("Hue's bundled native tools are missing. Extract the complete Hue Windows package and run hue.exe from that folder.".into());
    }
    Ok(tools)
}

/// Keep searches and driver settings inside the shipped native toolchain.
#[cfg(windows)]
pub fn configure_native_tool(command: &mut std::process::Command, tools: &std::path::Path) {
    command.env_clear().env("PATH", tools);
    for name in ["SystemRoot", "WINDIR", "TEMP", "TMP"] {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
}

/// A target pack using Hue's shipped compiler must be just as hermetic as
/// an ordinary portable Windows build. Leave explicitly external SDK tools
/// alone, since they may require their vendor-provided environment.
#[cfg(windows)]
pub fn configure_if_bundled_native_tool(command: &mut std::process::Command) {
    if !portable_root().is_ok_and(|root|root.is_some()) {
        return;
    }
    let Ok(tools) = bundled_native_tools() else { return; };
    let Ok(bin) = tools.canonicalize() else { return; };
    let Ok(program) = std::path::Path::new(command.get_program()).canonicalize() else { return; };
    if program.parent() == Some(bin.as_path()) {
        configure_native_tool(command, &tools);
    }
}
