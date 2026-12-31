//! Only deterministic pattern expansion is persisted. Resolve every invocation
//! again, then parse and check the emitted expression in the current project.
use super::*;
use crate::blob_cache::Store;
use bincode::Options;
use std::path::Path;

const MIN_SITES: usize = 128;
const MAX_BYTES: usize = 8 * 1024 * 1024;

pub(super) struct Snapshot {
    store: Store,
    key: String,
}

impl Snapshot {
    pub(super) fn open(root: &Path, project: &Project, sources: &Sources) -> Option<Self> {
        if !project
            .macros
            .iter()
            .any(|m| matches!(m.kind, MacroKind::Pattern(_)))
        {
            return None;
        }
        // A cheap filter only. Comments and other directives can make us
        // probe a missing snapshot but never authorize an expansion hit.
        sources
            .files
            .iter()
            .flat_map(|file| file.text.bytes())
            .filter(|&byte| byte == b'#')
            .nth(MIN_SITES - 1)?;
        let mut hash = blake3::Hasher::new();
        hash.update(b"hue-pattern-v1");
        hash.update(env!("HUE_PROOF_BUILD").as_bytes());
        hash.update(&[
            project.source_os as u8,
        project.shader_backend.key(),
            project.c_abi as u8,
            project.target as u8,
        ]);
        hash.update(&crate::target::feature_key(project.external_target.as_ref(), project.target, project.firmware));
        // Source order binds all origin spans. Paths may relocate.
        hash.update(&sources.files.len().to_le_bytes());
        for file in &sources.files {
            hash.update(&file.text.len().to_le_bytes());
            hash.update(file.text.as_bytes());
        }
        for (id, entry) in project.macros.iter().enumerate() {
            if let MacroKind::Pattern(decl) = &entry.kind {
                let identity = (id, entry.span, project.qualified_module(entry.module), decl);
                let bytes = codec().serialize(&identity).ok()?;
                hash.update(&bytes.len().to_le_bytes());
                hash.update(&bytes);
            }
        }
        Some(Self {
            store: Store::open(root, "patterns-v1", "mac").ok()?,
            key: hash.finalize().to_hex().to_string(),
        })
    }

    pub(super) fn restore(&self, project: &Project, cache: &mut ExpansionCache) {
        let Some(bytes) = self.store.restore(&self.key) else {
            return;
        };
        if bytes.len() > MAX_BYTES {
            return;
        }
        let Ok(sites) = codec().deserialize::<Vec<(Span, PatternSite)>>(&bytes) else {
            return;
        };
        if !(MIN_SITES..=MAX_INVOCATIONS).contains(&sites.len()) {
            return;
        }
        let mut restored = HashMap::with_capacity(sites.len());
        for (invocation, site) in sites {
            let Some(MacroEntry {
                kind: MacroKind::Pattern(declaration),
                ..
            }) = project.macros.get(site.macro_id)
            else {
                return;
            };
            let cached = CachedExpansion {
                declaration: declaration.clone(),
                restored: true,
                site,
            };
            if restored.insert(invocation, cached).is_some() {
                return;
            }
        }
        cache.sites = restored;
    }

    pub(super) fn publish(&self, cache: &ExpansionCache) {
        if cache.sites.len() < MIN_SITES {
            return;
        }
        let mut sites: Vec<_> = cache
            .sites
            .iter()
            .map(|(span, cached)| (*span, &cached.site))
            .collect();
        sites.sort_unstable_by_key(|(s, _)| (s.file, s.start, s.end));
        if let Ok(bytes) = codec().serialize(&sites) {
            let _ = self.store.store(&self.key, &bytes);
        }
    }
}

fn codec() -> impl Options {
    bincode::DefaultOptions::new()
        .with_limit(MAX_BYTES as u64)
        .reject_trailing_bytes()
}
