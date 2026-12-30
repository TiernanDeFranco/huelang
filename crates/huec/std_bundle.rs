//! Keep the compiler's std identity and the portable payload in lockstep.
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io, path::Path};

pub fn snapshot(root: &Path) -> io::Result<(String, BTreeMap<String, Vec<u8>>)> {
    fn collect(dir: &Path, prefix: &str, files: &mut BTreeMap<String, Vec<u8>>) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| io::Error::other("non-UTF-8 bundled std path"))?;
            let key = format!("{prefix}{name}");
            if kind.is_dir() {
                collect(&path, &format!("{key}/"), files)?;
            } else if kind.is_file()
                && (matches!(
                    path.extension().and_then(|s| s.to_str()),
                    Some("hue" | "huesl" | "c" | "cpp" | "def" | "h" | "m" | "inc" | "S" | "md")
                ) || matches!(
                    name.as_str(),
                    "COPYING" | "LICENSE" | "LICENSE.txt" | "README"
                ))
            {
                files.insert(key, fs::read(path)?);
            }
        }
        Ok(())
    }
    let mut files = BTreeMap::new();
    collect(root, "", &mut files)?;
    if !files.contains_key("lib.hue") {
        return Err(io::Error::other("missing std entry lib.hue"));
    }
    let mut hash = Sha256::new();
    for (name, bytes) in &files {
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    Ok((format!("{:x}", hash.finalize()), files))
}
