use super::{
    FunctionProof, HeapConfiguration, LiftedRequirement, MAX_INFERRED_REQUIREMENTS, Settings,
};
use crate::{
    diag::{Sources, Span},
    inference::{self, Requirement, RequirementGap, ReturnFacts, ScalarFacts},
    ir::{Expr, ExprKind as E, Function, ReadFootprint, Signature, Type, WriteFootprint},
    resolve::Project,
    summaries::FunctionSummary,
    verify::{Proven, ProvenBranch, ReachedCall, Report},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, Metadata, OpenOptions, TryLockError},
    hash::{Hash, Hasher},
    io::{self, Read, Write as _},
    path::{Path, PathBuf},
};

mod relative;
mod standard;
use super::LibraryLayout;
use relative::Relative;

const SCHEMA: &str = "hue-proof-cache-v4";
const RAW_SHA_SCHEMA: &str = "hue-proof-cache-v3";
const PREVIOUS_SCHEMA: &str = "hue-proof-cache-v2";
const LEGACY_SCHEMA: &str = "hue-proof-cache-v1";
const BUILD: &str = env!("HUE_PROOF_BUILD");
pub const DEFAULT_PROOF_CACHE_BYTES: usize = 16 * 1024 * 1024;
const LOCK_MARKER: &[u8] = b"Hue proof cache lock v1\n";
const SNAPSHOT_PREFIX: &[u8] = b"{\"schema\":\"hue-proof-cache-v4\",";
const RAW_SHA_PREFIX: &[u8] = b"{\"schema\":\"hue-proof-cache-v3\",";
const PREVIOUS_PREFIX: &[u8] = b"{\"schema\":\"hue-proof-cache-v2\",";
const LEGACY_PREFIX: &[u8] = b"{\"schema\":\"hue-proof-cache-v1\",";

#[derive(Deserialize, PartialEq, Serialize)]
struct Entry {
    fingerprint: String,
    proof: StoredProof,
}

struct CacheFile {
    schema: String,
    build: String,
    entries: BTreeMap<usize, Entry>,
}

#[derive(Deserialize)]
struct RawCacheFile<'a> {
    schema: String,
    build: String,
    checksum: String,
    #[serde(borrow)]
    entries: &'a serde_json::value::RawValue,
}

#[derive(Serialize)]
struct CacheHeader<'a> {
    schema: &'static str,
    build: &'static str,
    checksum: &'a str,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct PersistentCacheStats {
    pub status: &'static str,
    pub hits: usize,
    pub misses: usize,
    pub stored: usize,
    pub write_failed: bool,
    pub budget_bytes: usize,
    pub bytes_before: u64,
    pub bytes_after: u64,
    /// Logical decoded snapshot bytes; budgets apply to these, not compressed storage.
    pub decoded_bytes_before: u64,
    pub decoded_bytes_after: u64,
    pub retained: usize,
    pub skipped_for_budget: usize,
    /// Tiny independently re-verified bodies intentionally not persisted
    /// by the automatic shared-cache policy. These are not cache hits.
    pub skipped_cheap: usize,
    /// Shared snapshot entries already validated and reused without re-encoding.
    pub reused_without_reencode: usize,
    /// Maximum concurrent fingerprint workers used in a verification layer.
    pub fingerprint_workers: usize,
    /// Time spent reading the snapshot at open, including exact validation.
    pub snapshot_read_ms: f64,
    pub snapshot_envelope_ms: f64,
    pub snapshot_checksum_ms: f64,
    pub snapshot_entries_ms: f64,
    pub snapshot_merge_read_ms: f64,
    /// Exact committed snapshot matched the already validated reader snapshot.
    pub snapshot_merge_reused: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ProofCacheInventory {
    pub status: &'static str,
    pub bytes: u64,
    pub decoded_bytes: u64,
    pub entries: usize,
}

pub(super) struct DiskCache {
    path: PathBuf,
    previous: BTreeMap<usize, Entry>,
    entries: Vec<u8>,
    entry_limit: usize,
    entry_count: usize,
    last_id: Option<usize>,
    pub stats: PersistentCacheStats,
    lock: Option<CacheLock>,
    changed: bool,
    shared: bool,
    shared_ready: bool,
    shared_entries: BTreeMap<usize, Entry>,
    restored: BTreeSet<usize>,
    reused_current: BTreeSet<usize>,
    decode_jobs: usize,
    initial_snapshot_digest: Option<[u8; 32]>,
}

impl DiskCache {
    pub fn available(&self) -> bool {
        (self.lock.is_some() || self.shared_ready) && self.entry_limit > 1
    }

    #[cfg(test)]
    pub fn open_with_budget(path: &Path, budget_bytes: usize) -> Self {
        Self::open_with_budget_jobs(path, budget_bytes, 1)
    }
    pub fn open_with_budget_jobs(path: &Path, budget_bytes: usize, jobs: usize) -> Self {
        let budget_bytes = budget_bytes.min(DEFAULT_PROOF_CACHE_BYTES);
        let mut cache = Self {
            path: path.to_owned(),
            previous: BTreeMap::new(),
            entries: vec![b'{'],
            // Reserve room for the envelope and the entries object's closing brace.
            entry_limit: budget_bytes.saturating_sub(cache_header(&"0".repeat(64)).len() + 2),
            entry_count: 0,
            last_id: None,
            stats: PersistentCacheStats {
                status: "cold",
                budget_bytes,
                ..Default::default()
            },
            lock: None,
            changed: false,
            shared: false,
            shared_ready: false,
            shared_entries: BTreeMap::new(),
            restored: BTreeSet::new(),
            reused_current: BTreeSet::new(),
            decode_jobs: jobs.max(1),
            initial_snapshot_digest: None,
        };
        let result = CachePaths::for_snapshot(path).and_then(|paths| paths.lock(path, true));
        let lock = match result {
            Ok(lock) => lock,
            Err(error) => {
                cache.stats.status = match error.kind() {
                    io::ErrorKind::WouldBlock => "busy",
                    io::ErrorKind::InvalidInput => "invalid",
                    _ => "unreadable",
                };
                return cache;
            }
        };
        let snapshot_start = std::time::Instant::now();
        let mut snapshot_timing = SnapshotTiming::default();
        let snapshot = read_snapshot_timed(path, &mut snapshot_timing, jobs);
        cache.stats.snapshot_read_ms = snapshot_start.elapsed().as_secs_f64() * 1000.0;
        cache.stats.snapshot_envelope_ms = snapshot_timing.envelope_ms;
        cache.stats.snapshot_checksum_ms = snapshot_timing.checksum_ms;
        cache.stats.snapshot_entries_ms = snapshot_timing.entries_ms;
        let (inventory, file) = match snapshot {
            Ok(snapshot) => snapshot,
            Err(error) => {
                cache.stats.status = if error.kind() == io::ErrorKind::InvalidInput {
                    "invalid"
                } else {
                    "unreadable"
                };
                return cache;
            }
        };
        cache.stats.bytes_before = inventory.bytes;
        cache.stats.bytes_after = inventory.bytes;
        cache.stats.decoded_bytes_before = inventory.decoded_bytes;
        cache.stats.decoded_bytes_after = inventory.decoded_bytes;
        cache.stats.retained = inventory.entries;
        match inventory.status {
            "missing" => {}
            "loaded" => {
                cache.stats.status = "loaded";
                cache.initial_snapshot_digest = snapshot_timing.digest;
                cache.previous = file.expect("loaded snapshot").entries;
            }
            "verifier_changed" => {
                cache.stats.status = "verifier_changed";
                cache.changed = true;
            }
            _ => {
                cache.stats.status = "invalid";
                return cache;
            }
        }
        if lock.clear_staging().is_err() {
            cache.stats.write_failed = true;
        } else {
            cache.lock = Some(lock);
        }
        cache
    }

    /// A shared cache retains distinct fingerprints across projects and edits.
    /// The full fingerprint is always checked, even on a truncated-key collision.
    #[cfg(test)]
    pub fn open_shared(path: &Path, budget: usize) -> Self {
        Self::open_shared_jobs(path, budget, 1)
    }
    pub fn open_shared_jobs(path: &Path, budget: usize, jobs: usize) -> Self {
        let mut disk = Self::open_with_budget_jobs(path, budget, jobs);
        disk.shared = true;
        // Shared workers need not hold a single lock during verification.
        // Reopen the latest snapshot and merge at publication instead.
        disk.shared_ready = disk.lock.take().is_some();
        disk
    }

    fn key(&self, id: usize, fingerprint: &str) -> usize {
        if self.shared {
            u64::from_str_radix(&fingerprint[..16], 16).expect("hex fingerprint") as usize
        } else {
            id
        }
    }

    pub fn lookup(
        &mut self,
        id: usize,
        key: &Fingerprint<'_>,
        function: &Function,
        sources: &Sources,
        can_infer: bool,
    ) -> Result<FunctionProof, &'static str> {
        let fingerprint = key.digest.as_str();
        let disk_key = self.key(id, fingerprint);
        let read = |digest: &str, relocation: Option<Relative>| {
            let disk_key = self.key(id, digest);
            match self.previous.get(&disk_key) {
                Some(entry) if entry.fingerprint != digest => Err("persistent_key_changed"),
                Some(entry) => entry
                    .proof
                    .decode(function, sources, can_infer, key.library, relocation)
                    .ok_or("persistent_invalid_entry"),
                None => Err("persistent_entry_missing"),
            }
        };
        let mut proof = read(fingerprint, key.relative);
        let mut restored_key = disk_key;
        if proof.is_err()
            && !self.previous.is_empty()
            && let Some(absolute) = key.absolute_digest(function)
        {
            proof = read(&absolute, None);
            restored_key = self.key(id, &absolute);
        }
        if proof.is_ok() {
            self.stats.hits += 1;
            if self.shared {
                self.restored.insert(restored_key);
            }
        } else {
            self.stats.misses += 1;
        }
        proof
    }

    pub fn store(
        &mut self,
        id: usize,
        key: Fingerprint<'_>,
        function: &Function,
        report: &Report,
        requirements: &[LiftedRequirement],
    ) {
        if self.lock.is_none() && !self.shared_ready {
            return;
        }
        // A decoded disk hit is already represented in the snapshot. The
        // caller has independently completed current policy/eligibility checks.
        // Preserve the original payload (including localized std coordinates)
        // and only move it into the priority publication set if a write is needed.
        let disk_key = self.key(id, &key.digest);
        if self.shared
            && self.restored.contains(&disk_key)
            && self
                .previous
                .get(&disk_key)
                .is_some_and(|e| e.fingerprint == key.digest)
        {
            if self.reused_current.insert(disk_key) {
                self.stats.reused_without_reencode += 1;
            }
            return;
        }
        let Some(mut proof) = StoredProof::encode(function, report, requirements) else {
            return;
        };
        if let Some(layout) = key.library
            && proof.localize(layout).is_none()
        {
            return;
        }
        let fingerprint = if let Some(relative) = key.relative {
            if relative.localize(&mut proof).is_some() {
                key.digest
            } else if let Some(absolute) = key.absolute_digest(function) {
                absolute
            } else {
                return;
            }
        } else {
            key.digest
        };
        let key = self.key(id, &fingerprint);
        let entry = Entry { fingerprint, proof };
        if self.shared {
            self.shared_entries.insert(key, entry);
        } else {
            self.append_entry(key, entry);
        }
    }

    fn append_entry(&mut self, id: usize, entry: Entry) {
        debug_assert!(self.last_id.is_none_or(|last| last < id));
        self.last_id = Some(id);
        if self.encode_entry(id, &entry) {
            self.changed |= self.previous.remove(&id).as_ref() != Some(&entry);
        }
    }

    fn encode_entry(&mut self, id: usize, entry: &Entry) -> bool {
        let start = self.entries.len();
        let mut output = BoundedEntries {
            bytes: &mut self.entries,
            limit: self.entry_limit,
        };
        let delimiter = if self.entry_count == 0 { "" } else { "," };
        if write!(output, "{delimiter}\"{id}\":").is_err()
            || serde_json::to_writer(&mut output, entry).is_err()
        {
            self.entries.truncate(start);
            self.stats.skipped_for_budget += 1;
            return false;
        }
        self.entry_count += 1;
        true
    }

    // A reader has no publication duty when every candidate already
    // matched at open. In particular, don't undo a concurrent prune.
    fn unchanged_shared(&self) -> bool {
        !self.changed
            && self.stats.decoded_bytes_before <= self.stats.budget_bytes as u64
            && self
                .shared_entries
                .iter()
                .all(|(id, entry)| self.previous.get(id) == Some(entry))
    }

    fn merge_shared(&mut self) {
        // Select this run first. Encode once against the actual byte limit,
        // including the opening brace and only the commas we really need.
        let mut ranges = BTreeMap::new();
        for (id, entry) in std::mem::take(&mut self.shared_entries) {
            let start = self.entries.len() + usize::from(self.entry_count != 0);
            if self.encode_entry(id, &entry) {
                self.changed |= self.previous.remove(&id).as_ref() != Some(&entry);
                ranges.insert(id, start..self.entries.len());
            }
        }
        if self.previous.is_empty() {
            return;
        }
        for (id, entry) in std::mem::take(&mut self.previous) {
            let start = self.entries.len() + usize::from(self.entry_count != 0);
            if self.encode_entry(id, &entry) {
                ranges.insert(id, start..self.entries.len());
            } else {
                self.changed = true;
            }
        }
        // The checksum covers numeric key order, independent of admission
        // priority. Copy encoded slices only if the two sorted runs overlap.
        if !ranges.values().map(|r| r.start).is_sorted() {
            let mut sorted = Vec::with_capacity(self.entries.len());
            sorted.push(b'{');
            for range in ranges.into_values() {
                if sorted.len() > 1 {
                    sorted.push(b',');
                }
                sorted.extend_from_slice(&self.entries[range]);
            }
            self.entries = sorted;
        }
    }

    pub fn finish(mut self) -> PersistentCacheStats {
        if self.shared_ready {
            if self.unchanged_shared() {
                return self.stats;
            }
            // Keep this run's validated reused entries in priority order,
            // without encoding or cloning them on the read-only path.
            for id in std::mem::take(&mut self.reused_current) {
                if let Some(entry) = self.previous.remove(&id) {
                    self.shared_entries.entry(id).or_insert(entry);
                }
            }
            // Preserve the decoded read snapshot until we compare actual
            // committed bytes under the writer lock. If anything changed,
            // drop it before decoding the latest entries as previously.
            let latest = CachePaths::for_snapshot(&self.path)
                .and_then(|paths| paths.lock(&self.path, true))
                .and_then(|lock| {
                    let merge_start = std::time::Instant::now();
                    let raw = read_snapshot_bytes(&self.path)?;
                    let reusable = self.initial_snapshot_digest.is_some_and(|expected| {
                        raw.as_ref().and_then(|r| r.bytes.as_deref())
                            .is_some_and(|b| blake3::hash(b).as_bytes() == &expected)
                    });
                    let (inventory, file) = if reusable {
                        (ProofCacheInventory {
                            status: "loaded",
                            bytes: raw.as_ref().unwrap().length,
                            decoded_bytes: self.stats.decoded_bytes_before,
                            entries: self.stats.retained,
                        }, None)
                    } else {
                        self.previous.clear();
                        decode_snapshot_inventory(raw, &mut SnapshotTiming::default(), self.decode_jobs)
                    };
                    self.stats.snapshot_merge_read_ms = merge_start.elapsed().as_secs_f64() * 1000.0;
                    if !matches!(inventory.status, "missing" | "loaded" | "verifier_changed") {
                        return Err(io::Error::other("unrecognized shared proof cache"));
                    }
                    lock.clear_staging()?;
                    Ok((lock, inventory, file, reusable))
                });
            let Ok((lock, inventory, file, reusable)) = latest else {
                self.stats.write_failed = true;
                return self.stats;
            };
            self.lock = Some(lock);
            self.stats.bytes_after = inventory.bytes;
            self.stats.decoded_bytes_after = inventory.decoded_bytes;
            self.stats.retained = inventory.entries;
            self.changed = inventory.status == "verifier_changed";
            self.stats.snapshot_merge_reused = reusable;
            if !reusable {
                self.previous = if inventory.status == "loaded" {
                    file.expect("loaded snapshot").entries
                } else {
                    BTreeMap::new()
                };
            }

            self.merge_shared();
        }
        let Some(lock) = &self.lock else {
            return self.stats;
        };
        if !self.changed
            && self.previous.is_empty()
            && self.stats.decoded_bytes_after <= self.stats.budget_bytes as u64
        {
            return self.stats;
        }
        let result = if self.entry_count == 0 {
            remove_regular_file(&self.path).map(|()| (0,0))
        } else {
            self.entries.push(b'}');
            lock.publish(&self.path, &self.entries, self.shared)
        };
        match result {
            Ok((bytes, decoded_bytes)) => {
                self.stats.bytes_after = bytes;
                self.stats.decoded_bytes_after = decoded_bytes;
                self.stats.stored = self.entry_count;
                self.stats.retained = self.entry_count;
            }
            Err(_) => self.stats.write_failed = true,
        }
        self.stats
    }
}

struct BoundedEntries<'a> {
    bytes: &'a mut Vec<u8>,
    limit: usize,
}

impl io::Write for BoundedEntries<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(io::Error::other("proof cache budget reached"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn checksum(entries: &BTreeMap<usize, Entry>) -> String {
    let mut writer = io::BufWriter::new(CacheDigestWriter(Sha256::new()));
    serde_json::to_writer(&mut writer, entries).expect("hash cache entries");
    writer.flush().expect("flush cache digest");
    let (writer, _) = writer.into_parts();
    format!("{:x}", writer.0.finalize())
}

fn cache_header(checksum: &str) -> Vec<u8> {
    let mut header = serde_json::to_vec(&CacheHeader {
        schema: SCHEMA,
        build: BUILD,
        checksum,
    })
    .expect("encode cache header");
    header.pop();
    header.extend_from_slice(b",\"entries\":");
    header
}

// Preserve every entry occurrence, including duplicate keys. A BTreeMap
// of RawValue would discard an earlier malformed duplicate before the
// typed parser could reject it. Re-wrap complete entry values in a JSON
// object per chunk so serde sees the same nesting and Entry schema.
struct RawEntries<'a>(Vec<(usize, &'a serde_json::value::RawValue)>);
impl<'de> Deserialize<'de> for RawEntries<'de> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = RawEntries<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a proof entry object")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut map: M,
            ) -> Result<Self::Value, M::Error> {
                let mut out = Vec::new();
                while let Some(item) =
                    map.next_entry::<usize, &'de serde_json::value::RawValue>()?
                {
                    out.push(item);
                }
                Ok(RawEntries(out))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}
fn decode_entries_parallel(payload: &str, jobs: usize) -> Option<BTreeMap<usize, Entry>> {
    use std::fmt::Write as _;
    let entries = serde_json::from_str::<RawEntries<'_>>(payload).ok()?.0;
    if entries.is_empty() {
        return Some(BTreeMap::new());
    }
    let workers = jobs
        .min(8)
        .min(std::thread::available_parallelism().map_or(1, usize::from))
        .min(entries.len().div_ceil(256))
        .max(1);
    let chunk = entries.len().div_ceil(workers);
    let decode = |slice: &[(usize, &serde_json::value::RawValue)]| {
        let mut text =
            String::with_capacity(slice.iter().map(|(_, v)| v.get().len() + 24).sum::<usize>() + 2);
        text.push('{');
        for (i, (id, value)) in slice.iter().enumerate() {
            if i > 0 {
                text.push(',');
            }
            write!(&mut text, "\"{id}\":").ok()?;
            text.push_str(value.get());
        }
        text.push('}');
        serde_json::from_str::<BTreeMap<usize, Entry>>(&text).ok()
    };
    if workers <= 1 {
        return decode(&entries);
    }
    std::thread::scope(|scope| {
        let decode = &decode;
        let threads = entries
            .chunks(chunk)
            .map(|slice| scope.spawn(move || decode(slice)))
            .collect::<Vec<_>>();
        let mut out = BTreeMap::new();
        for thread in threads {
            out.extend(thread.join().ok()??);
        }
        Some(out)
    })
}

#[derive(Default)]
struct SnapshotTiming {
    envelope_ms: f64,
    checksum_ms: f64,
    entries_ms: f64,
    digest: Option<[u8; 32]>,
}
fn decode_snapshot(bytes: &[u8], timing: &mut SnapshotTiming, jobs: usize) -> Option<CacheFile> {
    let start = std::time::Instant::now();
    let raw = serde_json::from_slice::<RawCacheFile<'_>>(bytes);
    timing.envelope_ms = start.elapsed().as_secs_f64() * 1000.0;
    let raw = raw.ok()?;
    if !matches!(
        raw.schema.as_str(),
        SCHEMA | RAW_SHA_SCHEMA | PREVIOUS_SCHEMA | LEGACY_SCHEMA
    ) {
        return None;
    }
    // v4 and v3 check the exact JSON payload bytes written by CacheLock::publish.
    // v4 uses the same full 256-bit BLAKE3 digest as other build-cache artifacts;
    // v3 retains SHA-256. Older schemas hash the re-encoded normalized map.
    let payload = raw.entries.get().as_bytes();
    let start = std::time::Instant::now();
    let raw_checksum = match raw.schema.as_str() {
        SCHEMA => Some(blake3::hash(payload).to_hex().to_string()),
        RAW_SHA_SCHEMA => Some(format!("{:x}", Sha256::digest(payload))),
        _ => None,
    };
    timing.checksum_ms = start.elapsed().as_secs_f64() * 1000.0;
    if raw_checksum
        .as_ref()
        .is_some_and(|digest| digest != &raw.checksum)
    {
        return None;
    }
    let start = std::time::Instant::now();
    let entries = if raw.schema == SCHEMA && jobs > 1 && payload.len() >= 512 * 1024 {
        decode_entries_parallel(raw.entries.get(), jobs)
    } else {
        serde_json::from_str::<BTreeMap<usize, Entry>>(raw.entries.get()).ok()
    };
    timing.entries_ms = start.elapsed().as_secs_f64() * 1000.0;
    let entries = entries?;
    if raw_checksum.is_none() && raw.checksum != checksum(&entries) {
        return None;
    }
    Some(CacheFile {
        schema: raw.schema,
        build: raw.build,
        entries,
    })
}

fn read_snapshot(path: &Path) -> io::Result<(ProofCacheInventory, Option<CacheFile>)> {
    read_snapshot_timed(path, &mut SnapshotTiming::default(), 1)
}
struct SnapshotBytes {
    length: u64,
    bytes: Option<Vec<u8>>,
}

fn read_snapshot_bytes(path: &Path) -> io::Result<Option<SnapshotBytes>> {
    let Some(metadata) = regular_metadata(path)? else { return Ok(None); };
    let length = metadata.len();
    let mut raw = SnapshotBytes { length, bytes: None };
    if length <= DEFAULT_PROOF_CACHE_BYTES as u64 {
        let mut bytes = Vec::new();
        File::open(path)?.take((DEFAULT_PROOF_CACHE_BYTES + 1) as u64).read_to_end(&mut bytes)?;
        if bytes.len() <= DEFAULT_PROOF_CACHE_BYTES {
            raw.bytes = Some(bytes);
        }
    }
    Ok(Some(raw))
}

fn decode_snapshot_inventory(
    raw: Option<SnapshotBytes>, timing: &mut SnapshotTiming, jobs: usize,
) -> (ProofCacheInventory, Option<CacheFile>) {
    let Some(raw) = raw else { return (missing_inventory(), None); };
    let physical_digest = raw.bytes.as_deref().map(|b| *blake3::hash(b).as_bytes());
    let decoded = raw.bytes.and_then(|b| crate::cache_codec::decode(b, DEFAULT_PROOF_CACHE_BYTES).ok());
    let decoded_bytes = decoded.as_ref().map_or(0, |b| b.len() as u64);
    let file = decoded.as_deref().and_then(|bytes| decode_snapshot(bytes, timing, jobs));
    let status = match &file {
        Some(file) if file.schema == SCHEMA && file.build == BUILD => "loaded",
        Some(_) => "verifier_changed",
        None => "invalid",
    };
    // Hash every byte, not just the stored checksum header. Reuse is only
    // possible after full original checksum/schema/entry validation.
    if status == "loaded" {
        timing.digest = physical_digest;
    }
    let inventory = ProofCacheInventory {
        status,
        bytes: raw.length,
        decoded_bytes,
        entries: file.as_ref().map_or(0, |file| file.entries.len()),
    };
    (inventory, file)
}

fn read_snapshot_timed(
    path: &Path, timing: &mut SnapshotTiming, jobs: usize,
) -> io::Result<(ProofCacheInventory, Option<CacheFile>)> {
    Ok(decode_snapshot_inventory(read_snapshot_bytes(path)?, timing, jobs))
}

fn missing_inventory() -> ProofCacheInventory {
    ProofCacheInventory {
        status: "missing",
        bytes: 0,
        decoded_bytes: 0,
        entries: 0,
    }
}

pub fn inspect_proof_cache(path: &Path) -> io::Result<ProofCacheInventory> {
    read_snapshot(path).map(|(inventory, _)| inventory)
}

pub fn prune_proof_cache(path: &Path) -> io::Result<ProofCacheInventory> {
    let paths = CachePaths::for_snapshot(path)?;
    if regular_metadata(path)?.is_none() && regular_metadata(&paths.lock)?.is_none() {
        return Ok(missing_inventory());
    }
    let lock = paths.lock(path, false)?;
    let inventory = inspect_proof_cache(path)?;
    if inventory.status == "invalid" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unrecognized proof cache",
        ));
    }
    lock.clear_staging()?;
    remove_regular_file(path)?;
    Ok(missing_inventory())
}

fn regular_metadata(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if is_regular_file(&metadata) => Ok(Some(metadata)),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "proof cache paths must refer to regular files",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_regular_file(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    metadata.is_file()
}

fn remove_regular_file(path: &Path) -> io::Result<()> {
    if regular_metadata(path)?.is_some() {
        fs::remove_file(path)?;
    }
    Ok(())
}

struct CachePaths {
    lock: PathBuf,
    staging: PathBuf,
}

impl CachePaths {
    fn for_snapshot(path: &Path) -> io::Result<Self> {
        let name = path.file_name().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "proof cache needs a file name")
        })?;
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        #[cfg(windows)]
        let name = {
            let canonical = fs::canonicalize(path).ok();
            canonical
                .as_deref()
                .and_then(Path::file_name)
                .unwrap_or(name)
                .to_string_lossy()
                .trim_end_matches([' ', '.'])
                .to_uppercase()
        };
        #[cfg(windows)]
        let identity = name.as_bytes();
        #[cfg(not(windows))]
        let identity = name.as_encoded_bytes();
        let key = format!("{:x}", Sha256::digest(identity));
        Ok(Self {
            lock: parent.join(format!(".hue-proof-{key}.lock")),
            staging: parent.join(format!(".hue-proof-{key}.tmp")),
        })
    }

    fn lock(self, snapshot: &Path, create_parent: bool) -> io::Result<CacheLock> {
        regular_metadata(snapshot)?;
        if create_parent && let Some(parent) = self.lock.parent() {
            fs::create_dir_all(parent)?;
        }
        regular_metadata(&self.lock)?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&self.lock)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(io::ErrorKind::WouldBlock.into()),
            Err(TryLockError::Error(error)) => return Err(error),
        }
        let mut marker = Vec::new();
        (&file)
            .take((LOCK_MARKER.len() + 1) as u64)
            .read_to_end(&mut marker)?;
        if marker != LOCK_MARKER {
            // Initialize a new marker or finish an interrupted initialization only
            // when there is no staging file to claim ownership of.
            if !LOCK_MARKER.starts_with(&marker) || regular_metadata(&self.staging)?.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unrecognized proof cache lock",
                ));
            }
            file.write_all(&LOCK_MARKER[marker.len()..])?;
            file.sync_all()?;
        }
        Ok(CacheLock {
            _file: file,
            staging: self.staging,
        })
    }
}

struct CacheLock {
    _file: File,
    staging: PathBuf,
}

impl CacheLock {
    fn clear_staging(&self) -> io::Result<()> {
        if regular_metadata(&self.staging)?.is_some() {
            let mut prefix = Vec::new();
            File::open(&self.staging)?
                .take(SNAPSHOT_PREFIX.len() as u64)
                .read_to_end(&mut prefix)?;
            if ![
                SNAPSHOT_PREFIX,
                RAW_SHA_PREFIX,
                PREVIOUS_PREFIX,
                LEGACY_PREFIX,
            ]
            .iter()
            .any(|format| format.starts_with(&prefix))
                && !prefix.starts_with(crate::cache_codec::MAGIC)
                && !crate::cache_codec::MAGIC.starts_with(&prefix)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unrecognized proof cache staging file",
                ));
            }
        }
        remove_regular_file(&self.staging)
    }

    fn publish(&self, path: &Path, entries: &[u8], shared: bool) -> io::Result<(u64,u64)> {
        let header = cache_header(&blake3::hash(entries).to_hex());
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.staging)?;
        let decoded_size = header.len() + entries.len() + 1;
        let (result, stored_size) = if shared {
            let mut raw = Vec::with_capacity(decoded_size);
            raw.extend_from_slice(&header);
            raw.extend_from_slice(entries);
            raw.push(b'}');
            let encoded = crate::cache_codec::encode(&raw);
            let size = encoded.len();
            (file.write_all(&encoded).and_then(|()| file.sync_all()), size)
        } else {
            (file.write_all(&header)
                .and_then(|()| file.write_all(entries))
                .and_then(|()| file.write_all(b"}"))
                .and_then(|()| file.sync_all()), decoded_size)
        };
        drop(file);
        let result = result.and_then(|()| fs::rename(&self.staging, path));
        if result.is_err() {
            let _ = self.clear_staging();
        }
        result.map(|()| (stored_size as u64, decoded_size as u64))
    }
}

pub(super) fn trusted(summary: FunctionSummary) -> bool {
    summary.independently_verified()
}

pub(super) fn eligible(report: &Report) -> bool {
    report.diagnostics.is_empty()
        && report.text_return.is_none()
        && report.slice_return.is_none()
        && report.allocation_assumptions.is_empty()
        && report.local_trust.is_empty()
        && report.unchecked_bounds.is_empty()
        && !report.assumes_foreign_contracts
        && report.requirement_gaps.is_empty()
        && report
            .proven_sites
            .iter()
            .all(|site| proof_code(site.code).is_some())
}

/// A proof depends on lowered operations and on interfaces of completed
/// dependencies. Independently verified callee implementations can change.
pub(super) fn fingerprint<'a>(
    function: &Function,
    project: &Project,
    signatures: &[Signature],
    summaries: &[Option<FunctionSummary>],
    configuration: &'a FingerprintConfiguration,
    scratch: &mut FingerprintBytes,
    can_infer: bool,
) -> Option<Fingerprint<'a>> {
    if function.signature.foreign.is_some()
        || function.blocks.iter().any(|block| {
            block.instructions.iter().any(|instruction| {
                matches!(
                    instruction.kind,
                    crate::ir::InstrKind::Trust(..) | crate::ir::InstrKind::UncheckedRead(..)
                )
            })
        })
    {
        return None;
    }
    if !can_infer
        && let Some(standard) = &configuration.standard
        && let Some(key) = standard.key(function, signatures, summaries, scratch)
    {
        return Some(key);
    }
    scratch.0.clear();
    let module = &project.modules[project.functions[function.id].module];
    if configuration.shared
        && !can_infer
        && function.callees.is_empty()
        && configuration.relative_modules[project.functions[function.id].module]
        && function.signature.declaration.file == module.file
    {
        let name = project.qualified_module(project.functions[function.id].module);
        ("relative-leaf-v2", &name, can_infer).hash(scratch);
        if let Some(relative) = Relative::hash(function, scratch) {
            let mut hash = configuration.seed.clone();
            hash.update(&scratch.0);
            return Some(Fingerprint {
                digest: hash.finalize().to_hex().to_string(),
                library: None,
                relative: Some(relative),
                absolute_fallback: Some((&configuration.seed, name)),
            });
        }
        scratch.0.clear();
    }
    if configuration.shared {
        (
            project.qualified_module(project.functions[function.id].module),
            can_infer,
            function,
        )
            .hash(scratch);
    } else {
        (module.path.as_os_str(), can_infer, function).hash(scratch);
    }
    for &id in &function.callees {
        let summary = summaries
            .get(id)
            .copied()
            .flatten()
            .filter(|&summary| trusted(summary))?;
        let mut signature = signatures[id].clone();
        // Body bounds are irrelevant to calls. Retain declaration and
        // contract locations because these can appear in diagnostics.
        signature.span = Span::default();
        let module = &project.modules[project.functions[id].module];
        if configuration.shared {
            (
                id,
                project.qualified_module(project.functions[id].module),
                summary,
                &signature,
            )
                .hash(scratch);
        } else {
            (id, module.path.as_os_str(), summary, &signature).hash(scratch);
        }
    }
    let mut hash = configuration.seed.clone();
    hash.update(&scratch.0);
    let absolute = hash.finalize().to_hex().to_string();
    Some(Fingerprint {
        digest: absolute,
        library: None,
        relative: None,
        absolute_fallback: None,
    })
}

#[derive(Clone)]
pub(super) struct Fingerprint<'a> {
    digest: String,
    library: Option<&'a LibraryLayout>,
    relative: Option<Relative>,
    absolute_fallback: Option<(&'a blake3::Hasher, String)>,
}

impl Fingerprint<'_> {
    fn absolute_digest(&self, function: &Function) -> Option<String> {
        let (seed, name) = self.absolute_fallback.as_ref()?;
        debug_assert!(function.callees.is_empty());
        let mut scratch = FingerprintBytes::default();
        (name, false, function).hash(&mut scratch);
        let mut hash = (*seed).clone();
        hash.update(&scratch.0);
        Some(hash.finalize().to_hex().to_string())
    }
}

pub(super) struct FingerprintConfiguration {
    seed: blake3::Hasher,
    shared: bool,
    standard: Option<standard::Standard>,
    relative_modules: Vec<bool>,
}

impl FingerprintConfiguration {
    pub fn new(
        settings: Settings,
        heap: &HeapConfiguration,
        externs: &BTreeMap<String, PathBuf>,
    ) -> Self {
        let framed = format!("typed-blake3-v2 {BUILD} {settings:?} {heap:?} {externs:?}");
        let mut hash = blake3::Hasher::new();
        hash.update(&framed.len().to_le_bytes());
        hash.update(framed.as_bytes());
        Self {
            seed: hash,
            shared: false,
            standard: None,
            relative_modules: Vec::new(),
        }
    }

    /// Preserve coordinate identities in serialized proofs. The resolved module
    /// order and file numbers must match; unfamiliar (e.g. expanded) sources
    /// are conservatively keyed by their complete contents and paths.
    pub fn shared(
        mut self,
        project: &Project,
        sources: &Sources,
        functions: &[std::sync::Arc<Function>],
    ) -> Self {
        self.standard =
            standard::Standard::discover(self.seed.clone(), project, sources, functions);
        // Source shifts in small modules invalidate few proofs, while the
        // extra coordinate projection applies to every warm hit. Admit only
        // large modules, where a single edit can displace hundreds of proofs.
        let mut counts = vec![0usize; project.modules.len()];
        for function in functions {
            counts[project.functions[function.id].module] += 1;
        }
        self.relative_modules = counts.into_iter().map(|count| count >= 128).collect();
        let mut layout = FingerprintBytes::default();
        let mut mapped = std::collections::BTreeSet::new();
        for (id, module) in project.modules.iter().enumerate() {
            (
                id,
                module.file,
                project.qualified_module(id),
                project.is_std_module(id),
            )
                .hash(&mut layout);
            if sources
                .files
                .get(module.file)
                .is_some_and(|file| file.path == module.path)
            {
                mapped.insert(module.file);
            }
        }
        for (id, file) in sources.files.iter().enumerate() {
            (id, file.path.file_name()).hash(&mut layout);
            if !mapped.contains(&id) {
                (&file.path, file.text.as_str()).hash(&mut layout);
            }
        }
        self.seed.update(b"shared-typed-v2");
        self.seed.update(&layout.0);
        self.seed
            .update(format!("{:?}", project.external_target).as_bytes());
        self.shared = true;
        self
    }
}

/// Collect the derived, field-delimited hash stream once per function.
#[derive(Default)]
pub(super) struct FingerprintBytes(Vec<u8>);

impl Hasher for FingerprintBytes {
    fn write(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    fn finish(&self) -> u64 {
        u64::from_le_bytes(Sha256::digest(&self.0)[..8].try_into().unwrap())
    }
}

struct CacheDigestWriter(Sha256);

impl io::Write for CacheDigestWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
struct StoredProof {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    arithmetic_ranges: Vec<StoredArithmeticRange>,
    proven: Vec<(String, [usize; 3])>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    proven_branches: Vec<(usize, bool, usize)>,
    states: usize,
    calls: Vec<(usize, [usize; 3])>,
    returns: Option<StoredReturn>,
    allocation_origin: Option<[usize; 3]>,
    reached_allocating_call: bool,
    reached_resize: bool,
    reached_deallocation: bool,
    inference_blocked: bool,
    #[serde(default, skip_serializing_if = "WriteFootprint::is_empty")]
    write_footprint: WriteFootprint,
    #[serde(default, skip_serializing_if = "ReadFootprint::is_empty")]
    read_footprint: ReadFootprint,
    // Omit empty lists so the old format still passes its own checksum.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    requirements: Vec<StoredRequirement>,
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
struct StoredArithmeticRange {
    at: Coordinates,
    op: crate::syntax::BinOp,
    int: crate::ir::Int,
    left_min: i128,
    left_max: i128,
    right_min: i128,
    right_max: i128,
}

impl StoredProof {
    fn encode(
        function: &Function,
        report: &Report,
        requirements: &[LiftedRequirement],
    ) -> Option<Self> {
        Some(Self {
            arithmetic_ranges: report.arithmetic_ranges.iter().map(|fact| StoredArithmeticRange {
                at: coordinates(fact.span), op: fact.op, int: fact.int,
                left_min: fact.left_min, left_max: fact.left_max,
                right_min: fact.right_min, right_max: fact.right_max,
            }).collect(),
            proven: report
                .proven_sites
                .iter()
                .map(|site| (site.code.to_owned(), coordinates(site.span)))
                .collect(),
            proven_branches: report
                .proven_branches
                .iter()
                .map(|proof| (proof.block, proof.taken, proof.states))
                .collect(),
            states: report.states,
            calls: report
                .reached_calls
                .iter()
                .map(|call| (call.callee, coordinates(call.span)))
                .collect(),
            returns: report.return_facts.map(StoredReturn::encode),
            allocation_origin: report.allocation_origin.map(coordinates),
            reached_allocating_call: report.reached_allocating_call,
            reached_resize: report.reached_resize,
            reached_deallocation: report.reached_deallocation,
            inference_blocked: report.inference_blocked,
            write_footprint: report.write_footprint.clone(),
            read_footprint: report.read_footprint.clone(),
            requirements: requirements
                .iter()
                .map(|requirement| StoredRequirement::encode(function, requirement))
                .collect::<Option<_>>()?,
        })
    }

    fn decode(
        &self,
        function: &Function,
        sources: &Sources,
        can_infer: bool,
        library: Option<&LibraryLayout>,
        relative: Option<Relative>,
    ) -> Option<FunctionProof> {
        if relative.is_some()
            && (!self.requirements.is_empty() || !self.calls.is_empty() || library.is_some())
        {
            return None;
        }
        if !self.write_footprint.valid_for(&function.signature)
            || !self.read_footprint.valid_for(&function.signature)
            || (!can_infer && !self.requirements.is_empty())
            || self.requirements.len() > MAX_INFERRED_REQUIREMENTS
        {
            return None;
        }
        let span = |mut coords: Coordinates| {
            if let Some(layout) = library {
                coords[0] = *layout.files.get(coords[0])?;
            }
            if let Some(relative) = relative {
                coords = relative.absolute(coords)?;
            }
            checked_span(sources, coords)
        };
        let proven_sites = self
            .proven
            .iter()
            .map(|(code, coords)| {
                Some(Proven {
                    code: proof_code(code)?,
                    span: span(*coords)?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let reached_calls = self
            .calls
            .iter()
            .map(|&(callee, coords)| {
                let callee = match library {
                    Some(layout) => *layout.functions.get(callee)?,
                    None => callee,
                };
                if !function.callees.contains(&callee) {
                    return None;
                }
                Some(ReachedCall {
                    callee,
                    span: span(coords)?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        if self
            .proven_branches
            .windows(2)
            .any(|pair| pair[0].0 >= pair[1].0)
            || self
                .proven_branches
                .iter()
                .try_fold(0usize, |total, branch| total.checked_add(branch.2))
                .is_none_or(|count| count > self.states)
        {
            return None;
        }
        let proven_branches = self
            .proven_branches
            .iter()
            .map(|&(block, taken, states)| ProvenBranch::from_block(function, block, taken, states))
            .collect::<Option<Vec<_>>>()?;
        let mut arithmetic_ranges = self.arithmetic_ranges.iter().map(|fact| {
            Some(crate::verify::arithmetic_ranges::ArithmeticRangeFact {
                span: span(fact.at)?, op: fact.op, int: fact.int,
                left_min: fact.left_min, left_max: fact.left_max,
                right_min: fact.right_min, right_max: fact.right_max,
            })
        }).collect::<Option<Vec<_>>>()?;
        if arithmetic_ranges.iter().any(|fact| !fact.valid()) { return None; }
        arithmetic_ranges.sort_by_key(|fact| fact.key());
        if !crate::verify::arithmetic_ranges::Observer::validate_for(function, &arithmetic_ranges) {
            return None;
        }
        let report = Report {
            arithmetic_ranges,
            proven: proven_sites.len(),
            proven_sites,
            states: self.states,
            reached_calls,
            proven_branches,
            return_facts: if let Some(facts) = &self.returns {
                Some(facts.decode(function)?)
            } else {
                None
            },
            allocation_origin: if let Some(origin) = self.allocation_origin {
                Some(span(origin)?)
            } else {
                None
            },
            reached_allocating_call: self.reached_allocating_call,
            reached_resize: self.reached_resize,
            reached_deallocation: self.reached_deallocation,
            inference_blocked: self.inference_blocked,
            write_footprint: self.write_footprint.clone(),
            read_footprint: self.read_footprint.clone(),
            ..Default::default()
        };
        let requirements = self
            .requirements
            .iter()
            .map(|stored| stored.decode(function, sources))
            .collect::<Option<Vec<_>>>()?;
        Some(FunctionProof {
            report,
            requirements,
        })
    }
}

type Coordinates = [usize; 3];

fn coordinates(span: Span) -> Coordinates {
    [span.file, span.start, span.end]
}

fn checked_span(sources: &Sources, [file, start, end]: Coordinates) -> Option<Span> {
    sources.files.get(file)?.text.get(start..end)?;
    Some(Span::new(file, start, end))
}

// The disk format is deliberately narrower than typed IR. Restore only the
// shapes inference can derive, and rebuild their types and text from the IR.
#[derive(Clone, Deserialize, PartialEq, Serialize)]
struct StoredRequirement {
    at: Coordinates,
    origins: Vec<Coordinates>,
    kind: StoredRequirementKind,
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
enum StoredRequirementKind {
    Bounds {
        base: StoredParameter,
        index: StoredIndex,
    },
    Present(StoredParameter),
    ScalarUpdate,
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
struct StoredParameter {
    id: usize,
    at: Coordinates,
}

impl StoredParameter {
    fn encode(expr: &Expr) -> Option<Self> {
        let E::Local(id) = expr.kind else { return None };
        Some(Self {
            id,
            at: coordinates(expr.span),
        })
    }

    fn decode(&self, function: &Function, sources: &Sources) -> Option<Expr> {
        let local = function.signature.params.get(self.id)?;
        if local.mutable {
            return None;
        }
        Some(Expr {
            kind: E::Local(self.id),
            ty: local.ty.clone(),
            span: checked_span(sources, self.at)?,
        })
    }
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
enum StoredIndex {
    Parameter(StoredParameter),
    Constant { value: u64, at: Coordinates },
}

impl StoredRequirement {
    fn encode(function: &Function, requirement: &LiftedRequirement) -> Option<Self> {
        let condition = &requirement.condition;
        let kind = match inference::requirement(condition) {
            Some(Requirement::Bounds { base, index }) => StoredRequirementKind::Bounds {
                base: StoredParameter::encode(base)?,
                index: if let E::Int(value) = index.kind {
                    StoredIndex::Constant {
                        value: value.try_into().ok()?,
                        at: coordinates(index.span),
                    }
                } else {
                    StoredIndex::Parameter(StoredParameter::encode(index)?)
                },
            },
            Some(Requirement::Present(option)) => {
                StoredRequirementKind::Present(StoredParameter::encode(option)?)
            }
            None => {
                let update = inference::scalar_update(function)?;
                if requirement.origins != [update.origin]
                    || inference::update_requirement(function, update).0 != *condition
                {
                    return None;
                }
                StoredRequirementKind::ScalarUpdate
            }
        };
        Some(Self {
            at: coordinates(condition.span),
            origins: requirement
                .origins
                .iter()
                .copied()
                .map(coordinates)
                .collect(),
            kind,
        })
    }

    fn decode(&self, function: &Function, sources: &Sources) -> Option<LiftedRequirement> {
        let at = checked_span(sources, self.at)?;
        let origins = self
            .origins
            .iter()
            .map(|&at| checked_span(sources, at))
            .collect::<Option<Vec<_>>>()?;
        let condition = match &self.kind {
            StoredRequirementKind::Bounds { base, index } => {
                let base = base.decode(function, sources)?;
                let index = match index {
                    StoredIndex::Parameter(param) => param.decode(function, sources)?,
                    StoredIndex::Constant { value, at } => Expr {
                        kind: E::Int(u128::from(*value)),
                        ty: Type::USIZE,
                        span: checked_span(sources, *at)?,
                    },
                };
                inference::bounds_condition(&base, &index, at)?
            }
            StoredRequirementKind::Present(option) => {
                inference::presence_condition(&option.decode(function, sources)?, at)?
            }
            StoredRequirementKind::ScalarUpdate => {
                let update = inference::scalar_update(function)?;
                if at != update.origin || origins != [at] {
                    return None;
                }
                let (condition, description) = inference::update_requirement(function, update);
                return Some(LiftedRequirement {
                    condition,
                    description,
                    origins,
                });
            }
        };
        let gap = RequirementGap { condition, origins };
        let (condition, description) = inference::lift_requirement(function, &gap)?;
        Some(LiftedRequirement {
            condition,
            description,
            origins: gap.origins,
        })
    }
}

fn proof_code(code: &str) -> Option<&'static str> {
    [
        "HUE-M001", "HUE-M002", "HUE-M003", "HUE-M006", "HUE-M007", "HUE-M008", "HUE-M009",
        "HUE-M020", "HUE-M024", "HUE-F006", "HUE-M040", "HUE-M097", "HUE-M098", "HUE-M099",
        "HUE-L001",
    ]
    .into_iter()
    .find(|&known| known == code)
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
enum StoredReturn {
    Scalar(StoredScalar),
    Owned(StoredScalar),
    OwnerEnum { tag_field: Option<(usize, usize)> },
    Option {
        may_be_absent: bool,
        present: Option<StoredScalar>,
    },
}

impl StoredReturn {
    fn encode(value: ReturnFacts) -> Self {
        match value {
            ReturnFacts::Scalar(value) => Self::Scalar(StoredScalar::encode(value)),
            ReturnFacts::Owned(value) => Self::Owned(StoredScalar::encode(value)),
            ReturnFacts::OwnerEnum { tag_field } => Self::OwnerEnum { tag_field },
            ReturnFacts::Option {
                may_be_absent,
                present,
            } => Self::Option {
                may_be_absent,
                present: present.map(StoredScalar::encode),
            },
        }
    }

    fn decode(&self,function:&Function) -> Option<ReturnFacts> {
        Some(match self {
            Self::Scalar(value) => ReturnFacts::Scalar(value.decode()?),
            Self::Owned(value) => ReturnFacts::Owned(value.decode()?),
            Self::OwnerEnum { tag_field } => {
                // Cache entries are keyed to the verified body/type and build.
                // Never replay a relative index into an incompatible return.
                if let Some((tag,field))=tag_field
                    && (function.trait_contract.is_some() || function.callees.contains(&function.id)
                        || !crate::verify::valid_owner_enum_tag(&function.signature,*tag,*field))
                {return None;}
                ReturnFacts::OwnerEnum {tag_field:*tag_field}
            }
            Self::Option {
                may_be_absent,
                present,
            } => ReturnFacts::Option {
                may_be_absent: *may_be_absent,
                present: if let Some(value) = present {
                    Some(value.decode()?)
                } else {
                    None
                },
            },
        })
    }
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
enum StoredScalar {
    Int { min: String, max: String },
    Bool(bool),
    Unknown,
}

impl StoredScalar {
    fn encode(value: ScalarFacts) -> Self {
        match value {
            ScalarFacts::Int { min, max } => Self::Int {
                min: min.to_string(),
                max: max.to_string(),
            },
            ScalarFacts::Bool(value) => Self::Bool(value),
            ScalarFacts::Unknown => Self::Unknown,
        }
    }

    fn decode(&self) -> Option<ScalarFacts> {
        Some(match self {
            Self::Int { min, max } => {
                let min = min.parse().ok()?;
                let max = max.parse().ok()?;
                if min > max {
                    return None;
                }
                ScalarFacts::Int { min, max }
            }
            Self::Bool(value) => ScalarFacts::Bool(*value),
            Self::Unknown => ScalarFacts::Unknown,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "hue-cache-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn persisted_owner_enum_indices_require_exact_supported_return_shape() {
        let fixture=TestDirectory::new();
        let entry=fixture.0.join("main.hue");
        fs::write(&entry,"enum E{Inline(i32),Heap(@i32)} fn make()->E{E::Inline(7)} fn main(){}").unwrap();
        let check=crate::Session::one_shot().check(&entry,crate::Settings::default());
        assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
        let function=check.functions.iter().find(|f|f.signature.name=="make").unwrap();
        let crate::ir::Type::Record(record)=&function.signature.ret else{panic!("expected enum")};
        let variants=record.enum_payloads.as_ref().unwrap();
        let inline=variants[0].unwrap();
        let heap=variants[1].unwrap();
        let good=StoredReturn::OwnerEnum {tag_field:Some((0,inline))};
        assert!(matches!(good.decode(function),Some(ReturnFacts::OwnerEnum {tag_field:Some((0,i))}) if i==inline));
        for invalid in [(0,heap),(1,heap),(usize::MAX,inline),(0,usize::MAX)] {
            assert!(StoredReturn::OwnerEnum {tag_field:Some(invalid)}.decode(function).is_none());
        }
        let other=check.functions.iter().find(|f|f.signature.name=="main").unwrap();
        assert!(good.decode(other).is_none());
    }

    fn test_entry() -> Entry {
        Entry {
            fingerprint: "a".repeat(64),
            proof: StoredProof {
                arithmetic_ranges: Vec::new(),
                proven: Vec::new(),
                proven_branches: Vec::new(),
                states: 2,
                calls: Vec::new(),
                returns: None,
                allocation_origin: None,
                reached_allocating_call: false,
                reached_resize: false,
                reached_deallocation: false,
                inference_blocked: false,
                write_footprint: WriteFootprint::default(),
                read_footprint: ReadFootprint::default(),
                requirements: Vec::new(),
            },
        }
    }

    fn shared(path: &Path, budget: usize, ids: &[usize]) -> DiskCache {
        let mut disk = DiskCache::open_shared(path, budget);
        assert!(disk.shared_ready);
        for &id in ids {
            let mut entry = test_entry();
            entry.fingerprint = format!("{id:016x}{}", "a".repeat(48));
            disk.shared_entries.insert(id, entry);
        }
        disk
    }

    fn keys(path: &Path) -> Vec<usize> {
        let (inventory, file) = read_snapshot(path).unwrap();
        assert_eq!(inventory.status, "loaded");
        file.unwrap().entries.into_keys().collect()
    }

    #[test]
    fn shared_reader_skips_publication_but_changes_need_the_writer_lock() {
        let dir = TestDirectory::new();
        let path = dir.0.join("shared.json");
        let budget = DEFAULT_PROOF_CACHE_BYTES;
        let seed = shared(&path, budget, &[1, 2]).finish();
        let reader = shared(&path, budget, &[2]);
        let mut changed = shared(&path, budget, &[2]);
        changed.shared_entries.get_mut(&2).unwrap().proof.states += 1;
        let mut collision = shared(&path, budget, &[2]);
        collision
            .shared_entries
            .get_mut(&2)
            .unwrap()
            .fingerprint
            .replace_range(63..64, "b");
        let smaller = shared(&path, seed.bytes_after as usize - 1, &[2]);
        let writer = CachePaths::for_snapshot(&path)
            .unwrap()
            .lock(&path, false)
            .unwrap();
        let stats = reader.finish();
        assert!(!stats.write_failed);
        assert_eq!((stats.stored, stats.retained), (0, 2));
        assert!(changed.finish().write_failed);
        assert!(collision.finish().write_failed);
        assert!(smaller.finish().write_failed);
        drop(writer);
        assert_eq!(keys(&path), [1, 2]);
        let reader = shared(&path, budget, &[1]);
        prune_proof_cache(&path).unwrap();
        assert!(!reader.finish().write_failed);
        assert!(!path.exists());
    }

    #[test]
    fn shared_merge_orders_interleaved_writers_and_admits_exact_fit() {
        let dir = TestDirectory::new();
        let path = dir.0.join("shared.json");
        let budget = DEFAULT_PROOF_CACHE_BYTES;
        let first = shared(&path, budget, &[1, 3, 5]);
        let second = shared(&path, budget, &[2, 4]);
        let three = first.finish();
        assert_eq!(second.finish().retained, 5);
        assert_eq!(keys(&path), [1, 2, 3, 4, 5]);
        let exact = three.bytes_after as usize;
        let trimmed = shared(&path, exact, &[4, 5]).finish();
        assert_eq!(trimmed.bytes_after, three.bytes_after);
        assert_eq!(trimmed.skipped_for_budget, 2);
        assert_eq!(keys(&path), [1, 4, 5]);
        let mut mixed = shared(&path, exact, &[2, 3, 5]);
        mixed
            .shared_entries
            .get_mut(&2)
            .unwrap()
            .proof
            .proven
            .push(("x".repeat(exact), [0; 3]));
        let skipped = mixed.finish();
        assert_eq!(skipped.skipped_for_budget, 2);
        assert_eq!(keys(&path), [1, 3, 5]);
        assert_eq!(shared(&path, exact, &[1, 3, 5]).finish().stored, 0);
        assert_eq!(shared(&path, 0, &[]).finish().retained, 0);
        assert!(!path.exists());
    }

    #[test]
    fn shared_merge_reuses_only_the_exact_validated_snapshot() {
        let dir = TestDirectory::new();
        let path = dir.0.join("shared.json");
        let budget = DEFAULT_PROOF_CACHE_BYTES;
        shared(&path, budget, &[1, 2]).finish();
        let mut edited = shared(&path, budget, &[3]);
        edited.reused_current.insert(1);
        let stats = edited.finish();
        assert!(stats.snapshot_merge_reused && !stats.write_failed);
        assert_eq!(keys(&path), [1, 2, 3]);

        // An intervening writer must never be lost even if the older reader
        // has already validated its own proofs.
        let earlier = shared(&path, budget, &[5]);
        assert!(shared(&path, budget, &[4]).finish().snapshot_merge_reused);
        let stats = earlier.finish();
        assert!(!stats.snapshot_merge_reused && !stats.write_failed);
        assert_eq!(keys(&path), [1, 2, 3, 4, 5]);

        // Corruption of a payload with its old envelope/checksum unchanged
        // must not match the reader's full-snapshot digest.
        let pending = shared(&path, budget, &[6]);
        let mut damaged = fs::read(&path).unwrap();
        let tail = damaged.len() - 4;
        damaged[tail] ^= 1;
        fs::write(&path, &damaged).unwrap();
        let stats = pending.finish();
        assert!(!stats.snapshot_merge_reused && stats.write_failed);
        assert_eq!(fs::read(&path).unwrap(), damaged);
        assert_eq!(inspect_proof_cache(&path).unwrap().status, "invalid");
    }

    #[test]
    fn parallel_snapshot_entry_decode_preserves_validation_and_duplicates() {
        let rows = (0..1100)
            .map(|i| {
                let mut entry = test_entry();
                entry.fingerprint = format!("{i:064x}");
                (i, entry)
            })
            .collect::<BTreeMap<_, _>>();
        let payload = serde_json::to_string(&rows).unwrap();
        for jobs in [1, 2, 4, 8, 16] {
            assert!(decode_entries_parallel(&payload, jobs).as_ref() == Some(&rows));
        }
        let a = serde_json::to_string(&rows[&0]).unwrap();
        let b = serde_json::to_string(&rows[&1]).unwrap();
        let duplicate = format!("{{\"1\":{a},\"1\":{b}}}");
        assert!(
            decode_entries_parallel(&duplicate, 8).as_ref()
                == serde_json::from_str::<BTreeMap<usize, Entry>>(&duplicate)
                    .ok()
                    .as_ref()
        );
        let invalid = format!("{{\"1\":{{}},\"1\":{b}}}");
        assert!(decode_entries_parallel(&invalid, 8).is_none());
        assert!(serde_json::from_str::<BTreeMap<usize, Entry>>(&invalid).is_err());
        let bad_key = format!("{{\"not-a-number\":{a}}}");
        assert!(decode_entries_parallel(&bad_key, 8).is_none());
        // Force both occurrences into distinct canonical chunks/workers.
        let cross_worker = format!("{},\"0\":{b}}}", &payload[..payload.len() - 1]);
        let expected = serde_json::from_str::<BTreeMap<usize, Entry>>(&cross_worker).unwrap();
        assert!(decode_entries_parallel(&cross_worker, 8).as_ref() == Some(&expected));
        assert!(expected.get(&0) == rows.get(&1));
        let invalid_first = format!("{{\"0\":{{}},{}", &payload[1..]);
        assert!(decode_entries_parallel(&invalid_first, 8).is_none());
        assert!(serde_json::from_str::<BTreeMap<usize, Entry>>(&invalid_first).is_err());
    }
    fn store_entries(path: &Path, budget: usize, ids: &[usize]) -> PersistentCacheStats {
        let mut disk = DiskCache::open_with_budget(path, budget);
        for &id in ids {
            disk.append_entry(id, test_entry());
        }
        disk.finish()
    }

    #[test]
    fn exact_budget_compacts_existing_snapshot_and_preserves_no_op() {
        let directory = TestDirectory::new();
        let snapshot = directory.0.join("proofs.json");
        let one = store_entries(&snapshot, DEFAULT_PROOF_CACHE_BYTES, &[3]);
        let full = store_entries(&snapshot, DEFAULT_PROOF_CACHE_BYTES, &[3, 6, 12]);
        let budget = one.bytes_after as usize;
        let bounded = store_entries(&snapshot, budget, &[3, 6, 12]);
        assert!(full.bytes_after > one.bytes_after);
        assert_eq!(bounded.bytes_before, full.bytes_after);
        assert_eq!(bounded.bytes_after, budget as u64);
        assert_eq!(bounded.retained, 1);
        assert_eq!(bounded.skipped_for_budget, 2);
        let (inventory, file) = read_snapshot(&snapshot).unwrap();
        assert_eq!(inventory.status, "loaded");
        assert_eq!(
            file.unwrap().entries.keys().copied().collect::<Vec<_>>(),
            [3]
        );

        let unchanged = store_entries(&snapshot, budget, &[3, 6, 12]);
        assert_eq!(unchanged.stored, 0);
        assert_eq!(unchanged.retained, 1);
        assert_eq!(unchanged.bytes_before, unchanged.bytes_after);
        let disabled = store_entries(&snapshot, 0, &[3, 6, 12]);
        assert_eq!(disabled.retained, 0);
        assert_eq!(disabled.bytes_after, 0);
        assert_eq!(inspect_proof_cache(&snapshot).unwrap(), missing_inventory());
    }

    #[test]
    fn staging_recovers_only_after_writer_releases_slot() {
        let directory = TestDirectory::new();
        let snapshot = directory.0.join("proofs.json");
        store_entries(&snapshot, DEFAULT_PROOF_CACHE_BYTES, &[3]);
        let paths = CachePaths::for_snapshot(&snapshot).unwrap();
        let staging = paths.staging.clone();
        let unrelated = directory.0.join("keep.exe");
        fs::write(&unrelated, b"exported output").unwrap();
        let active = paths.lock(&snapshot, false).unwrap();
        fs::write(&staging, &SNAPSHOT_PREFIX[..8]).unwrap();

        let busy = DiskCache::open_with_budget(&snapshot, DEFAULT_PROOF_CACHE_BYTES);
        assert_eq!(busy.finish().status, "busy");
        assert_eq!(
            prune_proof_cache(&snapshot).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(staging.exists());

        drop(active);
        let reopened = DiskCache::open_with_budget(&snapshot, DEFAULT_PROOF_CACHE_BYTES);
        assert_eq!(reopened.stats.status, "loaded");
        assert!(!staging.exists());
        drop(reopened);

        assert_eq!(prune_proof_cache(&snapshot).unwrap(), missing_inventory());
        assert!(!snapshot.exists());
        assert_eq!(fs::read(unrelated).unwrap(), b"exported output");
    }

    #[test]
    fn prune_preserves_unrecognized_snapshot_and_staging_data() {
        let directory = TestDirectory::new();
        let snapshot = directory.0.join("proofs.json");
        fs::write(&snapshot, b"keep snapshot").unwrap();
        assert_eq!(inspect_proof_cache(&snapshot).unwrap().status, "invalid");
        assert_eq!(
            prune_proof_cache(&snapshot).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(snapshot).unwrap(), b"keep snapshot");

        let snapshot = directory.0.join("other.json");
        store_entries(&snapshot, DEFAULT_PROOF_CACHE_BYTES, &[3]);
        let staging = CachePaths::for_snapshot(&snapshot).unwrap().staging;
        fs::write(&staging, b"keep staging").unwrap();
        let disk = DiskCache::open_with_budget(&snapshot, DEFAULT_PROOF_CACHE_BYTES);
        assert!(disk.finish().write_failed);
        assert_eq!(
            prune_proof_cache(&snapshot).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(staging).unwrap(), b"keep staging");
        assert_eq!(inspect_proof_cache(&snapshot).unwrap().status, "loaded");
    }
}
