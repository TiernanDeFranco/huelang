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
    pub span: Span,
    pub sha256: String,
    pub bytes: Vec<u8>,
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
    if assets.len() == MAX_ASSETS {
        return Err(error(format!(
            "project can declare at most {MAX_ASSETS} assets"
        )));
    }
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
    let remaining = MAX_BYTES
        - assets
            .values()
            .map(|asset| asset.bytes.len())
            .sum::<usize>();
    let mut bytes = Vec::new();
    File::open(canonical)
        .and_then(|file| file.take((remaining + 1) as u64).read_to_end(&mut bytes))
        .map_err(|cause| error(format!("cannot read asset '{}': {cause}", path.display())))?;
    if bytes.len() > remaining {
        return Err(error(format!(
            "declared assets exceed the total {MAX_BYTES}-byte budget"
        )));
    }
    Ok((
        name.clone(),
        Asset {
            path: path.to_path_buf(),
            span,
            sha256: format!("{:x}", Sha256::digest(&bytes)),
            bytes,
        },
    ))
}
