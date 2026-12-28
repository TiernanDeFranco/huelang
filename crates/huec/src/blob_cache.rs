//! Bounded host-local cache for trusted, disposable compiler artifacts.
//! Authenticate neither the producer nor the directory. Detect accidental
//! corruption before any consumer decodes the payload.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

const LIMIT: u64 = 64 * 1024 * 1024;
const COUNT: usize = 128;
fn plain(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("redirected cache path"));
        }
    }
    if meta.is_symlink() {
        return Err(io::Error::other("redirected cache path"));
    }
    Ok(meta)
}

pub(crate) struct Store {
    root: PathBuf,
    extension: &'static str,
}

impl Store {
    pub(crate) fn open(root: &Path, bucket: &str, extension: &'static str) -> io::Result<Self> {
        let root = root.join(bucket);
        let meta = match plain(&root) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir_all(&root)?;
                plain(&root)?
            }
            result => result?,
        };
        if !meta.is_dir() {
            return Err(io::Error::other("invalid cache directory"));
        }
        Ok(Self { root, extension })
    }

    fn lock(&self) -> io::Result<File> {
        let path = self.root.join("lock");
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !plain(&path)?.is_file() {
                    return Err(io::Error::other("invalid cache lock"));
                }
                OpenOptions::new().read(true).write(true).open(path)?
            }
            Err(error) => return Err(error),
        };
        file.try_lock()
            .map_err(|_| io::Error::other("cache busy"))?;
        Ok(file)
    }

    fn path(&self, key: &str) -> PathBuf {
        self.root.join(format!("{key}.{}", self.extension))
    }

    pub(crate) fn restore(&self, key: &str) -> Option<Vec<u8>> {
        let _lock = self.lock().ok()?;
        let path = self.path(key);
        let meta = plain(&path).ok()?;
        if !meta.is_file() || !(33..=LIMIT).contains(&meta.len()) {
            return None;
        }
        let mut file = File::open(&path).ok()?;
        let mut expected = [0; 32];
        file.read_exact(&mut expected).ok()?;
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        file.take(meta.len()).read_to_end(&mut bytes).ok()?;
        let mut digest = blake3::Hasher::new();
        digest.update(key.as_bytes());
        digest.update(&bytes);
        if digest.finalize().as_bytes() != &expected || bytes.len() as u64 + 32 != meta.len() {
            let _ = fs::remove_file(path);
            return None;
        }
        Some(bytes)
    }

    pub(crate) fn store(&self, key: &str, bytes: &[u8]) -> io::Result<()> {
        let wanted = bytes.len() as u64 + 32;
        if wanted > LIMIT {
            return Ok(());
        }
        let _lock = self.lock()?;
        let path = self.path(key);
        if plain(&path).is_ok_and(|meta| meta.is_file()) {
            return Ok(());
        }
        let mut entries = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            if !name
                .to_str()
                .and_then(|name| name.strip_suffix(self.extension)?.strip_suffix('.'))
                .is_some_and(|key| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                continue;
            }
            let meta = plain(&entry.path())?;
            if meta.is_file() {
                entries.push((
                    meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    entry.path(),
                    meta.len(),
                ));
            }
        }
        entries.sort_unstable();
        let mut total = entries.iter().map(|entry| entry.2).sum::<u64>();
        let mut count = entries.len();
        for (_, file, size) in entries {
            if total.saturating_add(wanted) <= LIMIT && count < COUNT {
                break;
            }
            fs::remove_file(file)?;
            total -= size;
            count -= 1;
        }
        let staging = self.root.join(format!(
            "{key}.{}.{}.tmp",
            std::process::id(),
            SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap_or_default()
                .as_nanos()
        ));
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&staging)?;
        let mut digest = blake3::Hasher::new();
        digest.update(key.as_bytes());
        digest.update(bytes);
        let result = file
            .write_all(digest.finalize().as_bytes())
            .and_then(|()| file.write_all(bytes))
            .and_then(|()| file.sync_all());
        drop(file);
        let result = result.and_then(|()| fs::rename(&staging, path));
        if result.is_err() {
            let _ = fs::remove_file(staging);
        }
        result
    }
}
