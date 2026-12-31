use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::diag::{Diagnostic, Related, Span};
use crate::syntax::{AssignOp, Expr, ExprKind};

const MAX_ASSETS: usize = 64;
const MAX_BYTES: usize = 1024 * 1024;

#[derive(Debug)]
pub struct Asset {
    pub path: PathBuf,
    // Internal identity: never used as a source-facing diagnostic path.
    canonical: PathBuf,
    pub span: Span,
    pub sha256: String,
    pub bytes: std::sync::Arc<[u8]>,
}

pub(super) fn load(
    entry: &Path,
    assets: &BTreeMap<String, Asset>,
    argument: &Expr,
    span: Span,
) -> Result<(String, Asset), Box<Diagnostic>> {
    let error = |message| Box::new(Diagnostic::error("HUE-X016", message, span));
    let ExprKind::Assign(AssignOp::Set, name, path) = &argument.kind else {
        return Err(error("expected #[asset(name = \"file\")]".into()));
    };
    let (ExprKind::Path(name), ExprKind::Text(path)) = (&name.kind, &path.kind) else {
        return Err(error(
            "asset needs a single name and a literal file path".into(),
        ));
    };
    let [name] = name.as_slice() else {
        return Err(error("asset needs a single, unqualified name".into()));
    };
    if let Some(previous) = assets.get(name) {
        let mut diagnostic = error(format!("asset '{name}' is already declared"));
        diagnostic.related.push(Related {
            span: previous.span,
            message: "First declaration is here".into(),
        });
        return Err(diagnostic);
    }
    Ok((name.clone(), load_path(entry, assets, path, span)?))
}

/// Explicit source-literal includes and named declarations share every path,
/// file-kind and project-wide size/count limitation.
pub(super) fn load_path(
    entry: &Path, assets: &BTreeMap<String, Asset>, path: &str, span: Span,
) -> Result<Asset, Box<Diagnostic>> {
    let error = |message| Box::new(Diagnostic::error("HUE-X016", message, span));
    let path = Path::new(path);
    if path.as_os_str().is_empty() || !path.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(error("asset path must be relative to the entry file directory and contain no parent components".into()));
    }
    let root = entry
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let canonical = fs::canonicalize(root)
        .and_then(|root| {
            let candidate = fs::canonicalize(root.join(path))?;
            if !candidate.starts_with(root) || !fs::metadata(&candidate)?.is_file() {
                return Err(std::io::Error::other(
                    "expected a regular file inside the entry directory",
                ));
            }
            Ok(candidate)
        })
        .map_err(|cause| {
            error(format!(
                "cannot resolve asset '{}': {cause}",
                path.display()
            ))
        })?;
    // Distinct aliases resolving to the same canonical file reuse exactly
    // the first byte snapshot in this check and do not consume more budget.
    if assets.len() >= 4096 {
        return Err(error("project can declare at most 4096 asset aliases".into()));
    }
    if let Some(previous) = assets.values().find(|asset| asset.canonical == canonical) {
        return Ok(Asset {
            path: path.to_path_buf(), canonical, span,
            sha256: previous.sha256.clone(), bytes: previous.bytes.clone(),
        });
    }
    let unique: BTreeMap<_, _> = assets.values().map(|asset| (&asset.canonical, asset.bytes.len())).collect();
    if unique.len() >= MAX_ASSETS {
        return Err(error(format!("project can declare at most {MAX_ASSETS} distinct assets")));
    }
    let remaining = MAX_BYTES - unique.values().sum::<usize>();
    let mut bytes = Vec::new();
    File::open(&canonical)
        .and_then(|file| {
            if !file.metadata()?.is_file() { return Err(std::io::Error::other("expected a regular file")); }
            file.take((remaining + 1) as u64).read_to_end(&mut bytes)
        })
        .map_err(|cause| error(format!("cannot read asset '{}': {cause}", path.display())))?;
    if bytes.len() > remaining {
        return Err(error(format!(
            "declared assets exceed the total {MAX_BYTES}-byte budget"
        )));
    }
    Ok(Asset {
        path: path.to_path_buf(),
        canonical,
        span,
        sha256: format!("{:x}", Sha256::digest(&bytes)),
        bytes: bytes.into(),
    })
}
