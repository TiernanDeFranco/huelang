/*! Host-local content-addressed Cranelift object store. A hit skips only native
code generation; callers must still run the verification and native planning
gates. Cache directories are trusted, not authenticated distribution channels. */
use super::{plan::Program, ObjectCode};
use std::{
    hash::{Hash, Hasher},
    io,
    path::Path,
};
const BUILD: &str = env!("HUE_PROOF_BUILD");

// Preserve precisely the same byte stream while batching the thousands of
// tiny primitive Hash writes performed by checked and lowered functions.
// A cached object key is unchanged by this performance-only implementation.
struct Key {
    hash: blake3::Hasher,
    pending: [u8; 8192],
    len: usize,
}
impl Key {
    fn new() -> Self {
        Self {
            hash: blake3::Hasher::new(),
            pending: [0; 8192],
            len: 0,
        }
    }
    fn flush(&mut self) {
        if self.len != 0 {
            self.hash.update(&self.pending[..self.len]);
            self.len = 0;
        }
    }
    fn digest(&self) -> blake3::Hash {
        let mut hash = self.hash.clone();
        hash.update(&self.pending[..self.len]);
        hash.finalize()
    }
    fn finalize(mut self) -> blake3::Hash {
        self.flush();
        self.hash.finalize()
    }
}
impl Hasher for Key {
    fn write(&mut self, bytes: &[u8]) {
        if bytes.len() > self.pending.len() - self.len {
            self.flush();
        }
        if bytes.len() >= self.pending.len() {
            self.hash.update(bytes);
            return;
        }
        let end = self.len + bytes.len();
        self.pending[self.len..end].copy_from_slice(bytes);
        self.len = end;
    }
    fn finish(&self) -> u64 {
        u64::from_le_bytes(self.digest().as_bytes()[..8].try_into().unwrap())
    }
}

// V2 frames large ordered sequences as full, domain-separated canonical
// chunk BLAKE3 digests. Serial and bounded parallel paths hash the same
// fixed chunks; worker budgets affect latency only, never the cache key.
// Every original Hash field, item order and multiplicity is represented.
fn sequence<T: Hash + Sync>(key: &mut Key, domain: &str, items: &[T], jobs: usize) {
    const CHUNK: usize = 64;
    domain.hash(key);
    items.len().hash(key);
    let chunks = items.len().div_ceil(CHUNK);
    let limit = jobs
        .min(8)
        .min(std::thread::available_parallelism().map_or(1, usize::from));
    let workers = if items.len() >= 256 {
        limit.min(chunks.div_ceil(2)).max(1)
    } else {
        1
    };
    let range = |start: usize, slice: &[T]| {
        let mut digests = Vec::with_capacity(slice.len().div_ceil(CHUNK));
        let mut chunk_key = Key::new();
        for (offset, part) in slice.chunks(CHUNK).enumerate() {
            chunk_key.hash.reset();
            chunk_key.len = 0;
            "hue-native-object-chunk-v2".hash(&mut chunk_key);
            domain.hash(&mut chunk_key);
            (start + offset).hash(&mut chunk_key);
            part.hash(&mut chunk_key);
            chunk_key.flush();
            digests.push(chunk_key.hash.finalize());
        }
        digests
    };
    if workers <= 1 {
        for hash in range(0, items) {
            key.write(hash.as_bytes());
        }
        return;
    }
    let per_worker = chunks.div_ceil(workers);
    std::thread::scope(|scope| {
        let range = &range;
        let handles = items
            .chunks(per_worker * CHUNK)
            .enumerate()
            .map(|(i, slice)| scope.spawn(move || range(i * per_worker, slice)))
            .collect::<Vec<_>>();
        for h in handles {
            for hash in h.join().expect("object key worker") {
                key.write(hash.as_bytes());
            }
        }
    });
}

/// Include the full checked source projection and lowered runtime program, not
/// just the entry's source. This deliberately invalidates an entire native
/// object when its input changes; the proof cache retains individual proofs.
pub(super) fn key(
    program: &Program<'_>,
    release: bool,
    optimizations: super::Optimizations,
    archive: bool,
    jobs: usize,
) -> String {
    let mut key = Key::new();
    (
        "hue-cranelift-object-v2",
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
    program.string_runtime.hash(&mut key);
    optimizations.target_cpu.hash(&mut key);
    optimizations.target_cpu.features().hash(&mut key);
    sequence(&mut key, "lowered-functions", &program.functions, jobs);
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
    sequence(&mut key, "checked-functions", &check.functions, jobs);
    check.summaries.hash(&mut key);
    let project = &check.project;
    format!(
        "{:?} {:?} {:?} {:?}",
        project.target, project.source_os, project.c_abi, project.simd_adds
    )
    .hash(&mut key);
    // Equal typed capacities can still lower to distinct activation/static storage.
    project.native_virtual_data_stacks().hash(&mut key);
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
    key.finalize().to_hex().to_string()
}

pub(super) struct Store(crate::blob_cache::Store);

impl Store {
    pub(super) fn open(root: &Path) -> io::Result<Self> {
        crate::blob_cache::Store::open(root, "cranelift-objects-v1", "obj").map(Self)
    }

    pub(super) fn restore(&self, key: &str) -> Option<ObjectCode> {
        Some(ObjectCode {
            bytes: self.0.restore(key)?,
            ir: None,
            lower_ms: 0.0,
            codegen_ms: 0.0,
            object_ms: 0.0,
            cache_hit: true,
            codegen_workers: 0,
            function_cache_hits: 0,
            function_cache_misses: 0,
            function_cache_read_ms: 0.0,
            function_cache_publish_ms: 0.0,
        })
    }

    pub(super) fn store(&self, key: &str, bytes: &[u8]) -> io::Result<()> {
        self.0.store(key, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn object_sequence_is_independent_of_worker_count_and_exact_order() {
        let digest = |domain: &str, items: &[Vec<u32>], jobs| {
            let mut key = Key::new();
            sequence(&mut key, domain, items, jobs);
            key.finalize()
        };
        let rows = (0..1025)
            .map(|i| {
                (0..(i % 32 + 1))
                    .map(|j| (i * 33 + j) as u32)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        for n in [0, 1, 127, 128, 255, 256, 257, 1024, 1025] {
            let serial = digest("checked", &rows[..n], 1);
            for jobs in [2, 4, 8, 16] {
                assert_eq!(serial, digest("checked", &rows[..n], jobs));
            }
        }
        let original = digest("checked", &rows, 8);
        assert_ne!(original, digest("lowered", &rows, 8));
        let mut changed = rows.clone();
        changed[991][0] ^= 1;
        assert_ne!(original, digest("checked", &changed, 8));
        changed = rows.clone();
        changed.swap(20, 21);
        assert_ne!(original, digest("checked", &changed, 8));
        changed = rows.clone();
        changed.push(rows[0].clone());
        assert_ne!(original, digest("checked", &changed, 8));
    }
    #[test]
    fn buffered_object_key_preserves_the_exact_stream_and_finish() {
        let mut old = blake3::Hasher::new();
        let mut new = Key::new();
        let mut state = 0xabcdef01u32;
        let payload = (0..32769)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 19) as u8
            })
            .collect::<Vec<_>>();
        for round in 0..20 {
            for len in [
                0, 1, 2, 3, 4, 7, 8, 15, 16, 63, 64, 65, 1023, 1024, 4095, 4096, 8191, 8192, 8193,
                16384, 32769,
            ] {
                let bytes = &payload[..len];
                old.update(bytes);
                new.write(bytes);
                assert_eq!(new.digest(), old.finalize(), "{round} {len}");
                assert_eq!(
                    new.finish(),
                    u64::from_le_bytes(old.finalize().as_bytes()[..8].try_into().unwrap())
                );
            }
        }
        assert_eq!(new.finalize(), old.finalize());
    }
}
