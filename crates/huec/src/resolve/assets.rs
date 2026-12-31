use std::collections::BTreeMap;
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::diag::{Diagnostic, Related, Span};
use crate::syntax::{AssignOp, Expr, ExprKind};
use super::source::FileIdentity;

const DEFAULT_ASSETS: usize = 64;
const DEFAULT_BYTES: usize = 1024 * 1024;
const MAX_ASSETS: usize = 4096;
const MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_ALIASES: usize = 4096;

/// Entry-package input quota. Construct through `new` to preserve hard limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssetLimits {
    files: usize,
    bytes: usize,
}

impl Default for AssetLimits {
    fn default() -> Self { Self { files: DEFAULT_ASSETS, bytes: DEFAULT_BYTES } }
}

impl AssetLimits {
    pub fn new(files: usize, bytes: usize) -> Result<Self, &'static str> {
        if !(1..=MAX_ASSETS).contains(&files) {
            return Err("build.asset_files must be between 1 and 4096");
        }
        if !(1..=MAX_BYTES).contains(&bytes) {
            return Err("build.asset_bytes must be between 1 and 268435456");
        }
        Ok(Self { files, bytes })
    }
    pub fn files(self) -> usize { self.files }
    pub fn bytes(self) -> usize { self.bytes }
}

/// Mutable during discovery/staging, read-only to later phases. One canonical
/// path owns one snapshot and quota charge; aliases never reread an input.
#[derive(Debug, Default)]
pub struct AssetInputs {
    limits: AssetLimits,
    aliases: BTreeMap<String, Asset>,
    canonical: BTreeMap<PathBuf, String>,
    literal_paths: BTreeMap<std::ffi::OsString, String>,
    used_bytes: usize,
}

// Preserve the read-only asset manifest API; mutation must update all indices.
impl std::ops::Deref for AssetInputs {
    type Target = BTreeMap<String, Asset>;
    fn deref(&self) -> &Self::Target { &self.aliases }
}

impl AssetInputs {
    pub(super) fn new(limits: AssetLimits) -> Self { Self { limits, ..Self::default() } }
    pub(super) fn by_path(&self, path: &str) -> Option<&Asset> {
        self.literal_paths.get(std::ffi::OsStr::new(path)).and_then(|name| self.aliases.get(name))
    }

    fn insert(&mut self, name: String, asset: Asset) -> Result<(), Box<Diagnostic>> {
        if self.aliases.contains_key(&name) {
            return Err(Box::new(Diagnostic::error("HUE-X016", "duplicate asset input name", asset.span)));
        }
        if !self.canonical.contains_key(&asset.canonical) {
            self.used_bytes = self.used_bytes.checked_add(asset.bytes.len())
                .filter(|&total| total <= self.limits.bytes)
                .ok_or_else(|| Box::new(Diagnostic::error("HUE-X016", "invalid asset quota accounting", asset.span)))?;
            self.canonical.insert(asset.canonical.clone(), name.clone());
        }
        self.literal_paths.entry(asset.path.as_os_str().to_owned()).or_insert_with(|| name.clone());
        self.aliases.insert(name, asset);
        Ok(())
    }

    pub(super) fn include(&mut self, entry: &Path, path: &str, span: Span) -> Result<(), Box<Diagnostic>> {
        if self.by_path(path).is_some() { return Ok(()); }
        let asset = load_path(entry, self, path, span)?;
        self.insert(format!("<include:{path}>"), asset)
    }
}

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
    assets: &mut AssetInputs,
    argument: &Expr,
    span: Span,
) -> Result<(), Box<Diagnostic>> {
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
    let asset = load_path(entry, assets, path, span)?;
    assets.insert(name.clone(), asset)
}

/// Explicit source-literal includes and named declarations share every path,
/// file-kind and project-wide size/count limitation.
fn load_path(
    entry: &Path, assets: &AssetInputs, path: &str, span: Span,
) -> Result<Asset, Box<Diagnostic>> {
    let error = |message| Box::new(Diagnostic::error("HUE-X016", message, span));
    let path = Path::new(path);
    if path.as_os_str().is_empty() || !path.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(error("asset path must be relative to the entry file directory and contain no parent components".into()));
    }
    if assets.len() >= MAX_ALIASES {
        return Err(error(format!("project can declare at most {MAX_ALIASES} asset aliases")));
    }
    // An already validated raw literal denotes its first immutable snapshot,
    // even if a path is removed or retargeted later in this same check. This
    // also keeps later named declarations consistent with literal includes.
    if let Some(previous) = assets.literal_paths.get(path.as_os_str()).and_then(|name| assets.get(name)) {
        return Ok(Asset {
            path: path.to_path_buf(), canonical: previous.canonical.clone(), span,
            sha256: previous.sha256.clone(), bytes: previous.bytes.clone(),
        });
    }
    let root = entry
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let root = fs::canonicalize(root)
        .map_err(|cause| error(format!("cannot resolve asset '{}': {cause}", path.display())))?;
    let requested = root.join(path);
    let canonical = fs::canonicalize(&requested)
        .and_then(|candidate| {
            if !candidate.starts_with(&root) || !fs::metadata(&candidate)?.is_file() {
                return Err(std::io::Error::other("expected a regular file inside the entry directory"));
            }
            Ok(candidate)
        })
        .map_err(|cause| error(format!("cannot resolve asset '{}': {cause}", path.display())))?;
    // Distinct aliases resolving to the same canonical file reuse exactly the
    // first byte snapshot in this check and do not consume more budget.
    if let Some(previous) = assets.canonical.get(&canonical).and_then(|name| assets.get(name)) {
        return Ok(Asset {
            path: path.to_path_buf(), canonical, span,
            sha256: previous.sha256.clone(), bytes: previous.bytes.clone(),
        });
    }
    if assets.canonical.len() >= assets.limits.files {
        return Err(error(format!("project can declare at most {} distinct assets (build.asset_files)", assets.limits.files)));
    }
    let remaining = assets.limits.bytes.checked_sub(assets.used_bytes)
        .ok_or_else(|| error("invalid asset quota accounting".into()))?;
    let too_large = || error(format!("declared assets exceed the total {}-byte budget (build.asset_bytes)", assets.limits.bytes));
    let io_error = |cause| error(format!("cannot read asset '{}': {cause}", path.display()));
    let changed = || error(format!("asset '{}' changed while reading; retry with a stable regular file", path.display()));
    let mut file = File::open(&canonical).map_err(io_error)?;
    let before = file.metadata().map_err(io_error)?;
    if !before.is_file() { return Err(error("expected a regular file".into())); }
    if before.len() > remaining as u64 { return Err(too_large()); }
    let identity = FileIdentity::of(&canonical, &file).map_err(io_error)?;
    // Check the requested path again after opening and before reading.
    if !same_path_snapshot(&requested, &canonical, &root, &identity, &before).map_err(io_error)? {
        return Err(changed());
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(before.len() as usize).map_err(|_| error("cannot reserve asset snapshot memory".into()))?;
    let mut sha = Sha256::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        // Bound the actual bytes read, even if the open regular file grows.
        let allowed = (remaining - bytes.len() + 1).min(chunk.len());
        let count = match file.read(&mut chunk[..allowed]) {
            Err(cause) if cause.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result.map_err(io_error)?,
        };
        if count == 0 { break; }
        if count > remaining - bytes.len() { return Err(too_large()); }
        // A concurrent grow must not produce an unbounded allocation.
        if bytes.len() + count > before.len() as usize { return Err(changed()); }
        sha.update(&chunk[..count]);
        bytes.extend_from_slice(&chunk[..count]);
    }
    let after = file.metadata().map_err(io_error)?;
    if bytes.len() as u64 != before.len() || !same_metadata(&before, &after).map_err(io_error)?
        || !same_path_snapshot(&requested, &canonical, &root, &identity, &after).map_err(io_error)? {
        return Err(changed());
    }
    Ok(Asset {
        path: path.to_path_buf(),
        canonical,
        span,
        sha256: format!("{:x}", sha.finalize()),
        bytes: bytes.into(),
    })
}

// This is a conservative change check around a single opened handle, not a
// lock or an adversarial path-race guarantee. Fresh checks read fresh bytes.
fn same_metadata(a: &Metadata, b: &Metadata) -> std::io::Result<bool> {
    if !a.is_file() || !b.is_file() || a.len() != b.len() || a.modified()? != b.modified()? {
        return Ok(false);
    }
    #[cfg(unix)] {
        use std::os::unix::fs::MetadataExt;
        if a.dev() != b.dev() || a.ino() != b.ino() || a.ctime() != b.ctime() || a.ctime_nsec() != b.ctime_nsec() { return Ok(false); }
    }
    #[cfg(windows)] {
        use std::os::windows::fs::MetadataExt;
        if a.creation_time() != b.creation_time() || a.last_write_time() != b.last_write_time() { return Ok(false); }
    }
    Ok(true)
}

fn same_path_snapshot(requested: &Path, canonical: &Path, root: &Path, identity: &FileIdentity, opened: &Metadata) -> std::io::Result<bool> {
    let actual = fs::canonicalize(requested)?;
    if actual != canonical || !actual.starts_with(root) || !fs::metadata(&actual)?.is_file() { return Ok(false); }
    // Reopen for identity and metadata only, never read contents again. Use the
    // same host file identity mechanism as the existing source-file loader.
    let observed = File::open(&actual)?;
    Ok(&FileIdentity::of(&actual, &observed)? == identity && same_metadata(opened, &observed.metadata()?)?)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Root(PathBuf);
    impl Root {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!("hue-asset-inputs-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
            fs::create_dir(&path).unwrap();Self(path)
        }
    }
    impl Drop for Root { fn drop(&mut self) { let _=fs::remove_dir_all(&self.0); } }

    #[test]
    fn canonical_snapshot_quota_and_alias_cap_are_independent() {
        let root=Root::new();let entry=root.0.join("main.hue");let path=root.0.join("file.bin");
        fs::write(&path,b"ab").unwrap();
        let mut assets=AssetInputs::new(AssetLimits::new(1,2).unwrap());
        let first=load_path(&entry,&assets,"file.bin",Span::default()).unwrap();
        assert_eq!(first.sha256,format!("{:x}",Sha256::digest(b"ab")));
        let data=first.bytes.clone();assets.insert("first".into(),first).unwrap();
        // A same-length edit does not alter this check's immutable first snapshot.
        fs::write(&path,b"cd").unwrap();
        for n in 1..MAX_ALIASES {
            let alias=load_path(&entry,&assets,"file.bin",Span::default()).unwrap();
            assert!(std::sync::Arc::ptr_eq(&alias.bytes,&data));
            assets.insert(format!("alias{n}"),alias).unwrap();
        }
        assert_eq!(assets.used_bytes,2);assert_eq!(assets.canonical.len(),1);assert_eq!(assets.len(),MAX_ALIASES);
        assert!(load_path(&entry,&assets,"file.bin",Span::default()).unwrap_err().message.contains("4096 asset aliases"));
        let fresh=AssetInputs::new(AssetLimits::new(1,2).unwrap());
        let replaced=load_path(&entry,&fresh,"file.bin",Span::default()).unwrap();
        assert_eq!(replaced.bytes.as_ref(),b"cd");
    }

    #[cfg(any(unix,windows))]
    #[test]
    fn same_literal_alias_keeps_first_snapshot_after_directory_retarget() {
        let root=Root::new();let entry=root.0.join("main.hue");
        let left=root.0.join("left");let right=root.0.join("right");let alias=root.0.join("alias");
        fs::create_dir(&left).unwrap();fs::create_dir(&right).unwrap();
        fs::write(left.join("data.bin"),b"ab").unwrap();fs::write(right.join("data.bin"),b"cd").unwrap();
        #[cfg(unix)] let link=|target:&Path| std::os::unix::fs::symlink(target,&alias).unwrap();
        #[cfg(windows)] let link=|target:&Path| {
            assert!(std::process::Command::new("powershell.exe").args(["-NoProfile","-NonInteractive","-Command","& { param($p,$t) New-Item -ItemType Junction -Path $p -Target $t -ErrorAction Stop | Out-Null }"]).arg(&alias).arg(target).status().unwrap().success());
        };
        #[cfg(unix)] let unlink=||fs::remove_file(&alias).unwrap();
        #[cfg(windows)] let unlink=||fs::remove_dir(&alias).unwrap();
        link(&left);
        let mut inputs=AssetInputs::new(AssetLimits::new(2,4).unwrap());
        let first=load_path(&entry,&inputs,"alias/data.bin",Span::default()).unwrap();
        let bytes=first.bytes.clone();let canonical=first.canonical.clone();inputs.insert("first".into(),first).unwrap();
        assert!(std::sync::Arc::ptr_eq(&load_path(&entry,&inputs,"left/data.bin",Span::default()).unwrap().bytes,&bytes));
        unlink();link(&right);
        let late_name=load_path(&entry,&inputs,"alias/data.bin",Span::default()).unwrap();
        assert_eq!(late_name.canonical,canonical);assert!(std::sync::Arc::ptr_eq(&late_name.bytes,&bytes));
        inputs.insert("late".into(),late_name).unwrap();
        inputs.include(&entry,"alias/data.bin",Span::default()).unwrap();
        assert_eq!(inputs.used_bytes,2);assert_eq!(inputs.canonical.len(),1);assert_eq!(inputs.len(),2);
        assert_eq!(inputs.by_path("alias/data.bin").unwrap().bytes.as_ref(),b"ab");
        let fresh=AssetInputs::new(AssetLimits::new(2,4).unwrap());
        let changed=load_path(&entry,&fresh,"alias/data.bin",Span::default()).unwrap();
        assert_ne!(changed.canonical,canonical);assert_eq!(changed.bytes.as_ref(),b"cd");
        unlink();
    }

    #[test]
    fn opened_snapshot_checks_detect_path_replacement_and_length_change() {
        let root=Root::new();let path=root.0.join("file.bin");fs::write(&path,b"ab").unwrap();
        let root_canon=fs::canonicalize(&root.0).unwrap();let canonical=fs::canonicalize(&path).unwrap();
        let open=File::open(&canonical).unwrap();let before=open.metadata().unwrap();
        let identity=FileIdentity::of(&canonical,&open).unwrap();
        assert!(same_path_snapshot(&path,&canonical,&root_canon,&identity,&before).unwrap());
        // Deterministic handle metadata change rather than timing-dependent race.
        fs::write(&path,b"abc").unwrap();
        assert!(!same_metadata(&before,&open.metadata().unwrap()).unwrap());
        assert!(!same_path_snapshot(&path,&canonical,&root_canon,&identity,&before).unwrap());
        // Replacing the pathname with a different object of the same length is
        // rejected when stable file identities are available on this filesystem.
        if matches!(identity,FileIdentity::Handle{..}) {
            let after=open.metadata().unwrap();fs::rename(&path,root.0.join("old.bin")).unwrap();fs::write(&path,b"abc").unwrap();
            assert!(!same_path_snapshot(&path,&canonical,&root_canon,&identity,&after).unwrap());
        }
    }
}
