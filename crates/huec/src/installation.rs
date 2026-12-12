use std::{env, path::PathBuf};

#[cfg(windows)]
pub const WINDOWS_C_TARGET: &str = "x86_64-w64-windows-gnu";

pub(crate) fn portable_root() -> Option<PathBuf> {
    let executable = env::current_exe().ok()?;
    let directory = executable.parent()?;
    directory
        .join("hue-portable.json")
        .is_file()
        .then(|| directory.to_owned())
}

/// Locate the native tools distributed alongside the Windows CLI.
#[cfg(windows)]
pub fn bundled_native_tools() -> Result<PathBuf, String> {
    if !cfg!(target_arch = "x86_64") {
        return Err("The portable Hue native build currently requires Windows x64.".into());
    }
    let executable = env::current_exe()
        .map_err(|error| format!("Cannot locate the Hue installation: {error}"))?;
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
