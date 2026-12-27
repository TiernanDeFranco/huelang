use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use super::plain_metadata;

const BYTE_BUDGET: u64 = 32 * 1024 * 1024;
const ENTRY_BUDGET: usize = 64;
const CHECKSUM_BYTES: u64 = 32;

struct Entry {
    bytes: u64,
    modified: SystemTime,
}

pub(super) struct ObjectCache {
    root: PathBuf,
    compiler: [u8; 32],
}

impl ObjectCache {
    pub(super) fn open(workspace: &Path, driver: &Path) -> io::Result<Self> {
        let root = workspace.join("c-objects");
        match fs::create_dir(&root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        if !plain_metadata(&root)?.is_dir() {
            return Err(io::Error::other(
                "the C object cache is not a real directory",
            ));
        }
        let cache = Self {
            root,
            compiler: compiler_fingerprint(driver)?,
        };
        let _lock = cache.lock()?;
        cache.make_room(0, 0)?;
        Ok(cache)
    }

    // Build targets may share the cache in different processes. Serialize
    // updates and reads without holding a cache lock during compilation.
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
                if !plain_metadata(&path)?.is_file() {
                    return Err(io::Error::other(
                        "the C object cache lock is not a regular file",
                    ));
                }
                OpenOptions::new().read(true).write(true).open(path)?
            }
            Err(error) => return Err(error),
        };
        file.lock()?;
        Ok(file)
    }

    fn entries(&self) -> io::Result<BTreeMap<String, Entry>> {
        let mut entries = BTreeMap::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(key) = name.to_str().and_then(|name| name.strip_suffix(".cobj")) else {
                continue;
            };
            if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            let meta = plain_metadata(&entry.path())?;
            if meta.is_file() {
                entries.insert(
                    key.to_owned(),
                    Entry {
                        bytes: meta.len(),
                        modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    },
                );
            }
        }
        Ok(entries)
    }

    pub(super) fn key(
        &self,
        preprocessed: &Path,
        release: bool,
        foreign: bool,
    ) -> io::Result<String> {
        let mut hash = blake3::Hasher::new();
        // v3: compile into individually collectible function and data sections.
        hash.update(b"Hue C11 object v4\0x86_64-w64-windows-gnu\0");
        hash.update(&[u8::from(release), u8::from(foreign)]);
        hash.update(&self.compiler);
        hash_file(preprocessed, &mut hash)?;
        Ok(hash.finalize().to_hex().to_string())
    }

    pub(super) fn restore(&self, key: &str, output: &Path) -> io::Result<bool> {
        let _lock = self.lock()?;
        let path = self.path(key);
        let bytes = match plain_metadata(&path) {
            Ok(meta) if meta.is_file() => meta.len(),
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        let mut source = File::open(&path)?;
        let mut expected = [0u8; CHECKSUM_BYTES as usize];
        if source.read_exact(&mut expected).is_ok() {
            let mut dest = File::create(output)?;
            let mut hash = blake3::Hasher::new();
            hash.update(key.as_bytes());
            stream(&mut source, &mut hash, Some(&mut dest))?;
            if hash.finalize().as_bytes() == &expected && bytes > CHECKSUM_BYTES {
                return Ok(true);
            }
        }
        drop(source);
        fs::remove_file(path)?;
        Ok(false)
    }

    pub(super) fn store(&self, key: &str, object: &Path, _staging: &Path) -> io::Result<()> {
        let bytes = fs::metadata(object)?.len().saturating_add(CHECKSUM_BYTES);
        if bytes > BYTE_BUDGET {
            return Ok(());
        }
        let _lock = self.lock()?;
        let path = self.path(key);
        if plain_metadata(&path).is_ok_and(|meta| meta.is_file()) {
            return Ok(());
        }
        self.make_room(bytes, 1)?;
        let mut hash = blake3::Hasher::new();
        hash.update(key.as_bytes());
        hash_file(object, &mut hash)?;
        // Stage on the cache's own filesystem: projects and caches may be on
        // different volumes. The cache lock protects publication and eviction.
        let staging = self.root.join(format!(
            "{key}.{}.{}.tmp",
            std::process::id(),
            SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap_or_default()
                .as_nanos()
        ));
        let mut destination = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)?;
        let result = (|| {
            destination.write_all(hash.finalize().as_bytes())?;
            io::copy(&mut File::open(object)?, &mut destination)?;
            destination.sync_all()
        })();
        drop(destination);
        let result = result.and_then(|()| fs::rename(&staging, path));
        if result.is_err() {
            let _ = fs::remove_file(staging);
        }
        result?;
        Ok(())
    }

    fn path(&self, key: &str) -> PathBuf {
        self.root.join(format!("{key}.cobj"))
    }

    fn make_room(&self, bytes: u64, count: usize) -> io::Result<()> {
        let mut entries = self.entries()?;
        let mut total = entries.values().map(|entry| entry.bytes).sum::<u64>();
        while total.saturating_add(bytes) > BYTE_BUDGET || entries.len() + count > ENTRY_BUDGET {
            let (key, entry) = entries
                .iter()
                .min_by_key(|(_, entry)| entry.modified)
                .expect("cache over budget");
            fs::remove_file(self.path(key))?;
            total -= entry.bytes;
            let key = key.clone();
            entries.remove(&key);
        }
        Ok(())
    }
}

fn compiler_fingerprint(driver: &Path) -> io::Result<[u8; 32]> {
    let bin = driver
        .parent()
        .ok_or_else(|| io::Error::other("invalid bundled compiler path"))?;
    let mut paths = fs::read_dir(bin)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.retain(|path| {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| matches!(ext, "exe" | "cfg" | "dll"))
    });
    paths.sort_unstable();
    let mut hash = blake3::Hasher::new();
    for path in paths {
        let name = path
            .file_name()
            .expect("bundled file name")
            .as_encoded_bytes();
        hash.update(&(name.len() as u64).to_le_bytes());
        hash.update(name);
        hash.update(&fs::metadata(&path)?.len().to_le_bytes());
        hash_file(&path, &mut hash)?;
    }
    Ok(*hash.finalize().as_bytes())
}

fn hash_file(path: &Path, hash: &mut blake3::Hasher) -> io::Result<()> {
    stream(&mut File::open(path)?, hash, None)
}

fn stream(
    input: &mut File,
    hash: &mut blake3::Hasher,
    mut output: Option<&mut File>,
) -> io::Result<()> {
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            return Ok(());
        }
        let bytes = &buffer[..count];
        hash.update(bytes);
        if let Some(output) = output.as_deref_mut() {
            output.write_all(bytes)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_builds_see_objects_published_in_the_shared_cache() {
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root =
            std::env::temp_dir().join(format!("hue-c-shared-cache-{}-{nonce}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let driver = root.join("clang.exe");
        fs::write(&driver, b"fixture driver").unwrap();
        let first = ObjectCache::open(&root, &driver).unwrap();
        let second = ObjectCache::open(&root, &driver).unwrap();
        let left = root.join("left.o");
        let right = root.join("right.o");
        fs::write(&left, b"first object").unwrap();
        fs::write(&right, b"second object").unwrap();
        let left_key = first.key(&left, true, true).unwrap();
        let right_key = second.key(&right, true, true).unwrap();

        std::thread::scope(|scope| {
            let a = scope.spawn(|| first.store(&left_key, &left, &root.join("left.tmp")));
            let b = scope.spawn(|| second.store(&right_key, &right, &root.join("right.tmp")));
            a.join().unwrap().unwrap();
            b.join().unwrap().unwrap();
        });
        let restored = root.join("restored.o");
        assert!(second.restore(&left_key, &restored).unwrap());
        assert_eq!(fs::read(&restored).unwrap(), b"first object");
        assert!(first.restore(&right_key, &restored).unwrap());
        assert_eq!(fs::read(&restored).unwrap(), b"second object");
        fs::remove_dir_all(root).unwrap();
    }
}
