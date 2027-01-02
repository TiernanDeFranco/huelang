use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use super::plain_metadata;
#[path = "../cache_stage.rs"]
mod cache_stage;

const BYTE_BUDGET: u64 = 32 * 1024 * 1024;
const LOCAL_ENTRY_BUDGET: usize = 64;
// A full engine can have more than 64 translation units; retain the same
// byte budget but avoid cyclic eviction on repeated shared-cache builds.
const SHARED_ENTRY_BUDGET: usize = 512;
const CHECKSUM_BYTES: u64 = 32;

struct Entry {
    bytes: u64,
    modified: SystemTime,
}

pub(super) struct ObjectCache {
    root: PathBuf,
    compiler: [u8; 32],
    target: &'static [u8],
    limit:u64,
    entry_limit: usize,
}

impl ObjectCache {
    pub(super) fn open(workspace: &Path, driver: &Path, jobs: usize) -> io::Result<Self> {Self::open_with_limit(workspace,driver,jobs,BYTE_BUDGET,LOCAL_ENTRY_BUDGET)}
    pub(super) fn open_shared(workspace:&Path,driver:&Path,jobs:usize)->io::Result<Self>{Self::open_with_limit(workspace,driver,jobs,hue::cache_limits::limit(BYTE_BUDGET),SHARED_ENTRY_BUDGET)}
    fn open_with_limit(workspace:&Path,driver:&Path,jobs:usize,limit:u64,entry_limit:usize)->io::Result<Self>{
        Self::open_fingerprinted(workspace, compiler_fingerprint(driver,jobs)?, b"x86_64-w64-windows-gnu\0",limit,entry_limit)
    }

    #[cfg(all(target_os="macos",target_arch="aarch64"))]
    pub(super) fn open_apple_shared(workspace:&Path,compiler:[u8;32])->io::Result<Self>{
        Self::open_fingerprinted(workspace,compiler,b"arm64-apple-macos-stock-v1\0",hue::cache_limits::limit(BYTE_BUDGET),SHARED_ENTRY_BUDGET)
    }

    #[cfg(all(target_os="macos",target_arch="aarch64"))]
    pub(super) fn open_apple_objc_shared(workspace:&Path,compiler:[u8;32])->io::Result<Self>{
        Self::open_fingerprinted(workspace,compiler,b"arm64-apple-macos-stock-objc-v1\0",hue::cache_limits::limit(BYTE_BUDGET),SHARED_ENTRY_BUDGET)
    }

    fn open_fingerprinted(workspace:&Path,compiler:[u8;32],target:&'static [u8],limit:u64,entry_limit:usize)->io::Result<Self>{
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
            compiler,
            target,
            limit,
            entry_limit,
        };
        let _lock = cache.lock(false)?;
        cache.make_room(0, 0)?;
        Ok(cache)
    }

    // Build targets may share the cache in different processes. Serialize
    // updates and reads without holding a cache lock during compilation.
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
                if !plain_metadata(&path)?.is_file() {
                    return Err(io::Error::other(
                        "the C object cache lock is not a regular file",
                    ));
                }
                OpenOptions::new().read(true).write(true).open(path)?
            }
            Err(error) => return Err(error),
        };
        if shared {
            file.lock_shared()?;
        } else {
            file.lock()?;
        }
        Ok(file)
    }

    fn entries(&self) -> io::Result<BTreeMap<String, Entry>> {
        let mut entries = BTreeMap::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            if name.to_str().is_some_and(cache_stage::recognized) {
                if plain_metadata(&entry.path()).is_ok_and(|meta| meta.is_file()) {
                    fs::remove_file(entry.path())?;
                }
                continue;
            }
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
        cpu: hue::native::TargetCpu,
    ) -> io::Result<String> {
        let mut hash = blake3::Hasher::new();
        // v6: independent file digests, deterministically combined.
        hash.update(b"Hue C11 object v8\0");
        hash.update(self.target);
        hash.update(&[u8::from(release), u8::from(foreign)]);
        hash.update(&self.compiler);
        for (_, flag) in cpu.features() {
            hash.update(flag.as_bytes());
            hash.update(&[0]);
        }
        hash.update(&[u8::from(cpu == hue::native::TargetCpu::Native)]);
        if !foreign && cpu == hue::native::TargetCpu::Native {
            hash.update(b"-ffp-contract=off\0");
        }
        hash_file(preprocessed, &mut hash)?;
        Ok(hash.finalize().to_hex().to_string())
    }

    pub(super) fn restore(&self, key: &str, output: &Path) -> io::Result<bool> {
        let _lock = self.lock(true)?;
        self.checked(key, Some(output))
    }

    // Shared readers never delete entries. An exclusive writer rechecks an
    // existing object before replacing corruption, including a concurrent hit.
    fn checked(&self, key: &str, output: Option<&Path>) -> io::Result<bool> {
        let path = self.path(key);
        let bytes = match plain_metadata(&path) {
            Ok(meta) if meta.is_file() => meta.len(),
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if !(CHECKSUM_BYTES + 1..=self.limit).contains(&bytes) {
            return Ok(false);
        }
        let mut source = File::open(&path)?;
        let mut expected = [0u8; CHECKSUM_BYTES as usize];
        if source.read_exact(&mut expected).is_err() {
            return Ok(false);
        }
        let mut encoded = Vec::with_capacity((bytes - CHECKSUM_BYTES) as usize);
        source.take(BYTE_BUDGET).read_to_end(&mut encoded)?;
        let mut hash = blake3::Hasher::new();
        hash.update(key.as_bytes());
        hash.update(&encoded);
        if encoded.len() as u64 + CHECKSUM_BYTES != bytes || hash.finalize().as_bytes() != &expected
        {
            return Ok(false);
        }
        let Ok(raw) = hue::cache_codec::decode(encoded, (BYTE_BUDGET - CHECKSUM_BYTES) as usize)
        else {
            return Ok(false);
        };
        if raw.is_empty() {
            return Ok(false);
        }
        // Only validated, decoded, ordinary object bytes enter this build's
        // private output directory. No decoder representation reaches the linker.
        if let Some(output) = output {
            fs::write(output, &raw)?;
        }
        Ok(true)
    }

    pub(super) fn store(&self, key: &str, object: &Path, _staging: &Path) -> io::Result<()> {
        let raw_bytes = fs::metadata(object)?.len().saturating_add(CHECKSUM_BYTES);
        if raw_bytes > BYTE_BUDGET || raw_bytes <= CHECKSUM_BYTES {
            return Ok(());
        }
        let mut raw = Vec::with_capacity((raw_bytes - CHECKSUM_BYTES) as usize);
        File::open(object)?
            .take(BYTE_BUDGET)
            .read_to_end(&mut raw)?;
        if raw.len() as u64 + CHECKSUM_BYTES != raw_bytes {
            return Err(io::Error::other(
                "C object changed during cache publication",
            ));
        }
        let encoded = hue::cache_codec::encode(&raw);
        let bytes = encoded.len() as u64 + CHECKSUM_BYTES;
        if bytes > self.limit {
            return Ok(());
        }
        let _lock = self.lock(false)?;
        let path = self.path(key);
        if plain_metadata(&path).is_ok_and(|meta| meta.is_file()) {
            if self.checked(key, None)? {
                return Ok(());
            }
            fs::remove_file(&path)?;
        }
        self.make_room(bytes, 1)?;
        let mut hash = blake3::Hasher::new();
        hash.update(key.as_bytes());
        // Stage on the cache's own filesystem: projects and caches may be on
        // different volumes. The cache lock protects publication and eviction.
        let staging = self.root.join(cache_stage::name(
            key,
            std::process::id(),
            SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap_or_default()
                .as_nanos(),
        ));
        let mut destination = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)?;
        let result = (|| {
            hash.update(&encoded);
            destination.write_all(hash.finalize().as_bytes())?;
            destination.write_all(&encoded)?;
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

    #[cfg(windows)]
    pub(super) fn verify_compiler(&self,driver:&Path,jobs:usize)->io::Result<()> {
        if compiler_fingerprint(driver,jobs)?!=self.compiler{return Err(io::Error::other("hermetic bundled compiler changed during build"));}Ok(())
    }
    #[cfg(windows)]
    pub(super) fn fast_key(&self,namespace:&[u8;32],command:&std::process::Command)->String{
        let mut h=blake3::Hasher::new();h.update(b"Hue closed C object reference v3\0");h.update(self.target);h.update(&self.compiler);h.update(namespace);
        for x in std::iter::once(command.get_program()).chain(command.get_args()){let b=x.as_encoded_bytes();h.update(&(b.len() as u64).to_le_bytes());h.update(b);}
        let env:BTreeMap<_,_>=command.get_envs().collect();for (k,v) in env{let b=k.as_encoded_bytes();h.update(&(b.len() as u64).to_le_bytes());h.update(b);h.update(&[u8::from(v.is_some())]);if let Some(v)=v{let b=v.as_encoded_bytes();h.update(&(b.len() as u64).to_le_bytes());h.update(b);}}
        h.finalize().to_hex().to_string()
    }
    #[cfg(windows)]
    pub(super) fn restore_fast(&self,fast:&str,output:&Path)->io::Result<bool>{
        let _lock=self.lock(true)?;let p=self.root.join(format!("{fast}.cref"));let meta=match plain_metadata(&p){Ok(m) if m.is_file()=>m,Ok(_)=>return Ok(false),Err(e) if e.kind()==io::ErrorKind::NotFound=>return Ok(false),Err(e)=>return Err(e)};
        if meta.len()!=96{return Ok(false)}let mut b=[0u8;96];if File::open(&p)?.read_exact(&mut b).is_err(){return Ok(false)}let mut h=blake3::Hasher::new();h.update(fast.as_bytes());h.update(&b[32..]);if h.finalize().as_bytes()!=&b[..32]||!b[32..].iter().all(u8::is_ascii_hexdigit){return Ok(false)}
        self.checked(std::str::from_utf8(&b[32..]).map_err(io::Error::other)?,Some(output))
    }
    #[cfg(windows)]
    pub(super) fn store_fast_batch<'a>(&self, records: impl Iterator<Item=(&'a str,&'a str)>) -> io::Result<()> {
        // Fast-reference publication is already ordered by native unit index.
        // Keep the existing per-key object verification, fsync and atomic
        // rename, but share the exclusive cache lock and a single bounded
        // reference inventory across this ordered batch. Hot hits publish none.
        let mut records=records.peekable();
        if records.peek().is_none(){return Ok(())}
        let _lock=self.lock(false)?;
        let mut inventory:Option<std::collections::BTreeSet<(SystemTime,PathBuf)>>=None;
        for (fast,key) in records {
            if !self.checked(key,None)?{continue;}
            let p=self.root.join(format!("{fast}.cref"));
            let mut h=blake3::Hasher::new();h.update(fast.as_bytes());h.update(key.as_bytes());
            let mut bytes=Vec::with_capacity(96);bytes.extend_from_slice(h.finalize().as_bytes());bytes.extend_from_slice(key.as_bytes());
            if let Ok(m)=plain_metadata(&p){
                if !m.is_file(){return Err(io::Error::other("invalid hermetic cache reference"))}
                if m.len()==96&&fs::read(&p)?==bytes{continue;}
                fs::remove_file(&p)?;
                // Windows may resolve a lower-case generated key through an
                // existing differently cased name. On either case-sensitive
                // or case-insensitive directories, rescan after such an alias
                // rather than keep a stale path or drop a distinct real entry.
                let alias=inventory.as_ref().is_some_and(|entries|entries.iter().any(|(_,path)|path!=&p&&path.file_name().and_then(|n|n.to_str()).zip(p.file_name().and_then(|n|n.to_str())).is_some_and(|(a,b)|a.eq_ignore_ascii_case(b))));
                if alias{inventory=None;}
                else if let Some(entries)=inventory.as_mut(){entries.retain(|(_,path)|path!=&p);}
            }
            if inventory.is_none(){
                let mut entries=std::collections::BTreeSet::new();
                for e in fs::read_dir(&self.root)?{
                    let e=e?;let name=e.file_name();
                    if name.to_str().and_then(|x|x.strip_suffix(".cref")).is_some_and(|k|k.len()==64&&k.bytes().all(|c|c.is_ascii_hexdigit())){
                        let m=plain_metadata(&e.path())?;
                        if m.is_file(){entries.insert((m.modified().unwrap_or(SystemTime::UNIX_EPOCH),e.path()));}
                    }
                }
                inventory=Some(entries);
            }
            let entries=inventory.as_mut().expect("initialized reference inventory");
            // As before, evict oldest (timestamp, path) first. Newly published
            // entries participate using their actual file timestamp; existing
            // identical references keep their original timestamp and order.
            while entries.len()>=2048{
                let (_,old)=entries.pop_first().expect("reference cache over cap");fs::remove_file(old)?;
            }
            let stage=self.root.join(cache_stage::name(fast,std::process::id(),SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos()));
            let mut f=OpenOptions::new().write(true).create_new(true).open(&stage)?;
            let result=f.write_all(&bytes).and_then(|()|f.sync_all());drop(f);
            let result=result.and_then(|()|fs::rename(&stage,&p));if result.is_err(){let _=fs::remove_file(&stage);}result?;
            let m=plain_metadata(&p)?;if !m.is_file(){return Err(io::Error::other("invalid published hermetic cache reference"))}
            entries.insert((m.modified().unwrap_or(SystemTime::UNIX_EPOCH),p));
        }
        Ok(())
    }
    fn path(&self, key: &str) -> PathBuf {
        self.root.join(format!("{key}.cobj"))
    }

    fn make_room(&self, bytes: u64, count: usize) -> io::Result<()> {
        let mut entries = self.entries()?;
        let mut total = entries.values().map(|entry| entry.bytes).sum::<u64>();
        while total.saturating_add(bytes) > self.limit || entries.len() + count > self.entry_limit {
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

fn compiler_fingerprint(driver: &Path, jobs: usize) -> io::Result<[u8; 32]> {
    let bin = driver
        .parent()
        .ok_or_else(|| io::Error::other("invalid bundled compiler path"))?;
    let mut paths = fs::read_dir(bin)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.retain(|path| {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ["exe", "cfg", "dll"]
                    .iter()
                    .any(|kind| ext.eq_ignore_ascii_case(kind))
            })
    });
    paths.sort_unstable();
    let sizes = paths
        .iter()
        .map(|path| fs::metadata(path).map(|m| m.len()))
        .collect::<io::Result<Vec<_>>>()?;
    let mut digests = vec![[0u8; 32]; paths.len()];
    // The installed compiler usually has two large DLLs. Hash one large file
    // concurrently with the remaining files, bounded by the user's job budget.
    // Tiny toolsets avoid thread setup. Names, lengths and full content hashes
    // always enter the final digest in the same canonical order, even at -j1.
    let largest = sizes
        .iter()
        .enumerate()
        .max_by_key(|(_, size)| *size)
        .map(|(i, _)| i);
    let parallel = largest.filter(|&i| {
        jobs > 1
            && sizes[i] >= 8 * 1024 * 1024
            && sizes
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, size)| *size)
                .sum::<u64>()
                >= 8 * 1024 * 1024
    });
    if let Some(largest) = parallel {
        std::thread::scope(|scope| {
            let other = scope.spawn(|| digest_tool(&paths[largest], sizes[largest]));
            for (index, path) in paths.iter().enumerate() {
                if index != largest {
                    digests[index] = digest_tool(path, sizes[index])?;
                }
            }
            digests[largest] = other
                .join()
                .map_err(|_| io::Error::other("tool fingerprint worker panicked"))??;
            Ok::<_, io::Error>(())
        })?;
    } else {
        for (index, path) in paths.iter().enumerate() {
            digests[index] = digest_tool(path, sizes[index])?;
        }
    }
    let mut hash = blake3::Hasher::new();
    hash.update(b"Hue bundled tool content v2\0");
    for (index, path) in paths.iter().enumerate() {
        let name = path
            .file_name()
            .expect("bundled file name")
            .as_encoded_bytes();
        hash.update(&(name.len() as u64).to_le_bytes());
        hash.update(name);
        hash.update(&sizes[index].to_le_bytes());
        hash.update(&digests[index]);
    }
    Ok(*hash.finalize().as_bytes())
}

pub(super) fn digest_tool(path: &Path, size: u64) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let before = file.metadata()?;
    if before.len() != size {
        return Err(io::Error::other(
            "bundled tool changed while being fingerprinted",
        ));
    }
    let mut hash = blake3::Hasher::new();
    stream(&mut file, &mut hash, None)?;
    let after = file.metadata()?;
    if after.len() != size || before.modified()? != after.modified()? {
        return Err(io::Error::other(
            "bundled tool changed while being fingerprinted",
        ));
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
    fn shared_c_object_cache_retains_engine_sized_workload_under_same_byte_cap() {
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("hue-c-engine-cache-{}-{nonce}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let shared = root.join("shared");
        let local = root.join("local");
        fs::create_dir(&shared).unwrap();
        fs::create_dir(&local).unwrap();
        let target = b"engine-fixture";
        let shared = ObjectCache::open_fingerprinted(&shared, [1;32], target, BYTE_BUDGET, SHARED_ENTRY_BUDGET).unwrap();
        let local = ObjectCache::open_fingerprinted(&local, [1;32], target, BYTE_BUDGET, LOCAL_ENTRY_BUDGET).unwrap();
        let input = root.join("unit.o");
        let output = root.join("restored.o");
        let mut keys = Vec::new();
        for unit in 0u32..132 {
            let bytes = unit.to_le_bytes().repeat(1024);
            fs::write(&input, &bytes).unwrap();
            let key = shared.key(&input, true, false, hue::native::TargetCpu::Baseline).unwrap();
            shared.store(&key, &input, &root.join("unused.tmp")).unwrap();
            local.store(&key, &input, &root.join("unused.tmp")).unwrap();
            keys.push((key, bytes));
        }
        assert_eq!(shared.entries().unwrap().len(), 132);
        assert_eq!(local.entries().unwrap().len(), LOCAL_ENTRY_BUDGET);
        assert!(shared.entries().unwrap().values().map(|e| e.bytes).sum::<u64>() <= BYTE_BUDGET);
        for (key, bytes) in keys {
            assert!(shared.restore(&key, &output).unwrap());
            assert_eq!(fs::read(&output).unwrap(), bytes);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn native_c_object_target_and_full_compiler_identity_are_distinct() {
        let nonce=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root=std::env::temp_dir().join(format!("hue-c-object-target-{}-{nonce}",std::process::id()));
        fs::create_dir(&root).unwrap();
        let input=root.join("unit.i");fs::write(&input,b"int main(void){return 0;}").unwrap();
        let windows=ObjectCache::open_fingerprinted(&root,[1;32],b"x86_64-w64-windows-gnu\0",BYTE_BUDGET,LOCAL_ENTRY_BUDGET).unwrap();
        let apple=ObjectCache::open_fingerprinted(&root,[1;32],b"arm64-apple-macos-stock-v1\0",BYTE_BUDGET,LOCAL_ENTRY_BUDGET).unwrap();
        let changed=ObjectCache::open_fingerprinted(&root,[2;32],b"arm64-apple-macos-stock-v1\0",BYTE_BUDGET,LOCAL_ENTRY_BUDGET).unwrap();
        let objc=ObjectCache::open_fingerprinted(&root,[1;32],b"arm64-apple-macos-stock-objc-v1\0",BYTE_BUDGET,LOCAL_ENTRY_BUDGET).unwrap();
        let key=|cache:&ObjectCache|cache.key(&input,true,false,hue::native::TargetCpu::Baseline).unwrap();
        assert_ne!(key(&windows),key(&apple));assert_ne!(key(&apple),key(&changed));assert_ne!(key(&apple),key(&objc));assert_ne!(key(&windows),key(&objc));
        let mut previous=blake3::Hasher::new();
        previous.update(b"Hue C11 object v8\0x86_64-w64-windows-gnu\0");
        previous.update(&[1,0]);previous.update(&[1;32]);previous.update(&[0]);
        hash_file(&input,&mut previous).unwrap();
        assert_eq!(key(&windows),previous.finalize().to_hex().to_string());
        assert_eq!(key(&apple),key(&apple));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn compiler_fingerprint_is_independent_of_job_count_and_tracks_all_bytes() {
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root =
            std::env::temp_dir().join(format!("hue-tool-digest-{}-{nonce}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let driver = root.join("clang.exe");
        let a = root.join("a.DLL");
        let b = root.join("b.dll");
        fs::write(&driver, b"driver").unwrap();
        fs::write(&a, vec![0u8; 8 * 1024 * 1024]).unwrap();
        fs::write(&b, vec![1u8; 8 * 1024 * 1024]).unwrap();
        let before = compiler_fingerprint(&driver, 1).unwrap();
        assert_eq!(before, compiler_fingerprint(&driver, 2).unwrap());
        // Edit one byte without changing the file length; no metadata-only
        // short-cut may keep the old digest. Upper-case extensions count too.
        let mut file = OpenOptions::new().write(true).open(&a).unwrap();
        file.write_all(&[9]).unwrap();
        drop(file);
        let after = compiler_fingerprint(&driver, 2).unwrap();
        assert_ne!(before, after);
        assert_eq!(after, compiler_fingerprint(&driver, 1).unwrap());
        fs::rename(&b, root.join("renamed.dll")).unwrap();
        assert_ne!(after, compiler_fingerprint(&driver, 2).unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shared_c_readers_repair_corruption_and_recover_abandoned_staging() {
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("hue-c-stage-{}-{nonce}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let driver = root.join("clang.exe");
        fs::write(&driver, b"fixture driver").unwrap();
        let cache = ObjectCache::open(&root, &driver, 1).unwrap();
        let input = root.join("source.o");
        let restored = root.join("restored.o");
        fs::write(&input, b"original object").unwrap();
        let key = cache
            .key(&input, true, true, hue::native::TargetCpu::Baseline)
            .unwrap();
        cache.store(&key, &input, &root.join("unused.tmp")).unwrap();
        let reader = cache.lock(true).unwrap();
        assert!(cache.restore(&key, &restored).unwrap());
        assert_eq!(fs::read(&restored).unwrap(), b"original object");
        drop(reader);
        let orphan = cache.root.join(cache_stage::name(&key, 100, 200));
        let ordinary = cache.root.join(format!("{key}.100.200.tmp"));
        let directory = cache.root.join(cache_stage::name(&key, 101, 200));
        fs::write(&orphan, vec![0u8; 8 * 1024 * 1024]).unwrap();
        fs::write(&ordinary, b"not Hue staging").unwrap();
        fs::create_dir(&directory).unwrap();
        fs::write(cache.path(&key), b"damaged").unwrap();
        assert!(!cache.restore(&key, &restored).unwrap());
        assert!(cache.path(&key).exists());
        cache.store(&key, &input, &root.join("unused.tmp")).unwrap();
        assert!(cache.restore(&key, &restored).unwrap());
        assert_eq!(fs::read(&restored).unwrap(), b"original object");
        assert!(!orphan.exists());
        assert_eq!(fs::read(&ordinary).unwrap(), b"not Hue staging");
        assert!(directory.is_dir());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn compressed_c_objects_restore_exact_bytes_and_reject_bad_decoded_length() {
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root =
            std::env::temp_dir().join(format!("hue-c-compression-{}-{nonce}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let driver = root.join("clang.exe");
        fs::write(&driver, b"fixture driver").unwrap();
        let cache = ObjectCache::open(&root, &driver, 1).unwrap();
        let input = root.join("input.o");
        let restored = root.join("restored.o");
        let raw: Vec<u8> = (0..65536).map(|i| (i % 16) as u8).collect();
        fs::write(&input, &raw).unwrap();
        let key = cache
            .key(&input, true, true, hue::native::TargetCpu::Baseline)
            .unwrap();
        cache.store(&key, &input, &root.join("unused.tmp")).unwrap();
        let path = cache.path(&key);
        let mut packed = fs::read(&path).unwrap();
        assert!(packed.len() < raw.len() / 4);
        assert!(packed[32..].starts_with(b"HUE-LZ4-v1!!"));
        assert!(cache.restore(&key, &restored).unwrap());
        assert_eq!(fs::read(&restored).unwrap(), raw);
        // Preserve a valid outer checksum to exercise the decoder's own bound.
        packed[32 + 13..32 + 21].copy_from_slice(&u64::MAX.to_le_bytes());
        let mut hash = blake3::Hasher::new();
        hash.update(key.as_bytes());
        hash.update(&packed[32..]);
        packed[..32].copy_from_slice(hash.finalize().as_bytes());
        fs::write(&path, packed).unwrap();
        fs::write(&restored, b"sentinel").unwrap();
        assert!(!cache.restore(&key, &restored).unwrap());
        assert_eq!(fs::read(&restored).unwrap(), b"sentinel");
        cache.store(&key, &input, &root.join("unused.tmp")).unwrap();
        assert!(cache.restore(&key, &restored).unwrap());
        assert_eq!(fs::read(&restored).unwrap(), raw);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn independent_builds_see_objects_published_in_the_shared_cache() {
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root =
            std::env::temp_dir().join(format!("hue-c-shared-cache-{}-{nonce}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let driver = root.join("clang.exe");
        fs::write(&driver, b"fixture driver").unwrap();
        let first = ObjectCache::open(&root, &driver, 2).unwrap();
        let second = ObjectCache::open(&root, &driver, 2).unwrap();
        let left = root.join("left.o");
        let right = root.join("right.o");
        fs::write(&left, b"first object").unwrap();
        fs::write(&right, b"second object").unwrap();
        let left_key = first
            .key(&left, true, true, hue::native::TargetCpu::Baseline)
            .unwrap();
        let right_key = second
            .key(&right, true, true, hue::native::TargetCpu::Baseline)
            .unwrap();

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
    #[cfg(windows)]
    #[test]
    fn ordered_fast_reference_batch_preserves_cap_checks_and_concurrent_readers(){
        let nonce=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root=std::env::temp_dir().join(format!("hue-fast-reference-batch-{}-{nonce}",std::process::id()));
        fs::create_dir(&root).unwrap();let driver=root.join("clang.exe");fs::write(&driver,b"fixture driver").unwrap();
        let cache=ObjectCache::open_shared(&root,&driver,1).unwrap();let peer=ObjectCache::open_shared(&root,&driver,1).unwrap();
        let object=root.join("input.o");let original=b"actual ordinary object bytes";fs::write(&object,original).unwrap();
        let key=cache.key(&object,true,true,hue::native::TargetCpu::Baseline).unwrap();cache.store(&key,&object,&root.join("unused.tmp")).unwrap();
        let fast=|i:usize|format!("{i:064x}");let ref_path=|i|cache.root.join(format!("{}.cref",fast(i)));
        let old_time=SystemTime::UNIX_EPOCH+std::time::Duration::from_secs(946684800);
        // Fill the precise prior cap with real checksum-valid references of
        // the same timestamp. Lexical path is the required eviction tie-break.
        for i in 0..2048{
            let k=fast(i);let mut h=blake3::Hasher::new();h.update(k.as_bytes());h.update(key.as_bytes());
            let mut bytes=Vec::from(h.finalize().as_bytes().as_slice());bytes.extend_from_slice(key.as_bytes());
            fs::write(ref_path(i),bytes).unwrap();OpenOptions::new().write(true).open(ref_path(i)).unwrap().set_times(fs::FileTimes::new().set_modified(old_time)).unwrap();
        }
        // Same bytes skip publication without touching timestamp; bad/missing
        // object keys cannot publish, while corrupt references are repaired.
        let duplicate=fast(100);let first=fast(4096);let second=fast(4097);let bad=fast(4098);let missing="f".repeat(64);
        fs::write(ref_path(200),b"corrupt reference").unwrap();let repair=fast(200);
        let reader=fast(1000);let restored=root.join("reader.o");
        std::thread::scope(|scope|{
            let writer=scope.spawn(||cache.store_fast_batch([(duplicate.as_str(),key.as_str()),(repair.as_str(),key.as_str()),(bad.as_str(),missing.as_str()),(first.as_str(),key.as_str()),(second.as_str(),key.as_str()),(first.as_str(),key.as_str())].into_iter()));
            let observer=scope.spawn(||{for _ in 0..4{assert!(peer.restore_fast(&reader,&restored).unwrap());assert_eq!(fs::read(&restored).unwrap(),original);}});
            writer.join().unwrap().unwrap();observer.join().unwrap();
        });
        assert_eq!(fs::metadata(ref_path(100)).unwrap().modified().unwrap(),old_time);
        assert!(!ref_path(0).exists()&&!ref_path(1).exists()&&ref_path(2).exists());assert!(!ref_path(4098).exists());
        for auth in [&repair,&first,&second]{assert!(cache.restore_fast(auth,&restored).unwrap());assert_eq!(fs::read(&restored).unwrap(),original);}
        let count_refs=||fs::read_dir(&cache.root).unwrap().filter_map(Result::ok).filter(|e|e.path().extension().and_then(|s|s.to_str())==Some("cref")).count();
        assert_eq!(count_refs(),2048);
        // Existing uppercase aliases are valid inventory names. Populate a
        // new batch inventory before replacing through the generated lowercase
        // spelling; the old exact path must not survive as a phantom entry.
        let mixed=fast(0xabcdef);let uppercase=cache.root.join(format!("{}.cref",mixed.to_ascii_uppercase()));
        fs::write(&uppercase,b"corrupt uppercase reference").unwrap();
        let lower=cache.root.join(format!("{mixed}.cref"));assert!(lower.exists(),"fixture requires the ordinary Windows case-insensitive cache directory");
        let third=fast(4099);cache.store_fast_batch([(third.as_str(),key.as_str()),(mixed.as_str(),key.as_str())].into_iter()).unwrap();
        assert!(!ref_path(2).exists()&&!ref_path(3).exists()&&ref_path(4).exists());assert_eq!(count_refs(),2048);
        assert!(cache.restore_fast(&mixed,&restored).unwrap());assert_eq!(fs::read(&restored).unwrap(),original);
        fs::remove_dir_all(root).unwrap();
    }
}
