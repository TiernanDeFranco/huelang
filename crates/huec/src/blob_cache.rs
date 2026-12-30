//! Bounded host-local cache for trusted, disposable compiler artifacts.
//! Authenticate neither the producer nor the directory. Detect accidental
//! corruption before any consumer decodes the payload.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[path = "cache_stage.rs"]
mod cache_stage;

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
    limit:u64,
}

impl Store {
    pub(crate) fn open(root: &Path, bucket: &str, extension: &'static str) -> io::Result<Self> {
        Self::open_limited(root,bucket,extension,LIMIT)
    }

    pub(crate) fn open_limited(root: &Path, bucket: &str, extension: &'static str, budget:u64) -> io::Result<Self> {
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
        Ok(Self { root, extension,limit:crate::cache_limits::limit(budget.min(LIMIT)) })
    }

    fn lock(&self, shared: bool) -> io::Result<File> {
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
        if shared {
            file.try_lock_shared()
        } else {
            file.try_lock()
        }
        .map_err(|_| io::Error::other("cache busy"))?;
        Ok(file)
    }

    fn path(&self, key: &str) -> PathBuf {
        self.root.join(format!("{key}.{}", self.extension))
    }

    pub(crate) fn restore(&self, key: &str) -> Option<Vec<u8>> {
        let _lock = self.lock(true).ok()?;
        self.checked(key)
    }

    // Caller holds a shared or exclusive bucket lock. Corruption is a miss;
    // only an exclusive writer may remove or replace the entry.
    fn checked(&self, key: &str) -> Option<Vec<u8>> {
        let path = self.path(key);
        let meta = plain(&path).ok()?;
        if !meta.is_file() || !(33..=self.limit).contains(&meta.len()) {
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
            return None;
        }
        crate::cache_codec::decode(bytes, (LIMIT - 32) as usize).ok()
    }

    pub(crate) fn store(&self, key: &str, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() as u64 + 32 > LIMIT {
            return Ok(());
        }
        let encoded = crate::cache_codec::encode(bytes);
        let bytes = encoded.as_ref();
        let wanted = bytes.len() as u64 + 32;
        if wanted > self.limit {
            return Ok(());
        }
        let _lock = self.lock(false)?;
        let path = self.path(key);
        if plain(&path).is_ok_and(|meta| meta.is_file()) {
            if self.checked(key).is_some() {
                return Ok(());
            }
            fs::remove_file(&path)?;
        }
        let mut entries = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            if name.to_str().is_some_and(cache_stage::recognized) {
                if plain(&entry.path()).is_ok_and(|meta| meta.is_file()) {
                    fs::remove_file(entry.path())?;
                }
                continue;
            }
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
            if total.saturating_add(wanted) <= self.limit && count < COUNT {
                break;
            }
            fs::remove_file(file)?;
            total -= size;
            count -= 1;
        }
        let staging = self.root.join(cache_stage::name(
            key,
            std::process::id(),
            SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap_or_default()
                .as_nanos(),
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_readers_and_abandoned_staging_preserve_cache_boundaries() {
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root =
            std::env::temp_dir().join(format!("hue-blob-stage-{}-{nonce}", std::process::id()));
        let store = Store::open(&root, "bucket", "obj").unwrap();
        let key = "a".repeat(64);
        store.store(&key, b"current").unwrap();
        let reader = store.lock(true).unwrap();
        assert_eq!(store.restore(&key).unwrap(), b"current");
        assert!(store.store(&"b".repeat(64), b"writer").is_err());
        drop(reader);
        // A crashed prior writer can leave a staging file, but a similar
        // legacy/unrecognized path and a directory must never be removed.
        let orphan = store.root.join(cache_stage::name(&key, 100, 1000));
        let ordinary = store.root.join(format!("{key}.100.1000.tmp"));
        let directory = store.root.join(cache_stage::name(&key, 101, 1000));
        fs::write(&orphan, vec![0u8; 8 * 1024 * 1024]).unwrap();
        fs::write(&ordinary, b"unrelated").unwrap();
        fs::create_dir(&directory).unwrap();
        fs::write(store.path(&key), b"damaged").unwrap();
        assert!(store.restore(&key).is_none());
        assert!(store.path(&key).exists());
        store.store(&key, b"repaired").unwrap();
        assert_eq!(store.restore(&key).unwrap(), b"repaired");
        assert!(!orphan.exists());
        assert_eq!(fs::read(&ordinary).unwrap(), b"unrelated");
        assert!(directory.is_dir());
        fs::remove_dir_all(root).unwrap();
    }
}
