//! Packed native function stencil cache for trusted disposable build artifacts.
// Upstream Context::compile_with_cache supplies the exact stencil/ISA hash and
// applies current FunctionParameters (including symbol relocation) itself.
use cranelift_codegen::incremental_cache::CacheKvStore;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::SystemTime,
};
const MAGIC: &[u8; 12] = b"HUE-CLIF-v1!";
const MAX_PAYLOAD: usize = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 32_768;
const MAX_ENTRY: usize = 2 * 1024 * 1024;
const MAX_FILE: usize = MAX_PAYLOAD + MAX_ENTRIES * 44 + 128;
type Key = [u8; 32];
#[derive(Clone)]
struct Entry {
    value: Arc<[u8]>,
    age: u64,
}
#[derive(Default)]
struct Pack {
    generation: u64,
    entries: BTreeMap<Key, Entry>,
}
#[derive(Default)]
struct State {
    pack: Pack,
    touched: BTreeSet<Key>,
    added: BTreeSet<Key>,
    added_bytes: usize,
}

fn plain(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("redirected native stencil path"));
        }
    }
    if meta.is_symlink() {
        return Err(io::Error::other("redirected native stencil path"));
    }
    Ok(meta)
}
fn build_id() -> [u8; 32] {
    *blake3::hash(env!("HUE_PROOF_BUILD").as_bytes()).as_bytes()
}
fn read_data(path: &Path) -> io::Result<Vec<u8>> {
    let meta = plain(path)?;
    if !meta.is_file() || meta.len() as u128 > MAX_FILE as u128 {
        return Err(io::Error::other("invalid stencil snapshot"));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(path)?
        .take(MAX_FILE as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FILE {
        return Err(io::Error::other("oversized stencil snapshot"));
    }
    crate::cache_codec::decode(bytes, MAX_FILE)
}
fn take<'a>(cursor: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, b) = cursor.split_at_checked(n)?;
    *cursor = b;
    Some(a)
}
fn decode(mut bytes: &[u8]) -> Option<Pack> {
    if bytes.len() > MAX_FILE
        || take(&mut bytes, 12)? != MAGIC
        || take(&mut bytes, 32)? != build_id()
    {
        return None;
    }
    let checksum = take(&mut bytes, 32)?;
    if blake3::hash(bytes).as_bytes() != checksum {
        return None;
    }
    let generation = u64::from_le_bytes(take(&mut bytes, 8)?.try_into().ok()?);
    let count = u32::from_le_bytes(take(&mut bytes, 4)?.try_into().ok()?) as usize;
    if count > MAX_ENTRIES {
        return None;
    }
    let mut entries = BTreeMap::new();
    let mut total = 0usize;
    for _ in 0..count {
        let key: Key = take(&mut bytes, 32)?.try_into().ok()?;
        let age = u64::from_le_bytes(take(&mut bytes, 8)?.try_into().ok()?);
        let len = u32::from_le_bytes(take(&mut bytes, 4)?.try_into().ok()?) as usize;
        total = total.checked_add(len)?;
        if age > generation || len == 0 || len > MAX_ENTRY || total > MAX_PAYLOAD {
            return None;
        }
        let value = Arc::from(take(&mut bytes, len)?);
        if entries.insert(key, Entry { value, age }).is_some() {
            return None;
        }
    }
    bytes.is_empty().then_some(Pack {
        generation,
        entries,
    })
}
// Read the exact same bounded representation as native restoration, but
// never open the store (which would create a directory and mutable state).
pub(crate) fn audit_artifact(path:&Path)->io::Result<(&'static str,u64,u64)> {
    let bytes=match read_data(path){Ok(v)=>v,Err(e) if e.kind()==io::ErrorKind::NotFound=>return Ok(("vanished",0,0)),Err(_)=>return Ok(("invalid",0,0))};
    let n=bytes.len() as u64;
    if let Some(pack)=decode(&bytes){return Ok(("valid",n,pack.entries.len() as u64));}
    // Distinguish a checksum-valid old compiler build from damaged bytes.
    if bytes.len()>=88 && &bytes[..12]==MAGIC && bytes[12..44]!=build_id() && blake3::hash(&bytes[76..]).as_bytes()==&bytes[44..76]{
        return Ok(("stale",n,0));
    }
    Ok(("invalid",0,0))
}
fn encode(pack: &Pack) -> Vec<u8> {
    // Serialize once, then fill the digest in place. A full cache need not
    // hold another complete payload copy merely to calculate its checksum.
    let size = 88
        + pack
            .entries
            .values()
            .map(|e| 44 + e.value.len())
            .sum::<usize>();
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&build_id());
    out.extend_from_slice(&[0; 32]);
    let start = out.len();
    out.extend_from_slice(&pack.generation.to_le_bytes());
    out.extend_from_slice(&(pack.entries.len() as u32).to_le_bytes());
    for (key, e) in &pack.entries {
        out.extend_from_slice(key);
        out.extend_from_slice(&e.age.to_le_bytes());
        out.extend_from_slice(&(e.value.len() as u32).to_le_bytes());
        out.extend_from_slice(&e.value);
    }
    let digest = *blake3::hash(&out[start..]).as_bytes();
    out[start - 32..start].copy_from_slice(&digest);
    out
}
#[cfg(test)]
fn prune(pack:&mut Pack){prune_with_budget(pack,MAX_FILE);}
fn prune_with_budget(pack: &mut Pack,budget:usize) {
    let mut order = pack
        .entries
        .iter()
        .map(|(k, v)| (v.age, *k, v.value.len()))
        .collect::<Vec<_>>();
    order.sort_unstable();
    let mut total = order.iter().map(|v| v.2).sum::<usize>();
    for (_, key, size) in order {
        if pack.entries.len() <= MAX_ENTRIES && total <= MAX_PAYLOAD && 88usize.saturating_add(total).saturating_add(pack.entries.len().saturating_mul(44))<=budget {
            break;
        }
        pack.entries.remove(&key);
        total -= size;
    }
}
pub(super) struct Store {
    root: PathBuf,
    budget:usize,
    state: Mutex<State>,
    hits: AtomicUsize,
    misses: AtomicUsize,
}
impl Store {
    pub(super) fn open(cache: &Path) -> io::Result<Self> {
        let root = cache.join("cranelift-stencils-v1");
        fs::create_dir_all(&root)?;
        if !plain(&root)?.is_dir() {
            return Err(io::Error::other("invalid stencil cache directory"));
        }
        let budget=crate::cache_limits::limit(MAX_FILE as u64) as usize;
        if budget<88{return Err(io::Error::other("stencil publication budget too small"));}
        let mut pack = read_data(&root.join("stencils.pack"))
            .ok()
            .and_then(|b| decode(&b))
            .unwrap_or_default();
        prune_with_budget(&mut pack,budget);
        Ok(Self {
            root,
            budget,
            state: Mutex::new(State {
                pack,
                ..Default::default()
            }),
            hits: AtomicUsize::new(0),
            misses: AtomicUsize::new(0),
        })
    }
    pub(super) fn adapter(&self) -> Adapter<'_> {
        Adapter(self)
    }
    pub(super) fn record_result(&self, hit: bool) {
        (if hit { &self.hits } else { &self.misses }).fetch_add(1, Ordering::Relaxed);
    }
    pub(super) fn stats(&self) -> (usize, usize) {
        (
            self.hits.load(Ordering::Relaxed),
            self.misses.load(Ordering::Relaxed),
        )
    }

    // No writes on a complete hit; on a miss one exclusive merge and atomic
    // pack replacement. Lost concurrent opportunistic publications are safe.
    pub(super) fn publish(&self) -> io::Result<()> {
        let state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("stencil cache poisoned"))?;
        if state.added.is_empty() {
            return Ok(());
        }
        let lockpath = self.root.join("lock");
        let lock = match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&lockpath)
        {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if !plain(&lockpath)?.is_file() {
                    return Err(io::Error::other("invalid stencil cache lock"));
                }
                OpenOptions::new().read(true).write(true).open(&lockpath)?
            }
            Err(e) => return Err(e),
        };
        lock.try_lock()
            .map_err(|_| io::Error::other("stencil cache busy"))?;
        // Exclusive publisher owns all prior compiler staging filenames.
        // Similar names and non-regular files are never touched.
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let recognized=name.to_str().is_some_and(|n|{
                let parts=n.split('.').collect::<Vec<_>>();
                matches!(parts.as_slice(),["stencils",pid,nonce,"tmp"]
                    if !pid.is_empty()&&!nonce.is_empty()&&pid.bytes().all(|v|v.is_ascii_digit())&&nonce.bytes().all(|v|v.is_ascii_digit()))
            });
            if recognized && plain(&entry.path()).is_ok_and(|m| m.is_file()) {
                fs::remove_file(entry.path())?;
            }
        }
        let path = self.root.join("stencils.pack");
        let mut pack = match plain(&path) {
            Ok(meta) if meta.is_file() => read_data(&path)
                .ok()
                .and_then(|b| decode(&b))
                .unwrap_or_default(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Pack::default(),
            _ => return Err(io::Error::other("invalid stencil snapshot destination")),
        };
        pack.generation = pack.generation.saturating_add(1);
        for key in &state.added {
            if let Some(entry) = state.pack.entries.get(key) {
                pack.entries.insert(*key, entry.clone());
            }
        }
        for key in &state.touched {
            if let Some(entry) = pack.entries.get_mut(key) {
                entry.age = pack.generation;
            }
        }
        prune_with_budget(&mut pack,self.budget);
        let nonce = SystemTime::UNIX_EPOCH
            .elapsed()
            .unwrap_or_default()
            .as_nanos();
        let staging = self
            .root
            .join(format!("stencils.{}.{nonce}.tmp", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)?;
        let raw = encode(&pack);
        let packed = crate::cache_codec::encode(&raw);
        let result = file
            .write_all(&packed)
            .and_then(|()| file.sync_all());
        drop(file);
        let result = result.and_then(|()| fs::rename(&staging, &path));
        if result.is_err() {
            let _ = fs::remove_file(&staging);
        }
        result
    }
}
pub(super) struct Adapter<'a>(&'a Store);
impl CacheKvStore for Adapter<'_> {
    fn get(&self, key: &[u8]) -> Option<Cow<'_, [u8]>> {
        let key: Key = key.try_into().ok()?;
        let mut state = self.0.state.lock().ok()?;
        let result = state.pack.entries.get(&key)?.value.to_vec();
        state.touched.insert(key);
        Some(Cow::Owned(result))
    }
    fn insert(&mut self, key: &[u8], value: Vec<u8>) {
        let Ok(key): Result<Key, _> = key.try_into() else {
            return;
        };
        if value.is_empty() || value.len() > MAX_ENTRY {
            return;
        }
        let Ok(mut state) = self.0.state.lock() else {
            return;
        };
        if state
            .pack
            .entries
            .get(&key)
            .is_some_and(|e| e.value.as_ref() == value.as_slice())
        {
            return;
        }
        let already_added = state.added.contains(&key);
        let prior = if already_added {
            state.pack.entries.get(&key).map_or(0, |e| e.value.len())
        } else {
            0
        };
        let total = state
            .added_bytes
            .saturating_sub(prior)
            .saturating_add(value.len());
        if total > MAX_PAYLOAD || (!already_added && state.added.len() >= MAX_ENTRIES) {
            return;
        }
        state.added_bytes = total;
        let age = state.pack.generation;
        state.pack.entries.insert(
            key,
            Entry {
                value: Arc::from(value),
                age,
            },
        );
        state.added.insert(key);
        state.touched.insert(key);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn root() -> PathBuf {
        std::env::temp_dir().join(format!(
            "hue-stencil-{}-{}",
            std::process::id(),
            SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ))
    }
    #[test]
    fn packed_stencil_cache_merges_and_repairs() {
        let root = root();
        let key1 = [1; 32];
        let key2 = [2; 32];
        let key3 = [3; 32];
        let a = Store::open(&root).unwrap();
        let b = Store::open(&root).unwrap();
        a.adapter().insert(&key1, vec![7, 8, 9]);
        b.adapter().insert(&key2, vec![4, 5]);
        a.publish().unwrap();
        b.publish().unwrap();
        let c = Store::open(&root).unwrap();
        assert_eq!(c.adapter().get(&key1).unwrap().as_ref(), [7, 8, 9]);
        assert_eq!(c.adapter().get(&key2).unwrap().as_ref(), [4, 5]);
        let file = c.root.join("stencils.pack");
        let before = fs::read(&file).unwrap();
        c.publish().unwrap();
        assert_eq!(fs::read(&file).unwrap(), before);
        // Replacing an existing key is allowed when upstream rejected its blob.
        c.adapter().insert(&key1, vec![1, 2]);
        c.publish().unwrap();
        let d = Store::open(&root).unwrap();
        assert_eq!(d.adapter().get(&key1).unwrap().as_ref(), [1, 2]);
        let stage = d.root.join("stencils.1.2.tmp");
        let unrelated = d.root.join("unrelated.tmp");
        fs::write(&stage, b"stale compiler stage").unwrap();
        fs::write(&unrelated, b"keep").unwrap();
        let mut corrupt = fs::read(&file).unwrap();
        *corrupt.last_mut().unwrap() ^= 0xff;
        fs::write(&file, corrupt).unwrap();
        let e = Store::open(&root).unwrap();
        assert!(e.adapter().get(&key1).is_none());
        e.adapter().insert(&key3, vec![6]);
        e.publish().unwrap();
        assert!(!stage.exists());
        assert_eq!(fs::read(unrelated).unwrap(), b"keep");
        assert_eq!(
            Store::open(&root)
                .unwrap()
                .adapter()
                .get(&key3)
                .unwrap()
                .as_ref(),
            [6]
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn snapshot_validates_sizes_and_eviction() {
        let mut pack = Pack {
            generation: 3,
            ..Default::default()
        };
        for i in 0..20u8 {
            let key = [i; 32];
            pack.entries.insert(
                key,
                Entry {
                    value: Arc::from(vec![i; MAX_ENTRY]),
                    age: i as u64 % 4,
                },
            );
        }
        prune(&mut pack);
        let total = pack.entries.values().map(|v| v.value.len()).sum::<usize>();
        assert!(total <= MAX_PAYLOAD);
        assert_eq!(pack.entries.len(), 16);
        let combined = encode(&pack);
        let decoded = decode(&combined).unwrap();
        assert_eq!(decoded.entries.len(), pack.entries.len());
        let mut invalid = combined;
        invalid[12] ^= 1;
        assert!(decode(&invalid).is_none());
    }
}
