/*! Host-local content-addressed Cranelift object store. A hit skips only native
code generation; callers must still run the verification and native planning
gates. Cache directories are trusted, not authenticated distribution channels. */
use super::{ObjectCode, plan::Program};
use std::{
    hash::{Hash, Hasher},
    io,
    path::Path,
};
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
        })
    }

    pub(super) fn store(&self, key: &str, bytes: &[u8]) -> io::Result<()> {
        self.0.store(key, bytes)
    }
}
