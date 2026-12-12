use std::{
    ffi::OsString,
    fs,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::Command,
};

use object::{LittleEndian, pe, pod, read::pe::PeFile};

use super::{BINARY, option_argument, tool_path};

const BUILTINS: &str = "libclang_rt.builtins-x86_64.a";

/// Return the CodeView GUID and age, excluding its signature and PDB path.
pub(super) fn image_identity(bytes: &[u8]) -> Option<&[u8]> {
    let image = PeFile::<pe::ImageNtHeaders64>::parse(bytes).ok()?;
    let directory = image.data_directory(pe::IMAGE_DIRECTORY_ENTRY_DEBUG)?;
    let entries = directory.data(bytes, &image.section_table()).ok()?;
    let entries = pod::slice_from_all_bytes::<pe::ImageDebugDirectory>(entries).ok()?;
    for entry in entries {
        if entry.typ.get(LittleEndian) == pe::IMAGE_DEBUG_TYPE_CODEVIEW {
            let start = entry.pointer_to_raw_data.get(LittleEndian) as usize;
            let end = start.checked_add(entry.size_of_data.get(LittleEndian) as usize)?;
            let record = bytes.get(start..end)?;
            if record.starts_with(b"RSDS") {
                return record.get(4..24);
            }
        }
    }
    None
}

pub(super) struct Runtime {
    libraries: PathBuf,
    builtins: PathBuf,
}

/// Link the same PE/COFF runtime that the bundled Clang driver uses.
pub(super) fn start(bin: &Path, linker: &Path, dir: &Path) -> Result<(Command, Runtime), String> {
    let sysroot = bin.parent().expect("bundled bin has a parent");
    let target = sysroot.join("x86_64-w64-mingw32");
    let libraries = target.join("lib");
    let builtins = runtime_builtins(&sysroot.join("lib/clang"))?;
    for object in ["crt2.o", "crtbegin.o", "crtend.o"] {
        let path = libraries.join(object);
        if !path.is_file() {
            return Err(format!(
                "bundled native tool runtime file missing at {}",
                path.display()
            ));
        }
    }
    let mut link = Command::new(linker);
    link.current_dir(dir);
    hue::installation::configure_native_tool(&mut link, bin);
    link.arg(option_argument(
        "--sysroot=",
        tool_path(sysroot).as_os_str(),
    ))
    .args(["-m", "i386pep", "-Bstatic", "-o", BINARY]);
    for object in ["crt2.o", "crtbegin.o"] {
        link.arg(tool_path(&libraries.join(object)).as_ref());
    }
    for directory in [
        libraries.as_path(),
        &target.join("mingw/lib"),
        &sysroot.join("lib"),
        builtins.parent().expect("builtins library directory"),
    ] {
        link.arg(option_argument("-L", tool_path(directory).as_os_str()));
    }
    Ok((
        link,
        Runtime {
            libraries,
            builtins,
        },
    ))
}

impl Runtime {
    pub(super) fn finish(&self, link: &mut Command) {
        link.args(["--start-group", "-lmingw32"])
            .arg(tool_path(&self.builtins).as_ref())
            .args([
                "-l:libunwind.a",
                "-lmoldname",
                "-lmingwex",
                "-lmsvcrt",
                "-ladvapi32",
                "-lshell32",
                "-luser32",
                "-lkernel32",
                "--end-group",
            ])
            .arg(tool_path(&self.libraries.join("crtend.o")).as_ref());
    }
}

pub(super) fn find_dll(name: &str, search: &[PathBuf]) -> Option<PathBuf> {
    search
        .iter()
        .map(|directory| directory.join(name))
        .find(|path| path.is_file())
        .or_else(|| {
            let path = system_directory()?.join(name);
            path.is_file().then_some(path)
        })
}

fn system_directory() -> Option<PathBuf> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, capacity: u32) -> u32;
    }

    let mut buffer = [0u16; 260];
    // The API writes at most capacity UTF-16 code units, including the NUL.
    let count = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    let count = usize::try_from(count).ok()?;
    (count > 0 && count < buffer.len())
        .then(|| PathBuf::from(OsString::from_wide(&buffer[..count])))
}

fn runtime_builtins(versions: &Path) -> Result<PathBuf, String> {
    let missing = || {
        format!(
            "bundled native tool runtime file {BUILTINS} missing under {}",
            versions.display()
        )
    };
    let mut candidates = fs::read_dir(versions)
        .map_err(|_| missing())?
        .filter_map(|entry| {
            let path = entry.ok()?.path().join("lib/windows").join(BUILTINS);
            path.is_file().then_some(path)
        });
    let builtins = candidates.next().ok_or_else(missing)?;
    if candidates.next().is_some() {
        return Err(format!(
            "bundled native tool contains several versions of {BUILTINS} under {}",
            versions.display()
        ));
    }
    Ok(builtins)
}
