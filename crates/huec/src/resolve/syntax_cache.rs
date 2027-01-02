//! Source-local parser output only. No resolved names, diagnostics, type
//! information, verification results or authority to skip later phases.
use super::*;
use crate::blob_cache::Store;
use bincode::Options;

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Parsed {
    pub body: Module,
    pub has_staging: bool,
    pub std_hints: modules::StdHints,
    pub paths: Arc<Vec<modules::PathRequest>>,
    pub capacity_uses: Arc<Vec<syntax::CapacityUse>>,
}

pub(super) struct Entry {
    store: Store,
    key: String,
}

impl Entry {
    pub(super) fn open(
        root: &Path,
        text: &str,
        file: usize,
        entry: bool,
        project: &Project,
    ) -> Option<Self> {
        if !(128 * 1024..=1024 * 1024).contains(&text.len()) {
            return None;
        }
        let mut hash = blake3::Hasher::new();
        // Enum subset syntax adds an AST node alongside the existing trait projection.
        // Keep the storage bucket format for inventory/pruning; old AST keys cannot hit.
        hash.update(b"hue-syntax-v11");
        hash.update(env!("HUE_PROOF_BUILD").as_bytes());
        // Spans carry a source index. Paths themselves are rebound by
        // the resolver and must never be recovered from the old project.
        hash.update(&file.to_le_bytes());
        hash.update(&[entry as u8, project.source_os as u8, project.c_abi as u8, project.shader_backend.key()]);
        hash.update(&crate::target::feature_key(project.external_target.as_ref(), project.target, project.firmware));
        hash.update(text.as_bytes());
        Some(Self {
            store: Store::open(root, "syntax-v1", "ast").ok()?,
            key: hash.finalize().to_hex().to_string(),
        })
    }

    pub(super) fn restore(&self) -> Option<Parsed> {
        let bytes = self.store.restore(&self.key)?;
        if bytes.len() > MAX_BYTES {
            return None;
        }
        codec().deserialize(&bytes).ok()
    }

    pub(super) fn store(&self, parsed: &Parsed) {
        // Avoid the serializer's size pass over large trees. Enforce the
        // same per-entry bound on the bytes actually written and read.
        let mut bytes = Vec::new();
        if bincode::DefaultOptions::new()
            .serialize_into(&mut bytes, parsed)
            .is_ok()
            && bytes.len() <= MAX_BYTES
        {
            let _ = self.store.store(&self.key, &bytes);
        }
    }
}

const MAX_BYTES: usize = 8 * 1024 * 1024;

fn codec() -> impl Options {
    bincode::DefaultOptions::new()
        .with_limit(MAX_BYTES as u64)
        .reject_trailing_bytes()
}
