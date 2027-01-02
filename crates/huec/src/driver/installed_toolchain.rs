//! Install a user-selected, complete local portable package. No downloads,
//! arbitrary PATH edits, or trust in a source checkout.
use object::{Architecture, BinaryFormat, Object, ObjectKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};
#[path = "../../std_bundle.rs"]
mod std_bundle;

const MAX_FILES: usize = 32_768;
const MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_FILE: u64 = 512 * 1024 * 1024;
const MAX_DEPTH: usize = 32;
const EXE: &str = if cfg!(windows) { "hue.exe" } else { "hue" };
const SHIM: &str = if cfg!(windows) { "hue.cmd" } else { "hue" };
type Result<T> = std::result::Result<T, String>;
fn ioerr<T>(r: io::Result<T>) -> Result<T> {
    r.map_err(|e| e.to_string())
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn id_ok(s: &str) -> bool {
    s.split_once('-').is_some_and(|(a, b)| hex(a) && hex(b))
}
/// A managed portable executable carries its own data-root location. Infer
/// only the manager's exact version directory layout with a validated running
/// manifest and recognized current pointer. The executing package need not be
/// the currently activated one (an update may have occurred after launch).
fn managed_data_root(actual: &Path) -> Result<Option<PathBuf>> {
    if actual.file_name().and_then(|n| n.to_str()) != Some(EXE) {
        return Ok(None);
    }
    let Some(package) = actual.parent() else { return Ok(None) };
    let Some(id) = package.file_name().and_then(|n| n.to_str()) else { return Ok(None) };
    if !id_ok(id) || id.split_once('-').map(|(build, _)| build) != Some(env!("HUE_PROOF_BUILD")) {
        return Ok(None);
    }
    let Some(tools) = package.parent() else { return Ok(None) };
    if tools.file_name().and_then(|n| n.to_str()) != Some("toolchains") {
        return Ok(None);
    }
    let Some(root) = tools.parent() else { return Ok(None) };
    checked_dir(root)?;
    checked_dir(tools)?;
    checked_dir(package)?;
    let manifest: Value = serde_json::from_slice(&read_small(&package.join("hue-portable.json"), 64 * 1024)?)
        .map_err(|e| format!("invalid managed running manifest: {e}"))?;
    if manifest["format"] != 2 || manifest["version"] != env!("CARGO_PKG_VERSION")
        || manifest["compiler_build"] != env!("HUE_PROOF_BUILD")
        || manifest["std_sha256"] != env!("HUE_STD_SHA256") {
        return Err("managed running package manifest does not match compiler".into());
    }
    if current_id(root)?.is_none() {
        return Ok(None);
    }
    Ok(Some(root.to_owned()))
}

fn data_root() -> Result<PathBuf> {
    if let Some(root) = managed_data_root(&hue::installation::executable_path()?)? {
        return Ok(root);
    }
    let abs = |n| {
        env::var_os(n)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let p = match env::consts::OS {
        "macos" => abs("HOME").map(|p| p.join("Library/Application Support/Hue")),
        "windows" => abs("LOCALAPPDATA").map(|p| p.join("Hue")),
        "linux" => abs("XDG_DATA_HOME")
            .or_else(|| abs("HOME").map(|p| p.join(".local/share")))
            .map(|p| p.join("hue")),
        _ => None,
    };
    p.ok_or("no absolute host data directory; supply --data-root".into())
}
fn reparse(m: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        m.file_type().is_symlink()
    }
}
fn checked_dir(path: &Path) -> Result<()> {
    let m = ioerr(fs::symlink_metadata(path))?;
    if !m.is_dir() || reparse(&m) {
        return Err(format!("not a regular directory: {}", path.display()));
    }
    Ok(())
}
fn create_checked_dir(p: &Path) -> Result<()> {
    match fs::create_dir(p) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.to_string()),
    }
    checked_dir(p)
}
/// Canonicalize the existing prefix, do not create directories for status.
/// Subsequent managed root children must themselves be non-reparse directories.
fn normalize_root(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute()
        || path.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err("--data-root must be an absolute normalized path".into());
    }
    let mut cur = path;
    let mut tail = Vec::new();
    loop {
        match fs::symlink_metadata(cur) {
            Ok(m) => {
                if reparse(&m) || !m.is_dir() {
                    return Err(format!(
                        "not a regular data-root ancestor: {}",
                        cur.display()
                    ));
                }
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                tail.push(cur.file_name().ok_or("missing data root")?);
                cur = cur.parent().ok_or("missing data-root ancestor")?;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    let mut out = ioerr(cur.canonicalize())?;
    for n in tail.into_iter().rev() {
        out.push(n)
    }
    Ok(out)
}
fn safe_name(s: &str) -> bool {
    // Portable package names are ASCII. In particular no Windows stream,
    // reserved device name, trailing dot, or case-folded alias.
    let stem = s.split('.').next().unwrap_or("").to_ascii_lowercase();
    !s.is_empty()
        && s.len() <= 200
        && s != "."
        && s != ".."
        && !s.ends_with('.')
        && !s.ends_with(' ')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-() ".contains(&b))
        && ![
            "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7",
            "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
        ]
        .contains(&stem.as_str())
}
fn mode(m: &Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode() & 0o777
    }
    #[cfg(not(unix))]
    {
        let _ = m;
        0
    }
}
fn same_observed_file(a: &Metadata, b: &Metadata) -> bool {
    if !(a.is_file()
        && b.is_file()
        && !reparse(a)
        && !reparse(b)
        && a.len() == b.len()
        && a.modified().ok() == b.modified().ok()
        && a.modified().is_ok()
        && mode(a) == mode(b))
    {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev()
            && a.ino() == b.ino()
            && a.ctime() == b.ctime()
            && a.ctime_nsec() == b.ctime_nsec()
            && a.mtime() == b.mtime()
            && a.mtime_nsec() == b.mtime_nsec()
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        a.creation_time() == b.creation_time()
            && a.last_write_time() == b.last_write_time()
            && a.file_attributes() == b.file_attributes()
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}
fn open_regular(path: &Path) -> Result<(File, Metadata)> {
    let before = ioerr(fs::symlink_metadata(path))?;
    if !before.is_file() || reparse(&before) || before.len() > MAX_FILE {
        return Err(format!("unsupported package file: {}", path.display()));
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(0x100);
    } // O_NOFOLLOW
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(0x20000);
    } // O_NOFOLLOW
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(0x00200000);
    } // FILE_FLAG_OPEN_REPARSE_POINT
    let f = ioerr(opts.open(path))?;
    let actual = ioerr(f.metadata())?;
    if !same_observed_file(&before, &actual) {
        return Err("package changed while opening input".into());
    }
    Ok((f, before))
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    len: u64,
    mode: u32,
    sha256: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Inventory {
    directories: BTreeSet<String>,
    files: BTreeMap<String, Entry>,
}
fn read_file(path: &Path, mut copy: Option<&mut File>) -> Result<Entry> {
    let (mut f, before) = open_regular(path)?;
    let mut h = Sha256::new();
    let mut count = 0u64;
    let mut buf = [0u8; 65536];
    loop {
        let n = ioerr(f.read(&mut buf))?;
        if n == 0 {
            break;
        }
        count = count.checked_add(n as u64).ok_or("package size overflow")?;
        if count > before.len() {
            return Err("package grew during read".into());
        }
        h.update(&buf[..n]);
        if let Some(w) = copy.as_mut() {
            ioerr(w.write_all(&buf[..n]))?;
        }
    }
    if count != before.len()
        || !same_observed_file(&before, &ioerr(f.metadata())?)
        || !same_observed_file(&before, &ioerr(fs::symlink_metadata(path))?)
    {
        return Err("package changed during read".into());
    }
    Ok(Entry {
        len: count,
        mode: mode(&before),
        sha256: format!("{:x}", h.finalize()),
    })
}
fn inventory(root: &Path) -> Result<Inventory> {
    fn walk(
        root: &Path,
        rel: &str,
        depth: usize,
        inv: &mut Inventory,
        total: &mut u64,
        aliases: &mut BTreeSet<String>,
    ) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err("package nesting limit exceeded".into());
        }
        let dir = root.join(rel);
        checked_dir(&dir)?;
        for item in ioerr(fs::read_dir(&dir))? {
            let item = ioerr(item)?;
            let n = item
                .file_name()
                .into_string()
                .map_err(|_| "non-UTF-8 package name")?;
            if !safe_name(&n) {
                return Err(format!("unsupported package name: {n}"));
            }
            let key = if rel.is_empty() {
                n
            } else {
                format!("{rel}/{n}")
            };
            if inv.files.len() + inv.directories.len() >= MAX_FILES
                || !aliases.insert(key.to_ascii_lowercase())
            {
                return Err("package entry limit or case-folded alias".into());
            }
            let m = ioerr(fs::symlink_metadata(item.path()))?;
            if reparse(&m) {
                return Err(format!("package contains a symlink/reparse entry: {key}"));
            }
            if m.is_dir() {
                inv.directories.insert(key.clone());
                walk(root, &key, depth + 1, inv, total, aliases)?;
            } else if m.is_file() {
                let entry = read_file(&item.path(), None)?;
                *total = total
                    .checked_add(entry.len)
                    .ok_or("package total overflow")?;
                if *total > MAX_BYTES {
                    return Err("package total limit exceeded".into());
                }
                inv.files.insert(key, entry);
            } else {
                return Err(format!("package contains a special file: {key}"));
            }
        }
        Ok(())
    }
    let mut inv = Inventory {
        directories: BTreeSet::new(),
        files: BTreeMap::new(),
    };
    walk(root, "", 0, &mut inv, &mut 0, &mut BTreeSet::new())?;
    Ok(inv)
}
fn copy_inventory(src: &Path, dst: &Path, inv: &Inventory) -> Result<()> {
    for n in &inv.directories {
        create_checked_dir(&dst.join(n))?;
    }
    for (n, expected) in &inv.files {
        let dest = dst.join(n);
        let mut f = ioerr(OpenOptions::new().write(true).create_new(true).open(&dest))?;
        if read_file(&src.join(n), Some(&mut f))? != *expected {
            return Err(format!("package changed since inventory: {n}"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ioerr(f.set_permissions(fs::Permissions::from_mode(expected.mode)))?;
        }
        ioerr(f.sync_all())?;
    }
    Ok(())
}
fn read_small(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let (mut f, m) = open_regular(path)?;
    if m.len() > limit {
        return Err(format!("metadata exceeds limit: {}", path.display()));
    }
    let mut b = Vec::new();
    ioerr(Read::by_ref(&mut f).take(limit + 1).read_to_end(&mut b))?;
    if b.len() as u64 != m.len() || !same_observed_file(&m, &ioerr(f.metadata())?) {
        return Err("metadata changed while reading".into());
    }
    Ok(b)
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Manifest {
    format: u32,
    version: String,
    compiler_build: String,
    std_sha256: String,
}
fn package_metadata(root: &Path, inv: &Inventory) -> Result<Manifest> {
    let b = read_small(&root.join("hue-portable.json"), 64 * 1024)?;
    let m: Manifest =
        serde_json::from_slice(&b).map_err(|e| format!("invalid portable manifest: {e}"))?;
    if m.format != 2
        || !hex(&m.compiler_build)
        || !hex(&m.std_sha256)
        || m.version.is_empty()
        || m.version.len() > 64
    {
        return Err("install requires a complete portable v2 manifest".into());
    }
    let std_path = root.join("std").join(&m.std_sha256).join("src");
    let prefix = format!("std/{}/src/", m.std_sha256);
    // Exactly the std files represented by the compiler digest. Extra
    // snapshots or unknown headers inside std could otherwise affect lookup.
    let std_bytes = inv
        .files
        .iter()
        .filter(|(k, _)| k.starts_with("std/"))
        .map(|(_, v)| v.len)
        .sum::<u64>();
    if std_bytes > 64 * 1024 * 1024 {
        return Err("bundled std exceeds install size limit".into());
    }
    let (actual, files) = ioerr(std_bundle::snapshot(&std_path))?;
    if actual != m.std_sha256
        || inv.files.keys().filter(|k| k.starts_with("std/")).any(|k| {
            !k.strip_prefix(&prefix)
                .is_some_and(|n| files.contains_key(n))
        })
        || inv.directories.iter().any(|k| {
            k.starts_with("std/")
                && k != &format!("std/{}", m.std_sha256)
                && k != &format!("std/{}/src", m.std_sha256)
                && !k.starts_with(&prefix)
        })
    {
        return Err("bundled std files do not match compiler manifest".into());
    }
    let e = inv.files.get(EXE).ok_or("portable executable missing")?;
    #[cfg(not(unix))]
    let _ = e;
    #[cfg(unix)]
    if e.mode & 0o111 == 0 {
        return Err("portable compiler is not executable".into());
    }
    let image = read_small(&root.join(EXE), MAX_FILE)?;
    let obj =
        object::File::parse(image.as_slice()).map_err(|e| format!("invalid executable: {e}"))?;
    let arch = match env::consts::ARCH {
        "aarch64" => Architecture::Aarch64,
        "x86_64" => Architecture::X86_64,
        _ => return Err("unsupported host architecture".into()),
    };
    let format = match env::consts::OS {
        "macos" => BinaryFormat::MachO,
        "windows" => BinaryFormat::Pe,
        "linux" => BinaryFormat::Elf,
        _ => return Err("unsupported host".into()),
    };
    let executable = obj.kind() == ObjectKind::Executable
        || (format == BinaryFormat::Elf && obj.kind() == ObjectKind::Dynamic && obj.entry() != 0);
    if !executable || obj.architecture() != arch || obj.format() != format {
        return Err("portable compiler does not match host executable format/architecture".into());
    }
    if cfg!(windows) {
        if env::consts::ARCH != "x86_64" {
            return Err("portable Windows compiler requires x64".into());
        }
        for n in [
            "bin/clang.exe",
            "bin/clang-23.exe",
            "bin/ld.lld.exe",
            "bin/llvm-ar.exe",
            "bin/llvm-strip.exe",
            "bin/libLLVM-23.dll",
            "bin/libclang-cpp.dll",
            "bin/libc++.dll",
            "bin/libunwind.dll",
            "bin/mingw32-common.cfg",
            "bin/x86_64-w64-windows-gnu.cfg",
            "bin/x86_64-pc-windows-gnu.cfg",
            "LICENSE.TXT",
            "lib/clang/23/lib/windows/libclang_rt.builtins-x86_64.a",
        ] {
            if !inv.files.contains_key(&format!("libexec/llvm-mingw/{n}")) {
                return Err(format!("missing bundled Windows C tool: {n}"));
            }
        }
    }
    Ok(m)
}
struct OwnedStage(PathBuf);
impl Drop for OwnedStage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn unique_stage(parent: &Path, tag: &str) -> Result<OwnedStage> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let p = parent.join(format!(".hue-{tag}-{}-{now}", std::process::id()));
    ioerr(fs::create_dir(&p))?;
    Ok(OwnedStage(p))
}
struct Lock(PathBuf);
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn install_lock(root: &Path) -> Result<Lock> {
    let p = root.join(".hue-toolchain.lock");
    let mut f=OpenOptions::new().write(true).create_new(true).open(&p).map_err(|e|format!("cannot lock toolchain data directory (existing lock must be inspected before recovery): {e}"))?;
    let lock = Lock(p);
    ioerr(writeln!(f, "{}", std::process::id()))?;
    Ok(lock)
}
fn smoke_command(exe: &Path, work: &Path) -> Command {
    let mut c = Command::new(exe);
    c.current_dir(work).stdin(Stdio::null());
    for (name, _) in env::vars_os() {
        if name.to_str().is_some_and(|s| s.starts_with("HUE_")) {
            c.env_remove(name);
        }
    }
    c.env("HUE_CACHE_DIR", "");
    c.env("TMPDIR", work);
    c.env("TMP", work);
    c.env("TEMP", work);
    #[cfg(unix)]
    {
        c.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    }
    c
}
fn smoke(root: &Path, work: &Path, m: &Manifest) -> Result<()> {
    let exe = root.join(EXE);
    let output = ioerr(
        smoke_command(&exe, work)
            .args(["--version", "--json"])
            .output(),
    )?;
    let v: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| "portable compiler version response is not JSON")?;
    if !output.status.success()
        || v["version"] != m.version
        || v["compiler_build"] != m.compiler_build
        || v["std_sha256"] != m.std_sha256
    {
        return Err("portable compiler version response does not match its manifest".into());
    }
    let source = work.join("main.hue");
    ioerr(fs::write(
        &source,
        "use std::array::get;\nfn main()->i32 { let a = [1,6,9]; get(&a,1) }\n",
    ))?;
    let verify = ioerr(
        smoke_command(&exe, work)
            .args(["check", "--clean", "--json"])
            .arg(&source)
            .output(),
    )?;
    if !verify.status.success() {
        return Err(format!(
            "portable compiler/std smoke failed: {}",
            String::from_utf8_lossy(&verify.stdout[..verify.stdout.len().min(2048)])
        ));
    }
    let app = work.join(if cfg!(windows) { "smoke.exe" } else { "smoke" });
    let native = ioerr(
        smoke_command(&exe, work)
            .args([
                "build",
                "--clean",
                "--backend",
                "c",
                "--jobs",
                "1",
                "--json",
                "--out",
            ])
            .arg(&app)
            .arg(&source)
            .output(),
    )?;
    if !native.status.success() {
        return Err(format!(
            "portable native C smoke failed: {} {}",
            String::from_utf8_lossy(&native.stdout[..native.stdout.len().min(2048)]),
            String::from_utf8_lossy(&native.stderr[..native.stderr.len().min(2048)])
        ));
    }
    if ioerr(smoke_command(&app, work).status())?.code() != Some(6) {
        return Err("portable native smoke returned wrong result".into());
    }
    Ok(())
}
#[cfg(unix)]
fn shim_target(id: &str) -> PathBuf {
    PathBuf::from("..").join("toolchains").join(id).join(EXE)
}
#[cfg(windows)]
fn shim_contents(id: &str) -> String {
    format!("@echo off\r\n\"%~dp0..\\toolchains\\{id}\\hue.exe\" %*\r\n")
}
fn current_id(data: &Path) -> Result<Option<String>> {
    let shim = data.join("bin").join(SHIM);
    match fs::symlink_metadata(&shim) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(_) => {}
    }
    checked_dir(&data.join("bin"))?;
    #[cfg(unix)]
    {
        let target = ioerr(fs::read_link(&shim))
            .map_err(|_| "refusing unrelated existing managed-bin entry")?;
        let id = target
            .parent()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .ok_or("invalid managed shim")?;
        if !id_ok(id) || target != shim_target(id) {
            return Err("refusing unrelated existing managed-bin symlink".into());
        }
        let package = data.join("toolchains").join(id);
        checked_dir(&data.join("toolchains"))?;
        checked_dir(&package)?;
        return Ok(Some(id.into()));
    }
    #[cfg(windows)]
    {
        let b = read_small(&shim, 1024)?;
        let s = std::str::from_utf8(&b).map_err(|_| "invalid managed shim")?;
        let id = s
            .strip_prefix("@echo off\r\n\"%~dp0..\\toolchains\\")
            .and_then(|s| s.strip_suffix("\\hue.exe\" %*\r\n"))
            .ok_or("refusing unrelated existing managed-bin entry")?;
        if !id_ok(id) || s != shim_contents(id) {
            return Err("invalid managed shim".into());
        }
        checked_dir(&data.join("toolchains"))?;
        checked_dir(&data.join("toolchains").join(id))?;
        return Ok(Some(id.into()));
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err("unsupported host activation".into())
    }
}
#[cfg(unix)]
fn replace_shim(from: &Path, to: &Path) -> Result<()> {
    ioerr(fs::rename(from, to))
}
#[cfg(windows)]
fn replace_shim(from: &Path, to: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }
    let from: Vec<u16> = from.as_os_str().encode_wide().chain([0]).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain([0]).collect();
    // Same-volume replacement, with write-through. Never replace an arbitrary
    // external PATH entry: only our checked managed bin path under data root.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 1 | 8) } == 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(())
}
fn activate(data: &Path, id: &str, expected: &Option<String>) -> Result<()> {
    if current_id(data)? != *expected {
        return Err("managed activation changed during install".into());
    }
    if expected.as_deref() == Some(id) {
        return Ok(());
    }
    let stage = unique_stage(&data.join("bin"), "activate")?;
    let new = stage.0.join(SHIM);
    #[cfg(unix)]
    {
        ioerr(std::os::unix::fs::symlink(shim_target(id), &new))?;
    }
    #[cfg(windows)]
    {
        let mut f = ioerr(OpenOptions::new().create_new(true).write(true).open(&new))?;
        ioerr(f.write_all(shim_contents(id).as_bytes()))?;
        ioerr(f.sync_all())?;
    }
    if current_id(data)? != *expected {
        return Err("managed activation changed during install".into());
    }
    replace_shim(&new, &data.join("bin").join(SHIM))?;
    Ok(())
}
// Publication must never replace even an empty unrelated directory.
// Fail closed on filesystems without the host's exclusive rename primitive.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn publish_new(from: &Path, to: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let a = CString::new(from.as_os_str().as_bytes()).map_err(|_| "NUL in package path")?;
    let b = CString::new(to.as_os_str().as_bytes()).map_err(|_| "NUL in package path")?;
    #[cfg(target_os = "macos")]
    let rc = {
        unsafe extern "C" {
            fn renamex_np(
                from: *const std::ffi::c_char,
                to: *const std::ffi::c_char,
                flags: u32,
            ) -> i32;
        }
        unsafe { renamex_np(a.as_ptr(), b.as_ptr(), 4) }
    };
    #[cfg(target_os = "linux")]
    let rc = {
        unsafe extern "C" {
            fn renameat2(
                olddirfd: i32,
                oldpath: *const std::ffi::c_char,
                newdirfd: i32,
                newpath: *const std::ffi::c_char,
                flags: u32,
            ) -> i32;
        }
        unsafe { renameat2(-100, a.as_ptr(), -100, b.as_ptr(), 1) }
    };
    if rc != 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(())
}
#[cfg(windows)]
fn publish_new(from: &Path, to: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }
    let from: Vec<u16> = from.as_os_str().encode_wide().chain([0]).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain([0]).collect();
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 8) } == 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(())
}
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn publish_new(_: &Path, _: &Path) -> Result<()> {
    Err("unsupported host publication".into())
}
fn install(data: &Path, source: &Path) -> Result<Value> {
    let src_meta = ioerr(fs::symlink_metadata(source))?;
    if !src_meta.is_dir() || reparse(&src_meta) {
        return Err("package must be a regular local directory".into());
    }
    let src = ioerr(source.canonicalize())?;
    if src.starts_with(data) || data.starts_with(&src) {
        return Err("package and toolchain data root overlap".into());
    }
    // Inspect package before creating managed directories/lock. The package is
    // explicitly selected local executable input; hashes provide integrity, not authenticity.
    let inv = inventory(&src)?;
    let m = package_metadata(&src, &inv)?;
    let payload = digest(&serde_json::to_vec(&inv).map_err(|e| e.to_string())?);
    let id = format!("{}-{payload}", m.compiler_build);
    ioerr(fs::create_dir_all(data))?;
    checked_dir(data)?;
    let _lock = install_lock(data)?;
    create_checked_dir(&data.join("bin"))?;
    create_checked_dir(&data.join("toolchains"))?;
    let previous = current_id(data)?;
    let tools = data.join("toolchains");
    let dest = tools.join(&id);
    let work = unique_stage(data, "smoke")?;
    let reused = match fs::symlink_metadata(&dest) {
        Ok(_) => {
            checked_dir(&dest)?;
            if inventory(&dest)? != inv || package_metadata(&dest, &inv)? != m {
                return Err("existing version inventory differs; refusing overwrite".into());
            }
            smoke(&dest, &work.0, &m)?;
            if inventory(&dest)? != inv {
                return Err("existing package changed during validation".into());
            }
            true
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let stage = unique_stage(&tools, "stage")?;
            copy_inventory(&src, &stage.0, &inv)?;
            if inventory(&stage.0)? != inv
                || inventory(&src)? != inv
                || package_metadata(&stage.0, &inv)? != m
            {
                return Err("package changed or staged inventory mismatch".into());
            }
            smoke(&stage.0, &work.0, &m)?;
            if inventory(&stage.0)? != inv || fs::symlink_metadata(&dest).is_ok() {
                return Err(
                    "staged package changed during validation or destination appeared".into(),
                );
            }
            publish_new(&stage.0, &dest)?;
            false
        }
        Err(e) => return Err(e.to_string()),
    };
    // If activation fails, the verified unused package remains available but
    // the prior managed shim remains intact. No old version is deleted.
    activate(data, &id, &previous)?;
    Ok(
        json!({"data_root":data,"version_id":id,"compiler_build":m.compiler_build,"std_sha256":m.std_sha256,
        "payload_sha256":payload,"package":dest,"command":data.join("bin").join(SHIM),"previous":previous,
        "reused":reused,"files":inv.files.len(),"bytes":inv.files.values().map(|e|e.len).sum::<u64>(),"cache":hue::installation::user_cache_root()}),
    )
}
fn status(data: &Path) -> Result<Value> {
    let actual = hue::installation::executable_path()?;
    let portable = actual
        .parent()
        .is_some_and(|p| p.join("hue-portable.json").is_file());
    let std_snapshot = if portable {
        let marker = actual.parent().unwrap().join("hue-portable.json");
        let manifest: Value = serde_json::from_slice(&read_small(&marker, 64 * 1024)?)
            .map_err(|e| format!("invalid running portable manifest: {e}"))?;
        if manifest["format"] == 2 {
            if manifest["version"] != env!("CARGO_PKG_VERSION")
                || manifest["compiler_build"] != env!("HUE_PROOF_BUILD")
                || manifest["std_sha256"] != env!("HUE_STD_SHA256")
            {
                return Err("running portable manifest does not match compiler".into());
            }
            Some(
                actual
                    .parent()
                    .unwrap()
                    .join("std")
                    .join(env!("HUE_STD_SHA256"))
                    .join("src/lib.hue"),
            )
        } else if (manifest == json!({}) || manifest["format"] == 1)
            && manifest.get("std_sha256").is_none()
            && manifest.get("compiler_build").is_none()
        {
            Some(actual.parent().unwrap().join("std/src/lib.hue"))
        } else {
            return Err("invalid running portable manifest".into());
        }
    } else {
        None
    };
    let current = current_id(data)?;
    let managed = current.as_ref().map(|id| data.join("toolchains").join(id));
    let policy = match env::consts::OS {
        "windows" => "bundled llvm-mingw",
        "macos" => "external Apple Xcode C tools and SDK",
        "linux" => "host C tools or explicitly selected target pack",
        _ => "unsupported",
    };
    let mut targets = Vec::new();
    if let Some(parent) = actual.parent() {
        let dir = parent.join("libexec/targets");
        if dir.is_dir() {
            for f in ioerr(fs::read_dir(dir))? {
                let f = ioerr(f)?;
                if f.path().extension().is_some_and(|x| x == "toml") {
                    targets.push(f.file_name().to_string_lossy().into_owned())
                }
            }
            targets.sort();
        }
    }
    Ok(
        json!({"data_root":data,"managed_current":current,"managed_package":managed,"managed_command":data.join("bin").join(SHIM),
        "running_executable":actual,"portable":portable,"running_std_snapshot":std_snapshot,"version":env!("CARGO_PKG_VERSION"),"compiler_build":env!("HUE_PROOF_BUILD"),"std_sha256":env!("HUE_STD_SHA256"),
        "host_os":env::consts::OS,"host_arch":env::consts::ARCH,"native_tool_policy":policy,"target_manifests":targets,"cache":hue::installation::user_cache_root()}),
    )
}
pub fn run(mut args: impl Iterator<Item = OsString>) -> Result<bool> {
    let action = args
        .next()
        .ok_or("toolchain expects status, install or update")?;
    if action == "--help" || action == "-h" {
        println!(
            "hue toolchain status [--data-root DIR] [--json]\nhue toolchain install|update PORTABLE_DIR [--data-root DIR] [--json]\nInstall a complete trusted local portable package; no downloads or PATH edits."
        );
        return Ok(true);
    }
    let mut source = None;
    let mut root = None;
    let mut use_json = false;
    while let Some(arg) = args.next() {
        if arg == "--data-root" {
            if root.is_some() {
                return Err("duplicate --data-root".into());
            }
            root = Some(PathBuf::from(
                args.next().ok_or("--data-root requires a directory")?,
            ));
        } else if arg == "--json" {
            if use_json {
                return Err("duplicate --json".into());
            }
            use_json = true;
        } else if arg.to_string_lossy().starts_with('-')
            || source.replace(PathBuf::from(arg)).is_some()
        {
            return Err("unexpected toolchain argument".into());
        }
    }
    let data = normalize_root(&root.map_or_else(data_root, Ok)?)?;
    let report = if action == "status" && source.is_none() {
        status(&data)?
    } else if action == "install" || action == "update" {
        install(
            &data,
            &source.ok_or("install/update requires a complete local PORTABLE_DIR")?,
        )?
    } else {
        return Err("invalid toolchain command".into());
    };
    if use_json {
        println!("{}", report);
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    }
    Ok(true)
}
