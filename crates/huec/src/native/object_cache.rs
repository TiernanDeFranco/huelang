/*! Host-local content-addressed Cranelift object store. A hit skips only native
code generation; callers must still run the verification and native planning
gates. Cache directories are trusted, not authenticated distribution channels. */
use super::{ObjectCode, plan::Program};
use std::{
    fs::{self, File, OpenOptions},
    hash::{Hash, Hasher},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

const LIMIT: u64 = 64 * 1024 * 1024;
const COUNT: usize = 128;
const BUILD: &str = env!("HUE_PROOF_BUILD");

struct Key(blake3::Hasher);
impl Hasher for Key {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }
    fn finish(&self) -> u64 {
        u64::from_le_bytes(self.0.finalize().as_bytes()[..8].try_into().unwrap())
    }
}

/// Include the full checked source projection and lowered runtime program, not
/// just the entry's source. This deliberately invalidates an entire native
/// object when its input changes; the proof cache retains individual proofs.
pub(super) fn key(
    program: &Program<'_>,
    release: bool,
    optimizations: super::Optimizations,
    archive: bool,
) -> String {
    let mut key = Key(blake3::Hasher::new());
    (
        "hue-cranelift-object-v1",
        BUILD,
        target_lexicon::HOST.to_string(),
        release,
        archive,
        optimizations.storage_elision,
        optimizations.instrument_trust,
        program.instrument_trust,
        program.entry,
        program.root,
        program.strings,
        program.maps,
    )
        .hash(&mut key);
    program.functions.hash(&mut key);
    program.statics.hash(&mut key);
    program.trait_tables.hash(&mut key);
    program.slot_providers.hash(&mut key);
    program.slot_payloads.hash(&mut key);
    program.slot_arrays.hash(&mut key);
    program.inline_trait_payloads.hash(&mut key);
    program.inline.hash(&mut key);
    program.address_taken.hash(&mut key);
    program.trust_checks.hash(&mut key);
    let check = program.check;
    check.functions.hash(&mut key);
    check.summaries.hash(&mut key);
    let project = &check.project;
    format!(
        "{:?} {:?} {:?} {:?}",
        project.target, project.source_os, project.c_abi, project.simd_adds
    )
    .hash(&mut key);
    for (id, module) in project.modules.iter().enumerate() {
        (
            id,
            module.file,
            project.qualified_module(id),
            project.is_std_module(id),
        )
            .hash(&mut key);
    }
    for function in &program.functions {
        (
            function.id,
            program.origin(function.id),
            program.module(function.id),
        )
            .hash(&mut key);
    }
    for (id, source) in check.sources.files.iter().enumerate() {
        (id, source.path.file_name(), source.text.as_str()).hash(&mut key);
    }
    key.0.finalize().to_hex().to_string()
}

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

pub(super) struct Store {
    root: PathBuf,
}

impl Store {
    pub(super) fn open(root: &Path) -> io::Result<Self> {
        let root = root.join("cranelift-objects-v1");
        fs::create_dir_all(&root)?;
        if !plain(&root)?.is_dir() {
            return Err(io::Error::other("invalid cache directory"));
        }
        Ok(Self { root })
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
        self.root.join(format!("{key}.obj"))
    }

    pub(super) fn restore(&self, key: &str) -> Option<ObjectCode> {
        let _lock = self.lock().ok()?;
        let path = self.path(key);
        let meta = plain(&path).ok()?;
        if !meta.is_file() || !(33..=LIMIT).contains(&meta.len()) {
            return None;
        }
        let mut file = File::open(&path).ok()?;
        let mut expected = [0; 32];
        file.read_exact(&mut expected).ok()?;
        let mut bytes = Vec::new();
        file.take(LIMIT).read_to_end(&mut bytes).ok()?;
        let mut digest = blake3::Hasher::new();
        digest.update(key.as_bytes());
        digest.update(&bytes);
        if digest.finalize().as_bytes() != &expected || bytes.len() as u64 + 32 != meta.len() {
            let _ = fs::remove_file(path);
            return None;
        }
        Some(ObjectCode {
            bytes,
            ir: None,
            lower_ms: 0.0,
            codegen_ms: 0.0,
            object_ms: 0.0,
            cache_hit: true,
        })
    }

    pub(super) fn store(&self, key: &str, bytes: &[u8]) -> io::Result<()> {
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
                .and_then(|name| name.strip_suffix(".obj"))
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
