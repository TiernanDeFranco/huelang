//! Build a native, local macOS app bundle alongside the ordinary executable.
//! The PNG pixels and their sizes come from the shared ApplicationIcon decoder;
//! this provider only packages them and signs the resulting local app.
use std::{
    ffi::CString,
    fs, io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
};

const MARKER: &str = ".hue-bundle";
const ICON: &str = "AppIcon.icns";
const RENAME_SWAP: u32 = 2;
const RENAME_EXCL: u32 = 4;
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" {
    // Darwin's atomic directory exchange and no-replace publication. The
    // paths and flags are checked here; no arbitrary FFI is user-supplied.
    fn renamex_np(from: *const std::ffi::c_char, to: *const std::ffi::c_char, flags: u32) -> i32;
}

pub(super) fn publish(
    icon: &hue::resolve::ApplicationIcon,
    binary: &Path,
    output: &Path,
) -> Result<(), String> {
    publish_png(binary, output, |size| icon.png_at(size))
}

fn fail(path: &Path, action: &str, err: impl std::fmt::Display) -> String {
    format!(
        "macOS application icon: cannot {action} {}: {err}",
        path.display()
    )
}

fn rename(from: &Path, to: &Path, flags: u32) -> io::Result<()> {
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    if unsafe { renamex_np(from.as_ptr(), to.as_ptr(), flags) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn xml(value: &str) -> Result<String, String> {
    if value
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'))
    {
        return Err("macOS application name is not representable in a property list".into());
    }
    Ok(value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;"))
}

fn plist(name: &str) -> Result<String, String> {
    let name_xml = xml(name)?;
    // Generated local identity; not an Apple developer or distribution ID.
    let suffix: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let suffix = suffix.trim_matches('-');
    let suffix = if suffix.is_empty() { "app" } else { suffix };
    // No package version is available here; do not claim one.
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleExecutable</key><string>{name_xml}</string>
    <key>CFBundleIdentifier</key><string>org.hue.application.{suffix}</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleName</key><string>{name_xml}</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleIconFile</key><string>AppIcon.icns</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
"#
    ))
}

fn icns(mut png_at: impl FnMut(u32) -> Result<Vec<u8>, String>) -> Result<Vec<u8>, String> {
    // Modern icon-family resource types, all PNG payloads. Include standard
    // and Retina variants without re-encoding the same size twice.
    let entries: &[(u32, &[[u8; 4]])] = &[
        (16, &[*b"icp4"]),
        (32, &[*b"icp5", *b"ic11"]),
        (64, &[*b"icp6", *b"ic12"]),
        (128, &[*b"ic07"]),
        (256, &[*b"ic08", *b"ic13"]),
        (512, &[*b"ic09", *b"ic14"]),
        (1024, &[*b"ic10"]),
    ];
    let mut result = b"icns\0\0\0\0".to_vec();
    for &(size, types) in entries {
        let png = png_at(size)?;
        if !png.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err("macOS application icon: resized image is not PNG".into());
        }
        let len = u32::try_from(png.len())
            .ok()
            .and_then(|len| len.checked_add(8))
            .ok_or("macOS application icon: ICNS resource is too large")?;
        for kind in types {
            result.extend_from_slice(kind);
            result.extend_from_slice(&len.to_be_bytes());
            result.extend_from_slice(&png);
        }
    }
    let len =
        u32::try_from(result.len()).map_err(|_| "macOS application icon: ICNS is too large")?;
    result[4..8].copy_from_slice(&len.to_be_bytes());
    Ok(result)
}

fn marker(name: &str) -> String {
    format!("Hue generated application bundle v1\n{name}\n")
}

fn regular(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}
fn directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir())
}
fn names(path: &Path, expected: &[&str]) -> bool {
    if !directory(path) {
        return false;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return false;
    };
    let mut actual = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let Ok(name) = entry.file_name().into_string() else {
            return false;
        };
        actual.push(name);
    }
    actual.sort_unstable();
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    actual == expected
}

fn is_owned(path: &Path, name: &str) -> bool {
    let contents = path.join("Contents");
    let resources = contents.join("Resources");
    // Refuse a foreign app, symlinks, additional user files, or a modified
    // signature. A marker by itself never authorizes removing a tree.
    names(path, &["Contents"])
        && names(
            &contents,
            &["Info.plist", "MacOS", "Resources", "_CodeSignature"],
        )
        && names(&contents.join("MacOS"), &[name])
        && names(&resources, &[ICON, MARKER])
        && names(&contents.join("_CodeSignature"), &["CodeResources"])
        && regular(&contents.join("Info.plist"))
        && regular(&contents.join("MacOS").join(name))
        && regular(&resources.join(ICON))
        && regular(&resources.join(MARKER))
        && regular(&contents.join("_CodeSignature/CodeResources"))
        && fs::metadata(resources.join(MARKER)).is_ok_and(|m| m.len() == marker(name).len() as u64)
        && fs::read_to_string(resources.join(MARKER)).is_ok_and(|s| s == marker(name))
        && Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(path)
            .output()
            .is_ok_and(|o| o.status.success())
}

fn checked_tool(command: &mut Command, action: &str) -> Result<(), String> {
    let output: Output = command
        .output()
        .map_err(|err| format!("macOS application icon: cannot {action}: {err}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "macOS application icon: {action} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

struct Stage {
    path: PathBuf,
    cleanup: bool,
}
impl Drop for Stage {
    fn drop(&mut self) {
        if self.cleanup {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}
fn stage(parent: &Path) -> Result<Stage, String> {
    for _ in 0..64 {
        let path = parent.join(format!(
            ".hue-app-stage-{}-{}.app",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&path) {
            Ok(()) => {
                return Ok(Stage {
                    path,
                    cleanup: true,
                });
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(fail(&path, "create staging bundle", e)),
        }
    }
    Err("macOS application icon: cannot reserve a staging bundle".into())
}
fn identity(path: &Path) -> io::Result<(u64, u64)> {
    let info = fs::symlink_metadata(path)?;
    Ok((info.dev(), info.ino()))
}

fn publish_png(
    binary: &Path,
    output: &Path,
    png_at: impl FnMut(u32) -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    let name = output
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("macOS application icon: executable must have a UTF-8 basename")?;
    let info_plist = plist(name)?;
    if !regular(binary) {
        return Err(fail(
            binary,
            "copy staged native executable",
            "not a regular file",
        ));
    }
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let final_path = parent.join(format!("{name}.app"));
    let old = match identity(&final_path) {
        Ok(id) if is_owned(&final_path, name) => Some(id),
        Ok(_) => {
            return Err(fail(
                &final_path,
                "replace bundle",
                "not an unmodified Hue-generated application",
            ));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => return Err(fail(&final_path, "inspect destination", err)),
    };
    let mut stage = stage(parent)?;
    let contents = stage.path.join("Contents");
    let macos = contents.join("MacOS");
    let resources = contents.join("Resources");
    for path in [&macos, &resources] {
        fs::create_dir_all(path).map_err(|e| fail(path, "create directory", e))?;
    }
    for (path, bytes) in [
        (contents.join("Info.plist"), info_plist.into_bytes()),
        (resources.join(ICON), icns(png_at)?),
        (resources.join(MARKER), marker(name).into_bytes()),
    ] {
        fs::write(&path, bytes).map_err(|e| fail(&path, "write bundle file", e))?;
    }
    let executable = macos.join(name);
    fs::copy(binary, &executable).map_err(|e| fail(&executable, "copy native executable", e))?;
    // This is local ad-hoc signing, using no identity/credentials or
    // notarization. It seals Info.plist/icon/resources and the executable.
    checked_tool(
        Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-", "--timestamp=none"])
            .arg(&stage.path),
        "ad-hoc sign application bundle",
    )?;
    if !is_owned(&stage.path, name) {
        return Err(fail(
            &stage.path,
            "verify signed bundle",
            "unexpected generated layout or invalid signature",
        ));
    }
    if let Some(old) = old {
        // Serialize publication with the filesystem's atomic swap. Recheck
        // identity on both sides and never silently delete a path that
        // changed outside this operation.
        let new_id =
            identity(&stage.path).map_err(|e| fail(&stage.path, "inspect staging bundle", e))?;
        if identity(&final_path).ok() != Some(old) || !is_owned(&final_path, name) {
            return Err(fail(
                &final_path,
                "replace bundle",
                "destination changed during build",
            ));
        }
        stage.cleanup = false;
        if let Err(err) = rename(&stage.path, &final_path, RENAME_SWAP) {
            stage.cleanup = identity(&stage.path).ok() == Some(new_id);
            return Err(fail(&final_path, "atomically replace bundle", err));
        }
        if identity(&stage.path).ok() != Some(old) || !is_owned(&stage.path, name) {
            let restored = identity(&final_path).ok() == Some(new_id)
                && rename(&stage.path, &final_path, RENAME_SWAP).is_ok();
            stage.cleanup = restored && identity(&stage.path).ok() == Some(new_id);
            return Err(fail(
                &final_path,
                "replace changed bundle",
                if restored {
                    "the previous directory was restored".to_owned()
                } else {
                    format!(
                        "the previous directory is preserved at {}",
                        stage.path.display()
                    )
                },
            ));
        }
        stage.cleanup = true; // only the verified previous Hue bundle
    } else {
        rename(&stage.path, &final_path, RENAME_EXCL)
            .map_err(|e| fail(&final_path, "publish new bundle without overwriting", e))?;
        stage.cleanup = false;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn png(size: u32, red: u8) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, size, size);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
            let pixels: Vec<u8> = (0..size * size)
                .flat_map(|i| [red, 128, 0, if i == 0 { 0 } else { 255 }])
                .collect();
            writer
                .write_image_data(&pixels)
                .map_err(|e| e.to_string())?;
        }
        Ok(bytes)
    }

    #[test]
    fn icon_family_preserves_png_sizes_and_alpha() {
        let family = icns(|size| png(size, 64)).unwrap();
        assert_eq!(&family[..4], b"icns");
        assert_eq!(
            u32::from_be_bytes(family[4..8].try_into().unwrap()) as usize,
            family.len()
        );
        let expected = [
            (*b"icp4", 16),
            (*b"icp5", 32),
            (*b"ic11", 32),
            (*b"icp6", 64),
            (*b"ic12", 64),
            (*b"ic07", 128),
            (*b"ic08", 256),
            (*b"ic13", 256),
            (*b"ic09", 512),
            (*b"ic14", 512),
            (*b"ic10", 1024),
        ];
        let mut offset = 8;
        for (kind, size) in expected {
            assert_eq!(family[offset..offset + 4], kind);
            let len =
                u32::from_be_bytes(family[offset + 4..offset + 8].try_into().unwrap()) as usize;
            let payload = &family[offset + 8..offset + len];
            assert_eq!(payload, png(size, 64).unwrap());
            offset += len;
        }
        assert_eq!(offset, family.len());
        assert!(icns(|_| Ok(vec![0; 8])).is_err());
        assert!(plist("bad\rname").is_err());
        assert!(
            plist("Game & <Demo>")
                .unwrap()
                .contains("Game &amp; &lt;Demo&gt;")
        );
    }

    #[test]
    #[ignore = "requires native Apple clang, codesign and iconutil"]
    fn native_bundle_rebuild_and_collision() {
        let root = stage(&std::env::temp_dir()).unwrap();
        let first = root.path.join("first");
        let second = root.path.join("second");
        let src = root.path.join("main.c");
        for (code, binary) in [(41, &first), (42, &second)] {
            fs::write(&src, format!("int main(void) {{ return {code}; }}\n")).unwrap();
            checked_tool(
                Command::new("/usr/bin/xcrun")
                    .arg("clang")
                    .arg(&src)
                    .arg("-o")
                    .arg(binary),
                "compile test binary",
            )
            .unwrap();
        }
        let name = "Hue & Icon <test>";
        let raw = root.path.join(name);
        let bundle = root.path.join(format!("{name}.app"));
        let exe = bundle.join("Contents/MacOS").join(name);
        let icon = bundle.join("Contents/Resources/AppIcon.icns");
        fs::copy(&first, &raw).unwrap();
        publish_png(&first, &raw, |n| png(n, 64)).unwrap();
        assert!(is_owned(&bundle, name));
        checked_tool(
            Command::new("/usr/bin/plutil")
                .arg("-lint")
                .arg(bundle.join("Contents/Info.plist")),
            "validate property list",
        )
        .unwrap();
        let old = fs::read(&icon).unwrap();
        assert_eq!(Command::new(&exe).status().unwrap().code(), Some(41));
        let raw_before = fs::read(&raw).unwrap();

        assert!(publish_png(&second, &raw, |_| Err("injected resize refusal".into())).is_err());
        assert_eq!(fs::read(&icon).unwrap(), old);
        assert_eq!(Command::new(&exe).status().unwrap().code(), Some(41));

        publish_png(&second, &raw, |n| png(n, 192)).unwrap();
        assert_eq!(Command::new(&exe).status().unwrap().code(), Some(42));
        assert_ne!(fs::read(&icon).unwrap(), old);
        assert_eq!(fs::read(&raw).unwrap(), raw_before);
        let decoded = root.path.join("decoded.iconset");
        checked_tool(
            Command::new("/usr/bin/iconutil")
                .args(["-c", "iconset"])
                .arg(&icon)
                .arg("-o")
                .arg(&decoded),
            "decode Apple icon family",
        )
        .unwrap();
        for file in [
            "icon_16x16.png",
            "icon_16x16@2x.png",
            "icon_32x32@2x.png",
            "icon_128x128.png",
            "icon_128x128@2x.png",
            "icon_256x256@2x.png",
            "icon_512x512@2x.png",
        ] {
            assert!(regular(&decoded.join(file)), "missing {file}");
        }
        let extra = bundle.join("Contents/Resources/my-data.txt");
        fs::write(&extra, b"unrelated data").unwrap();
        assert!(publish_png(&first, &raw, |n| png(n, 128)).is_err());
        assert_eq!(fs::read(&extra).unwrap(), b"unrelated data");
        let foreign = root.path.join("Foreign.app");
        fs::create_dir(&foreign).unwrap();
        fs::write(foreign.join("keep"), b"keep").unwrap();
        assert!(publish_png(&first, &root.path.join("Foreign"), |n| png(n, 128)).is_err());
        assert_eq!(fs::read(foreign.join("keep")).unwrap(), b"keep");
        let link = root.path.join("Link.app");
        std::os::unix::fs::symlink(&foreign, &link).unwrap();
        assert!(publish_png(&first, &root.path.join("Link"), |n| png(n, 128)).is_err());
        assert_eq!(fs::read(foreign.join("keep")).unwrap(), b"keep");
    }
}
