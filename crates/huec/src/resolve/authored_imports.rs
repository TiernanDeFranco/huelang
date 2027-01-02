//! Exact parsed authored imports, deliberately before package/name resolution.
use super::{Project, TargetKind};
use crate::{diag::{Diagnostic, Sources}, shader::ShaderBackend, syntax::{self, Item, ItemKind},
    target::{ExternalTarget, FirmwareTarget, SourceOs}};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Lex and parse one standalone source entry with the same target projection
/// as ordinary standalone compilation. This never loads its dependencies,
/// runs macro expansions, or classifies imports into resolved namespaces.
pub fn authored_imports(
    sources: &Sources, file: usize, os: SourceOs,
    external: Option<&ExternalTarget>, firmware: Option<FirmwareTarget>,
    shader: Option<&ShaderBackend>,
) -> (Value, Vec<Diagnostic>) {
    authored_imports_impl(sources, file, os, external, firmware, shader, None)
}

/// Batch clients may bound encoded metadata without truncating a successful
/// authored graph. Ordinary single-file parsing retains its existing behavior.
pub fn authored_imports_bounded(
    sources: &Sources, file: usize, os: SourceOs,
    external: Option<&ExternalTarget>, firmware: Option<FirmwareTarget>,
    shader: Option<&ShaderBackend>, max_metadata_bytes: usize,
) -> (Value, Vec<Diagnostic>) {
    authored_imports_impl(sources, file, os, external, firmware, shader, Some(max_metadata_bytes))
}

fn authored_imports_impl(
    sources: &Sources, file: usize, os: SourceOs,
    external: Option<&ExternalTarget>, firmware: Option<FirmwareTarget>,
    shader: Option<&ShaderBackend>, mut remaining: Option<usize>,
) -> (Value, Vec<Diagnostic>) {
    let bounded = remaining.is_some();
    let target = firmware.map(|_| TargetKind::Freestanding)
        .or(external.map(|t| t.environment));
    let default_metal = shader.is_none()
        && cfg!(all(target_os="macos", target_arch="aarch64"))
        && os == SourceOs::Macos && external.is_none() && firmware.is_none();
    let mut project = Project {
        source_os: if target == Some(TargetKind::Freestanding) { SourceOs::Other } else { os },
        target: target.unwrap_or_default(),
        external_target: external.cloned(),
        firmware,
        shader_backend: if default_metal { ShaderBackend::Metal } else { shader.cloned().unwrap_or_default() },
        ..Project::default()
    };
    let text = &sources.files[file].text;
    let (tokens, mut diagnostics) = syntax::lex(file, text);
    let parsed = syntax::parse_entry_declarations(
        &tokens, text, &mut project, target.is_none(), default_metal, true,
    );
    diagnostics.extend(parsed.errors);
    let mut imports = Vec::new();
    if diagnostics.is_empty() {
        for item in &parsed.body.items {
            if !collect(item, &parsed.authored_scoped_imports, sources, &mut imports, &mut remaining) {
                imports.clear();
                diagnostics.push(Diagnostic::error("HUE-I002", "Authored import metadata exceeds the batch output budget", item.span));
                break;
            }
        }
        imports.sort_by_key(|(start, end, _)| (*start, *end));
    }
    let complete = diagnostics.is_empty();
    // Batch failure is atomic and fail-fast; one diagnostic is sufficient,
    // and avoids repeating arbitrarily long source lines for every error.
    if bounded { diagnostics.truncate(1); }
    (json!({
        "schema": 1,
        "ok": complete,
        "source": sources.files[file].path,
        "projection": {
            "os": project.source_os.name(),
            "environment": if project.target==TargetKind::Freestanding {"freestanding"} else {"hosted"},
            "shader_backend": project.shader_backend.name(),
            "target_name": external.and_then(|target| target.name.as_deref()),
            "features": external.map(|target| target.features.iter().collect::<Vec<_>>()).unwrap_or_default(),
            "firmware": firmware.map(|target| target.name()),
        },
        "resolution": "not_performed",
        "macro_expansion": "not_performed",
        "staging_present": parsed.has_staging,
        "imports": imports.into_iter().map(|(_,_,entry)| entry).collect::<Vec<_>>(),
        "diagnostics": diagnostics.iter().map(|d| d.json(sources)).collect::<Vec<_>>(),
    }), diagnostics)
}

type Scoped = BTreeMap<(usize,usize), (Vec<String>, Option<String>)>;

fn collect(item: &Item, scoped: &Scoped, sources: &Sources, out: &mut Vec<(usize,usize,Value)>, remaining: &mut Option<usize>) -> bool {
    let span = item.span;
    let key = (span.start, span.end);
    let mut entry = match &item.kind {
        ItemKind::Use { path, alias } => {
            // The ordinary AST lifts lexical imports to synthetic hidden
            // aliases. Restore the authored path and alias from the parser;
            // only surviving AST imports reach this collector.
            let authored = scoped.get(&key);
            let (path, alias) = authored.map(|(p,a)| (p,a)).unwrap_or((path,alias));
            json!({
                "kind": "use",
                "path": path,
                "alias": alias,
                "binding": alias.as_deref().or_else(|| path.last().map(String::as_str).filter(|n| *n!="*")),
                "scope": if authored.is_some() {"block"} else {"module"},
                "namespace_candidates": ["value", "macro"],
            })
        }
        ItemKind::CImport { path, .. } => json!({
            "kind": "c_import", "file": path, "scope": "module",
            "namespace_candidates": ["c"],
        }),
        ItemKind::UseImpl { trait_ty, target } => {
            let text = &sources.files[span.file].text;
            // Structured parser spans, not a scan of source text.
            json!({"kind":"use_impl", "scope":"module",
                "trait": &text[trait_ty.span.start..trait_ty.span.end],
                "receiver": &text[target.span.start..target.span.end],
                "namespace_candidates":["implementation"]})
        }
        ItemKind::UseGroup(items) | ItemKind::Ffi(items) => {
            return items.iter().all(|i| collect(i, scoped, sources, out, remaining));
        }
        ItemKind::Attributed { item, .. } => return collect(item, scoped, sources, out, remaining),
        _ => return true,
    };
    entry["visibility"] = json!(item.visibility);
    entry["span"] = json!({"start":span.start,"end":span.end});
    entry["location"] = sources.location(span);
    if let Some(bytes) = remaining.as_mut() {
        // Include the array separator in the upper bound. Check before
        // retaining the entry (source-line text may be repeated).
        let cost = serde_json::to_vec(&entry).expect("serialize import").len().saturating_add(1);
        if cost > *bytes { return false; }
        *bytes -= cost;
    }
    out.push((span.start, span.end, entry));
    true
}
