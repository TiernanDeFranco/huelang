use std::{fs, io, path::Path, os::unix::fs::PermissionsExt};

const MARKER: &str = ".hue-desktop-entry";
const MARKER_TEXT: &str = "Hue desktop entry v1\n";

fn value(text: &str) -> Result<String, String> {
    if text.chars().any(|c| c.is_control()) {
        return Err("desktop entry values cannot contain control characters".into());
    }
    Ok(text.replace('\\', "\\\\").replace(' ', "\\s"))
}
fn exec(path: &str) -> Result<String, String> {
    if !path.is_ascii() || path.contains(['=', '%']) || path.chars().any(|c| c.is_control()) {
        return Err("Linux desktop executable path must be ASCII without %, =, or control characters".into());
    }
    let mut quoted = String::from("\"");
    for c in path.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') { quoted.push('\\'); }
        quoted.push(c);
    }
    quoted.push('"');
    // Desktop entry general escaping is decoded before Exec's quoting rules.
    Ok(quoted.replace('\\', "\\\\"))
}

fn expected(directory: &Path, launcher: &str) -> Result<bool, String> {
    let metadata = match fs::symlink_metadata(directory) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.to_string()),
    };
    if !metadata.file_type().is_dir() {
        return Err(format!("refusing to replace non-directory '{}'", directory.display()));
    }
    let allowed = [MARKER, "icon.png", launcher];
    let entries = fs::read_dir(directory).map_err(|e| e.to_string())?;
    let mut count = 0;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_type().map_err(|e| e.to_string())?.is_file()
            || !allowed.iter().any(|n| entry.file_name() == *n) {
            return Err(format!("refusing to replace directory containing unexpected entries: '{}'", directory.display()));
        }
        count += 1;
    }
    if count != allowed.len() || fs::read(directory.join(MARKER)).map_err(|e| e.to_string())? != MARKER_TEXT.as_bytes() {
        return Err(format!("refusing to replace unrelated desktop entry directory '{}'", directory.display()));
    }
    Ok(true)
}

fn clean(directory: &Path, launcher: &str) {
    for file in [MARKER, "icon.png", launcher] {
        let _ = fs::remove_file(directory.join(file));
    }
    let _ = fs::remove_dir(directory);
}

pub(super) fn publish(
    icon: &hue::resolve::ApplicationIcon, binary: &Path, output: &Path,
) -> Result<(), String> {
    let name = output.file_name().and_then(|n| n.to_str()).ok_or("desktop entry executable name must be UTF-8")?;
    let parent = output.parent().ok_or("missing executable parent")?;
    let destination = parent.join(format!("{name}.desktop-entry"));
    if icon.canonical_path.starts_with(&destination) {
        return Err("icon input cannot be inside its generated desktop entry directory".into());
    }
    let launcher = format!("{name}.desktop");
    let exists = expected(&destination, &launcher)?;
    let path = output.to_str().ok_or("desktop entry executable path must be UTF-8")?;
    let icon_path = destination.join("icon.png");
    let icon_path = icon_path.to_str().ok_or("desktop entry icon path must be UTF-8")?;
    let data = format!("[Desktop Entry]\nType=Application\nName={}\nExec={}\nIcon={}\nTerminal=false\n",
        value(name)?, exec(path)?, value(icon_path)?);
    // Workspace is private to this build and already held by the build lock.
    let scratch = binary.parent().ok_or("missing build workspace")?;
    let stage = scratch.join("desktop-entry.new");
    let backup = scratch.join("desktop-entry.old");
    if stage.exists() || backup.exists() { return Err("desktop entry staging path already exists".into()); }
    fs::create_dir(&stage).map_err(|e| e.to_string())?;
    let stage_result = (|| -> Result<(), String> {
        fs::write(stage.join(MARKER), MARKER_TEXT).map_err(|e| e.to_string())?;
        fs::write(stage.join("icon.png"), icon.png_at(256)?).map_err(|e| e.to_string())?;
        let file = stage.join(&launcher);
        fs::write(&file, data).map_err(|e| e.to_string())?;
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(error) = stage_result { clean(&stage, &launcher); return Err(error); }
    if exists {
        if let Err(e) = fs::rename(&destination, &backup) { clean(&stage, &launcher); return Err(e.to_string()); }
    }
    if let Err(e) = fs::rename(&stage, &destination) {
        if exists {
            fs::rename(&backup, &destination).map_err(|restore| format!("desktop entry publication failed ({e}); restoring prior directory failed ({restore})"))?;
        }
        clean(&stage, &launcher);
        return Err(e.to_string());
    }
    if exists { clean(&backup, &launcher); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn escaping() {
        assert_eq!(exec("/tmp/foo bar").unwrap(), "\"/tmp/foo bar\"");
        assert_eq!(exec("/tmp/$foo").unwrap(), "\"/tmp/\\\\$foo\"");
        assert!(exec("/tmp/a\nExec=bad").is_err());
        assert!(exec("/tmp/a%b").is_err());
        assert!(exec("/tmp/a=b").is_err());
        assert_eq!(value("A B\\C").unwrap(), "A\\sB\\\\C");
    }
}
