use std::{
    fs,
    fs::File,
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) enum FileIdentity {
    Handle { device: u64, index: [u8; 16] },
    Path(PathBuf),
}

impl FileIdentity {
    /// Use the same open file for the identity query and the source read.
    /// Canonical paths remain a fallback for filesystems without stable IDs.
    pub(super) fn of(path: &Path, file: &File) -> io::Result<Self> {
        if let Some((device, index)) = handle_identity(file)? {
            Ok(Self::Handle { device, index })
        } else {
            fs::canonicalize(path).map(Self::Path)
        }
    }
}

#[cfg(unix)]
fn handle_identity(file: &File) -> io::Result<Option<(u64, [u8; 16])>> {
    use std::os::unix::fs::MetadataExt;

    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "source is not a regular file",
        ));
    }
    let inode = u128::from(metadata.ino());
    Ok((inode != 0).then_some((metadata.dev(), inode.to_ne_bytes())))
}

#[cfg(windows)]
fn handle_identity(file: &File) -> io::Result<Option<(u64, [u8; 16])>> {
    use std::{ffi::c_void, mem::size_of, os::windows::io::AsRawHandle};

    // FILE_ID_INFO from winbase.h and FileIdInfo from minwinbase.h.
    #[repr(C)]
    struct FileIdInfo {
        volume_serial: u64,
        file_id: [u8; 16],
    }

    const FILE_ID_INFO_CLASS: i32 = 18;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: *mut c_void,
            info_class: i32,
            output: *mut c_void,
            output_size: u32,
        ) -> i32;
    }

    let mut info = FileIdInfo {
        volume_serial: 0,
        file_id: [0; 16],
    };
    // The borrowed File keeps the HANDLE live. The output has the ABI layout
    // and size required for FileIdInfo and lives through the call.
    let success = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ID_INFO_CLASS,
            (&mut info as *mut FileIdInfo).cast(),
            size_of::<FileIdInfo>() as u32,
        )
    };
    if success != 0 && info.file_id != [0; 16] {
        return Ok(Some((info.volume_serial, info.file_id)));
    }
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "source is not a regular file",
        ));
    }
    Ok(None)
}

#[cfg(not(any(unix, windows)))]
fn handle_identity(file: &File) -> io::Result<Option<(u64, [u8; 16])>> {
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "source is not a regular file",
        ));
    }
    Ok(None)
}
