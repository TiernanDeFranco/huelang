//! Hue library packages: a fixed-order, length-delimited C header, three
//! target slices and (for dynamic packages) an x64 Windows import library.
//! V2 adds a validated data-only contract table bound to the native files.
//! No paths or commands are stored. SHA-256 detects damage, not authorship.
//! Native code and its C declarations still require a trusted publisher.

use object::{Architecture, BinaryFormat, Object, ObjectKind, ObjectSection, ObjectSymbol};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

mod bindings;
pub mod contracts;
pub mod producer_contracts;
pub use bindings::Bindings;

const MAGIC: &[u8; 8] = b"HUELIB\0\x01";
const MAGIC_V2: &[u8; 8] = b"HUELIB\0\x02";
const PREFIX_V2: usize = PREFIX + 4;
pub const MAX_CONTRACT_BYTES: usize = 4 * 1024 * 1024;
const MAX_BYTES: usize = 512 * 1024 * 1024;
const MAX_HEADER: usize = 4 * 1024 * 1024;
const PREFIX: usize = 8 + 1 + 6 * 4;
const HASH: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Static,
    Dynamic,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Dynamic => "dynamic",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Windows,
    Linux,
    Macos,
}

impl Target {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows-x64",
            Self::Linux => "linux-x64",
            Self::Macos => "macos-arm64",
        }
    }
}

const SIDECAR_FORMAT: &str = "hue-contract-sidecar-v1";
const TABLE_FORMAT: &str = "hue-contract-table-v1";

/// A manifest is deliberately not a signature or an attestation of trust. It
/// binds the table to the bytes selected for packaging, not to an author.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    format: String,
    kind: String,
    header_sha256: String,
    table_sha256: String,
    slices: Vec<SliceBinding>,
    table: contracts::Table,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SliceBinding {
    target: String,
    native_sha256: String,
    import_sha256: Option<String>,
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

impl SliceBinding {
    fn new(target: Target, data: &[u8], import: Option<&[u8]>) -> Self {
        Self {
            target: target.as_str().into(),
            native_sha256: sha(data),
            import_sha256: import.map(sha),
        }
    }
}

fn manifest_bytes(
    format: &str,
    kind: Kind,
    header: &str,
    slices: Vec<SliceBinding>,
    table: &contracts::Table,
) -> Result<Vec<u8>, String> {
    table.validate(header)?;
    let table_bytes = serde_json::to_vec(table).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(&Envelope {
        format: format.into(),
        kind: kind.as_str().into(),
        header_sha256: sha(header.as_bytes()),
        table_sha256: sha(&table_bytes),
        slices,
        table: table.clone(),
    })
    .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_CONTRACT_BYTES {
        return Err("contract metadata exceeds the 4 MiB limit".into());
    }
    Ok(bytes)
}

fn parse_manifest(bytes: &[u8], format: &str) -> Result<Envelope, String> {
    if bytes.is_empty() || bytes.len() > MAX_CONTRACT_BYTES {
        return Err("missing or oversized contract metadata".into());
    }
    let manifest: Envelope =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid contract metadata: {e}"))?;
    if manifest.format != format {
        return Err("unsupported contract metadata version".into());
    }
    Ok(manifest)
}

pub fn sidecar_path(path: &Path) -> PathBuf {
    let mut value = path.as_os_str().to_owned();
    value.push(".contracts.json");
    PathBuf::from(value)
}

/// A guard against accidentally overwriting unrelated user files. Not a trust
/// check: validation against the actual native payload happens at pack time.
pub fn generated_sidecar(bytes: &[u8]) -> bool {
    parse_manifest(bytes, SIDECAR_FORMAT).is_ok_and(|manifest| {
        manifest.slices.len() == 1
            && serde_json::to_vec(&manifest).is_ok_and(|canonical| canonical == bytes)
            && serde_json::to_vec(&manifest.table).is_ok_and(|t| sha(&t) == manifest.table_sha256)
    })
}

pub fn sidecar_bytes(
    kind: Kind,
    target: Target,
    header: &str,
    slice: &[u8],
    import_lib: Option<&[u8]>,
    table: &contracts::Table,
) -> Result<Vec<u8>, String> {
    if (target == Target::Windows && kind == Kind::Dynamic) != import_lib.is_some()
        || import_lib == Some(&[])
        || slice.is_empty()
    {
        return Err("missing or unexpected native input for contract metadata".into());
    }
    manifest_bytes(
        SIDECAR_FORMAT,
        kind,
        header,
        vec![SliceBinding::new(target, slice, import_lib)],
        table,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub kind: Kind,
    pub header: String,
    pub windows: Vec<u8>,
    pub linux: Vec<u8>,
    pub macos: Vec<u8>,
    pub import_lib: Option<Vec<u8>>,
    pub contracts: Option<contracts::Table>,
}

impl Package {
    pub fn payload(&self, target: Target) -> &[u8] {
        match target {
            Target::Windows => &self.windows,
            Target::Linux => &self.linux,
            Target::Macos => &self.macos,
        }
    }

    pub fn read(path: &Path) -> Result<Self, String> {
        Self::read_with_digest(path).map(|(package, _)| package)
    }

    pub fn read_with_digest(path: &Path) -> Result<(Self, String), String> {
        let mut bytes = Vec::new();
        if !fs::metadata(path)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?
            .is_file()
        {
            return Err(format!(
                "expected a regular .huelib file: {}",
                path.display()
            ));
        }
        let file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        if !metadata.is_file() || metadata.len() > MAX_BYTES as u64 {
            return Err(format!(
                "{} exceeds the 512 MiB .huelib limit",
                path.display()
            ));
        }
        file.take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let package =
            Self::decode(&bytes).map_err(|e| format!("invalid .huelib {}: {e}", path.display()))?;
        Ok((package, blake3::hash(&bytes).to_hex().to_string()))
    }

    pub fn write(&self, path: &Path) -> Result<(), String> {
        let bytes = self.encode()?;
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let tmp = path.with_file_name(format!(
            ".huelib-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file =
            File::create_new(&tmp).map_err(|e| format!("cannot stage {}: {e}", path.display()))?;
        let result = file.write_all(&bytes).and_then(|_| file.sync_all());
        drop(file);
        result.and_then(|_| fs::rename(&tmp, path)).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("cannot publish {}: {e}", path.display())
        })
    }

    fn parts(&self) -> [&[u8]; 6] {
        [
            self.name.as_bytes(),
            self.header.as_bytes(),
            &self.windows,
            &self.linux,
            &self.macos,
            self.import_lib.as_deref().unwrap_or_default(),
        ]
    }

    pub fn version(&self) -> u8 {
        if self.contracts.is_some() { 2 } else { 1 }
    }

    fn import_for(&self, target: Target) -> Option<&[u8]> {
        self.import_lib
            .as_deref()
            .filter(|_| target == Target::Windows)
    }

    pub fn sidecar(&self, target: Target) -> Result<Option<Vec<u8>>, String> {
        self.contracts
            .as_ref()
            .map(|table| {
                sidecar_bytes(
                    self.kind,
                    target,
                    &self.header,
                    self.payload(target),
                    self.import_for(target),
                    table,
                )
            })
            .transpose()
    }

    /// Accept a table only when all three per-target sidecars match the
    /// exact native inputs, header and one another. No textual Hue is read.
    pub fn bind_sidecars(&mut self, sidecars: [&[u8]; 3]) -> Result<(), String> {
        let table = parse_manifest(sidecars[0], SIDECAR_FORMAT)?.table;
        for (target, data) in [Target::Windows, Target::Linux, Target::Macos]
            .into_iter()
            .zip(sidecars)
        {
            if data.len() > MAX_CONTRACT_BYTES
                || data
                    != sidecar_bytes(
                        self.kind,
                        target,
                        &self.header,
                        self.payload(target),
                        self.import_for(target),
                        &table,
                    )?
            {
                return Err(format!(
                    "{} contract sidecar does not match the interface, native payload, target or shared table",
                    target.as_str()
                ));
            }
        }
        self.contracts = Some(table);
        Ok(())
    }

    fn contract_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        match &self.contracts {
            Some(table) => {
                let slices = [Target::Windows, Target::Linux, Target::Macos]
                    .into_iter()
                    .map(|target| {
                        SliceBinding::new(target, self.payload(target), self.import_for(target))
                    })
                    .collect();
                manifest_bytes(TABLE_FORMAT, self.kind, &self.header, slices, table).map(Some)
            }
            None if self.header.contains("Hue contracts required:") => Err(
                "marked Hue header requires matching contract metadata for all three native slices"
                    .into(),
            ),
            None => Ok(None),
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let metadata = self.checked_metadata()?;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(if metadata.is_some() { MAGIC_V2 } else { MAGIC });
        bytes.push(match self.kind {
            Kind::Static => 0,
            Kind::Dynamic => 1,
        });
        let parts = self.parts().into_iter().chain(metadata.as_deref());
        for part in parts.clone() {
            bytes.extend_from_slice(&(part.len() as u32).to_le_bytes());
        }
        for part in parts {
            bytes.extend_from_slice(part);
        }
        let digest = Sha256::digest(&bytes);
        bytes.extend_from_slice(&digest);
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let prefix = if bytes.starts_with(MAGIC_V2) {
            PREFIX_V2
        } else if bytes.starts_with(MAGIC) {
            PREFIX
        } else {
            return Err("bad .huelib magic, version or package size".into());
        };
        if bytes.len() > MAX_BYTES || bytes.len() < prefix + HASH {
            return Err("bad .huelib magic, version or package size".into());
        }
        let (data, digest) = bytes.split_at(bytes.len() - HASH);
        if &Sha256::digest(data)[..] != digest {
            return Err(".huelib checksum mismatch".into());
        }
        let kind = match data[8] {
            0 => Kind::Static,
            1 => Kind::Dynamic,
            _ => return Err("unsupported .huelib kind".into()),
        };
        let mut parts = [&[][..]; 7];
        let mut body = &data[prefix..];
        for (part, length) in parts.iter_mut().zip(data[9..prefix].chunks_exact(4)) {
            let len = u32::from_le_bytes(length.try_into().unwrap()) as usize;
            (*part, body) = body
                .split_at_checked(len)
                .ok_or("truncated .huelib payload")?;
        }
        if !body.is_empty() {
            return Err("unexpected trailing .huelib data".into());
        }
        let [name, header, windows, linux, macos, import_lib, metadata] = parts;
        if name.len() > 128 || header.len() > MAX_HEADER {
            return Err("oversized .huelib name or header".into());
        }
        let package = Self {
            name: std::str::from_utf8(name)
                .map_err(|_| "invalid package name encoding")?
                .into(),
            kind,
            header: std::str::from_utf8(header)
                .map_err(|_| "invalid C header encoding")?
                .into(),
            windows: windows.to_vec(),
            linux: linux.to_vec(),
            macos: macos.to_vec(),
            import_lib: (!import_lib.is_empty()).then(|| import_lib.to_vec()),
            contracts: if prefix == PREFIX_V2 {
                Some(parse_manifest(metadata, TABLE_FORMAT)?.table)
            } else {
                None
            },
        };
        // Require the exact canonical encoding, including all digests. The
        // reader must not merely trust the outer archive checksum.
        if package.checked_metadata()?.as_deref().unwrap_or_default() != metadata {
            return Err(
                "contract metadata does not match the package, signatures or native slices".into(),
            );
        }
        Ok(package)
    }

    pub fn validate(&self) -> Result<(), String> {
        self.checked_metadata().map(|_| ())
    }

    fn checked_metadata(&self) -> Result<Option<Vec<u8>>, String> {
        let prefix = if self.contracts.is_some() {
            PREFIX_V2
        } else {
            PREFIX
        };
        let size = self.parts().iter().try_fold(prefix + HASH, |total, part| {
            total
                .checked_add(part.len())
                .filter(|&n| n <= MAX_BYTES)
                .ok_or(".huelib exceeds the 512 MiB limit")
        })?;
        validate_name(&self.name)?;
        let exports = public_functions(&self.header)?;
        match (self.kind, self.import_lib.as_deref()) {
            (Kind::Static, Some(_)) => {
                return Err("static .huelib cannot contain an import library".into());
            }
            (Kind::Dynamic, None | Some([])) => {
                return Err("dynamic .huelib requires a Windows import library".into());
            }
            _ => {}
        }
        for target in [Target::Windows, Target::Linux, Target::Macos] {
            let data = self.payload(target);
            if data.is_empty() {
                return Err(format!("missing required {} slice", target.as_str()));
            }
            let result = match self.kind {
                Kind::Static => validate_archive(data, target, None, &exports),
                Kind::Dynamic => validate_dynamic(data, target, &self.name, &exports),
            };
            result.map_err(|err| format!("{} {}: {err}", target.as_str(), self.kind.as_str()))?;
        }
        if let Some(import_lib) = &self.import_lib {
            validate_archive(
                import_lib,
                Target::Windows,
                Some(&format!("{}.dll", self.name)),
                &exports,
            )
            .map_err(|err| format!("windows-x64 import library: {err}"))?;
        }
        let metadata = self.contract_bytes()?;
        if metadata
            .as_ref()
            .is_some_and(|bytes| bytes.len() > MAX_BYTES - size)
        {
            return Err(".huelib exceeds the 512 MiB limit".into());
        }
        Ok(metadata)
    }
}

fn identifier(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn validate_name(name: &str) -> Result<(), String> {
    // The name becomes part of extracted native filenames, even on Windows.
    let upper = name.to_ascii_uppercase();
    let device = matches!(upper.as_str(), "AUX" | "CON" | "NUL" | "PRN")
        || (matches!(upper.get(..3), Some("COM" | "LPT"))
            && matches!(upper.as_bytes().get(3..), Some([b'0'..=b'9'])));
    if name.len() > 128 || !identifier(name) || device {
        return Err(
            "invalid .huelib name: expected a portable identifier of at most 128 bytes".into(),
        );
    }
    Ok(())
}

/// V1 stores the generated C interface, not arbitrary C programs. Each
/// public function has a single-line prototype. Check those external names;
/// binaries cannot independently prove C types, ownership or semantics.
fn public_functions(header: &str) -> Result<BTreeSet<&str>, String> {
    if header.len() > MAX_HEADER || header.contains('\0') {
        return Err("invalid or oversized .huelib C header".into());
    }
    let mut names = BTreeSet::new();
    for line in header.lines().map(str::trim) {
        if line.starts_with(['#', '/'])
            || line.starts_with("_Static_assert")
            || line.starts_with("static_assert")
            || line.starts_with("HUE_STATIC_ASSERT(")
            || !line.ends_with(");")
        {
            continue;
        }
        let Some((decl, _)) = line.split_once('(') else {
            return Err("invalid C prototype in .huelib header".into());
        };
        let name = decl
            .trim_end()
            .rsplit(|c: char| c.is_ascii_whitespace() || c == '*')
            .next()
            .unwrap_or("");
        if name == decl || !identifier(name) || !names.insert(name) {
            return Err(format!(
                "invalid or duplicate .huelib function declaration '{name}'"
            ));
        }
    }
    if names.is_empty() {
        return Err(".huelib header requires at least one generated C function prototype".into());
    }
    Ok(names)
}

fn check_object(file: &object::File<'_>, target: Target, kind: ObjectKind) -> Result<(), String> {
    let (format, arch) = match target {
        Target::Windows if kind == ObjectKind::Dynamic => (BinaryFormat::Pe, Architecture::X86_64),
        Target::Windows => (BinaryFormat::Coff, Architecture::X86_64),
        Target::Linux => (BinaryFormat::Elf, Architecture::X86_64),
        Target::Macos => (BinaryFormat::MachO, Architecture::Aarch64),
    };
    if file.format() != format
        || file.architecture() != arch
        || file.kind() != kind
        || !file.is_little_endian()
        || (format != BinaryFormat::Coff && !file.is_64())
    {
        return Err(format!(
            "expected {arch:?} {format:?} {kind:?}, found {:?} {:?} {:?}",
            file.architecture(),
            file.format(),
            file.kind()
        ));
    }
    if let object::File::Elf64(elf) = file
        && !matches!(
            elf.elf_header().e_ident.os_abi,
            object::elf::ELFOSABI_SYSV | object::elf::ELFOSABI_LINUX
        )
    {
        return Err("expected a Linux-compatible ELF ABI".into());
    }
    if let object::File::MachO64(mach) = file {
        let (version, _) = mach
            .build_version()
            .map_err(|e| e.to_string())?
            .ok_or("missing macOS build-version command")?;
        if version.platform.get(mach.endian()) != object::macho::PLATFORM_MACOS {
            return Err("expected a macOS target, not another Apple platform".into());
        }
    }
    Ok(())
}

fn mark_symbol(missing: &mut BTreeSet<&str>, target: Target, symbol: &[u8]) {
    if let Ok(name) = std::str::from_utf8(symbol) {
        if target == Target::Macos {
            if let Some(base) = name.strip_prefix('_') {
                missing.remove(base);
            }
        } else {
            missing.remove(name);
        }
    }
}

fn require_all(missing: BTreeSet<&str>) -> Result<(), String> {
    if let Some(name) = missing.first() {
        return Err(format!(
            "missing public symbol '{name}' declared by the C header"
        ));
    }
    Ok(())
}

fn validate_dynamic(
    data: &[u8],
    target: Target,
    name: &str,
    exports: &BTreeSet<&str>,
) -> Result<(), String> {
    let file = object::File::parse(data).map_err(|e| e.to_string())?;
    check_object(&file, target, ObjectKind::Dynamic)?;
    if let object::File::Elf64(elf) = &file {
        use object::read::elf::ProgramHeader;
        let table = elf.elf_dynamic_table().map_err(|e| e.to_string())?;
        if table.is_empty()
            || elf
                .elf_program_headers()
                .iter()
                .any(|p| p.p_type(elf.endian()) == object::elf::PT_INTERP)
        {
            return Err("expected a shared library, not a PIE executable".into());
        }
        let expected = format!("lib{name}.so");
        for item in table.iter() {
            if item.tag == object::elf::DT_SONAME
                && table.string(item).map_err(|e| e.to_string())? != expected.as_bytes()
            {
                return Err(format!("Linux SONAME must be '{expected}'"));
            }
            if item.tag == object::elf::DT_FLAGS_1 && item.val & 0x0800_0000 != 0 {
                return Err("an ELF PIE executable is not a shared library".into());
            }
        }
    }
    if let object::File::MachO64(mach) = &file {
        let mut commands = mach.macho_load_commands().map_err(|e| e.to_string())?;
        let expected = format!("@rpath/lib{name}.dylib");
        let mut found = false;
        while let Some(command) = commands.next().map_err(|e| e.to_string())? {
            if command.cmd() == object::macho::LC_ID_DYLIB {
                let dylib: &object::macho::DylibCommand<_> =
                    command.data().map_err(|e| e.to_string())?;
                if found
                    || command
                        .string(mach.endian(), dylib.dylib.name)
                        .map_err(|e| e.to_string())?
                        != expected.as_bytes()
                {
                    return Err(format!("macOS install name must be '{expected}'"));
                }
                found = true;
            }
        }
        if !found {
            return Err("missing macOS install name".into());
        }
    }
    let mut missing = exports.clone();
    for export in file.exports().map_err(|e| e.to_string())? {
        let export = export.map_err(|e| e.to_string())?;
        if let object::NameOrOrdinal::Name(symbol) = export.name()
            && let object::ExportTarget::Address { address } = export.target()
            && file.sections().any(|section| {
                section.kind() == object::SectionKind::Text
                    && address
                        .checked_sub(section.address())
                        .is_some_and(|offset| offset < section.size())
            })
        {
            mark_symbol(&mut missing, target, symbol);
        }
    }
    require_all(missing)
}

fn validate_archive(
    data: &[u8],
    target: Target,
    dll: Option<&str>,
    exports: &BTreeSet<&str>,
) -> Result<(), String> {
    use object::read::{
        archive::ArchiveFile,
        coff::{ImportFile, ImportName, ImportType},
    };
    if !data.starts_with(b"!<arch>\n") {
        return Err(
            "expected a self-contained native archive, not a thin archive or raw object".into(),
        );
    }
    let archive = ArchiveFile::parse(data).map_err(|e| e.to_string())?;
    // An ar container can hold valid object files yet lack the symbol
    // index the native linker uses to select members.
    let index = archive
        .symbols()
        .map_err(|e| e.to_string())?
        .ok_or("missing archive symbol index; rebuild with the target archiver")?;
    let mut unindexed = exports.clone();
    for item in index {
        let item = item.map_err(|e| e.to_string())?;
        let count = unindexed.len();
        mark_symbol(&mut unindexed, target, item.name());
        if count != unindexed.len() {
            archive.member(item.offset()).map_err(|e| e.to_string())?;
        }
    }

    let mut missing = exports.clone();
    let mut found_dll = false;
    for entry in archive.members() {
        let obj = entry
            .map_err(|e| e.to_string())?
            .data(data)
            .map_err(|e| e.to_string())?;
        if let Ok(import) = ImportFile::parse(obj) {
            let expected = dll.ok_or("an import library is not a static library")?;
            if import.architecture() != Architecture::X86_64
                || !import.dll().eq_ignore_ascii_case(expected.as_bytes())
            {
                return Err(format!("expected a Windows x64 import for '{expected}'"));
            }
            found_dll = true;
            if import.import_type() == ImportType::Code
                && matches!(import.import(), ImportName::Name(n) if n == import.symbol())
            {
                mark_symbol(&mut missing, target, import.symbol());
            }
            continue;
        }
        let file = object::File::parse(obj).map_err(|e| e.to_string())?;
        check_object(&file, target, ObjectKind::Relocatable)?;
        if target == Target::Windows {
            // MinGW's full COFF import libraries store the DLL name in
            // .idata$7 and each imported function's hint/name in .idata$6.
            if dll.is_none()
                && file
                    .sections()
                    .any(|s| s.name().is_ok_and(|n| n.starts_with(".idata$")))
            {
                return Err("an import library is not a static library".into());
            }
            if let Some(expected) = dll {
                if let Some(section) = file.section_by_name(".idata$7") {
                    let raw = section.data().map_err(|e| e.to_string())?;
                    let value = raw.split(|&b| b == 0).next().unwrap_or_default();
                    if !value.is_empty() {
                        if !value.eq_ignore_ascii_case(expected.as_bytes()) {
                            return Err(format!("expected an import for '{expected}'"));
                        }
                        found_dll = true;
                    }
                }
                if let Some(section) = file.section_by_name(".idata$6") {
                    let raw = section.data().map_err(|e| e.to_string())?;
                    if let Some(symbol) = raw.get(2..).and_then(|v| v.split(|&b| b == 0).next())
                        && file.symbols().any(|s| {
                            s.is_global() && s.is_definition() && s.name_bytes() == Ok(symbol)
                        })
                    {
                        mark_symbol(&mut missing, target, symbol);
                    }
                }
                continue;
            }
        }
        for symbol in file
            .symbols()
            .filter(|s| s.is_global() && s.is_definition())
        {
            if let Ok(value) = symbol.name_bytes()
                && let Some(index) = symbol.section_index()
                && file
                    .section_by_index(index)
                    .is_ok_and(|s| s.kind() == object::SectionKind::Text)
            {
                mark_symbol(&mut missing, target, value);
            }
        }
    }
    require_all(unindexed).map_err(|e| format!("archive symbol index: {e}"))?;
    if dll.is_some() && !found_dll {
        return Err("missing DLL import descriptors".into());
    }
    require_all(missing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use object::write::{self, StandardSection, SymbolSection};

    // These fixtures only exercise format validation. CLI integration tests
    // use linkable, indexed archives emitted by the platform toolchains.
    fn archive(target: Target, name: &str) -> Vec<u8> {
        let (fmt, arch) = match target {
            Target::Windows => (BinaryFormat::Coff, Architecture::X86_64),
            Target::Linux => (BinaryFormat::Elf, Architecture::X86_64),
            Target::Macos => (BinaryFormat::MachO, Architecture::Aarch64),
        };
        let mut object = write::Object::new(fmt, arch, object::Endianness::Little);
        if target == Target::Macos {
            let mut version = write::MachOBuildVersion::default();
            version.platform = object::macho::PLATFORM_MACOS;
            object.set_macho_build_version(version);
        }
        let section = object.section_id(StandardSection::Text);
        object.append_section_data(section, &[0; 4], 4);
        object.add_symbol(write::Symbol {
            name: name.as_bytes().to_vec(),
            value: 0,
            size: 4,
            kind: object::SymbolKind::Text,
            scope: object::SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(section),
            flags: object::SymbolFlags::None,
        });
        let data = object.write().unwrap();
        let mut output = b"!<arch>\n".to_vec();
        let symbol = if target == Target::Macos {
            format!("_{name}")
        } else {
            name.to_owned()
        };
        let index_len = (8 + symbol.len() + 1).next_multiple_of(2);
        write!(
            output,
            "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}\x60\n",
            "/", 0, 0, 0, 644, index_len
        )
        .unwrap();
        let offset = output.len() + index_len;
        output.extend_from_slice(&1u32.to_be_bytes());
        output.extend_from_slice(&(offset as u32).to_be_bytes());
        output.extend_from_slice(symbol.as_bytes());
        output.resize(offset, 0);
        write!(
            output,
            "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}\x60\n",
            "score.o/",
            0,
            0,
            0,
            644,
            data.len()
        )
        .unwrap();
        output.extend_from_slice(&data);
        if output.len() % 2 != 0 {
            output.push(b'\n');
        }
        output
    }

    fn sample() -> Package {
        Package {
            name: "score".into(),
            kind: Kind::Static,
            header: "#pragma once\n#include <stdint.h>\nint32_t score(int32_t n);\n".into(),
            windows: archive(Target::Windows, "score"),
            linux: archive(Target::Linux, "score"),
            macos: archive(Target::Macos, "score"),
            import_lib: None,
            contracts: None,
        }
    }

    fn contracted() -> Package {
        use contracts::{Cmp, Predicate, Table, Term};
        let mut p = sample();
        let original = "/* Generated by Hue. C11 public interface. */\n#pragma once\n#include <stdbool.h>\n#include <stddef.h>\n#include <stdint.h>\n\nint32_t score(int32_t n);\n";
        let mut table = Table::from_header(original).unwrap();
        table.functions[0].req.push(Predicate {
            lhs: Term::Arg(0),
            op: Cmp::Lt,
            rhs: Term::Int(10),
        });
        table.functions[0].ens.push(Predicate {
            lhs: Term::Result,
            op: Cmp::Eq,
            rhs: Term::Add(0, 1),
        });
        p.header = table.annotate_header(original).unwrap();
        p.contracts = Some(table);
        p
    }

    #[test]
    fn contract_table_round_trip_requires_one_matching_sidecar_per_target() {
        let p = contracted();
        let [win, linux, macos] =
            [Target::Windows, Target::Linux, Target::Macos].map(|t| p.sidecar(t).unwrap().unwrap());
        assert!(generated_sidecar(&win));
        assert!(!generated_sidecar(b"{}"));
        let mut packed = p.clone();
        packed.contracts = None;
        assert!(packed.encode().unwrap_err().contains("contract metadata"));
        assert!(packed.bind_sidecars([&win, &macos, &linux]).is_err());
        assert!(packed.bind_sidecars([&win, &linux, &[]]).is_err());
        assert!(packed.contracts.is_none());
        packed.bind_sidecars([&win, &linux, &macos]).unwrap();
        let bytes = packed.encode().unwrap();
        assert!(bytes.starts_with(MAGIC_V2));
        let decoded = Package::decode(&bytes).unwrap();
        assert_eq!(decoded, p);
        assert_eq!(decoded.encode().unwrap(), bytes);
        assert_eq!(decoded.sidecar(Target::Linux).unwrap().unwrap(), linux);
        assert_eq!(decoded.public_symbols().unwrap(), BTreeSet::from(["score"]));
        let mut stale = p.clone();
        stale.linux.push(0);
        assert!(stale.bind_sidecars([&win, &linux, &macos]).is_err());
        let mut mismatched = p.clone();
        mismatched.header = mismatched.header.replace("int32_t n", "int64_t n");
        assert!(mismatched.encode().is_err());
        let mut missing_marker = p.clone();
        missing_marker.header = missing_marker.header.replace(contracts::MARKER, "");
        assert!(missing_marker.encode().is_err());
    }

    #[test]
    fn contract_metadata_must_be_canonical_even_with_a_fresh_outer_checksum() {
        let original = contracted().encode().unwrap();
        let len = original.len() - HASH;
        let size = u32::from_le_bytes(original[PREFIX..PREFIX_V2].try_into().unwrap()) as usize;
        let start = len - size;
        let env: serde_json::Value = serde_json::from_slice(&original[start..len]).unwrap();
        let check = |replacement: &[u8]| {
            let mut bytes = original[..start].to_vec();
            bytes[PREFIX..PREFIX_V2].copy_from_slice(&(replacement.len() as u32).to_le_bytes());
            bytes.extend_from_slice(replacement);
            bytes.extend_from_slice(&Sha256::digest(&bytes));
            assert!(Package::decode(&bytes).is_err());
        };
        check(&[]);
        let mut extra = original[start..len].to_vec();
        extra.push(b'\n');
        check(&extra);
        // Replace bytes in place to keep canonical field order for these checks.
        for field in ["header_sha256", "table_sha256", "native_sha256"] {
            let mut bytes = original[start..len].to_vec();
            let key = format!("\"{field}\":\"");
            let at = bytes
                .windows(key.len())
                .position(|w| w == key.as_bytes())
                .unwrap()
                + key.len();
            bytes[at] = if bytes[at] == b'0' { b'1' } else { b'0' };
            check(&bytes);
        }
        for (path, v) in [
            ("/format", serde_json::json!("hue-contract-table-v9")),
            ("/kind", serde_json::json!("dynamic")),
            ("/slices/2/target", serde_json::json!("linux-x64")),
            ("/slices/0/import_sha256", serde_json::json!("00")),
            ("/table/functions/0/req/0/rhs/int", serde_json::json!(99)),
            ("/table/functions/0/effects", serde_json::json!(["Write"])),
        ] {
            let mut changed = env.clone();
            *changed.pointer_mut(path).unwrap() = v;
            check(&serde_json::to_vec(&changed).unwrap());
        }
    }

    #[test]
    fn dynamic_windows_contracts_bind_the_exact_import_library() {
        let p = contracted();
        let make = |target, lib| {
            sidecar_bytes(
                Kind::Dynamic,
                target,
                &p.header,
                b"slice",
                lib,
                p.contracts.as_ref().unwrap(),
            )
        };
        assert!(make(Target::Windows, None).is_err());
        assert!(make(Target::Linux, Some(b"import")).is_err());
        let a = make(Target::Windows, Some(b"first")).unwrap();
        let b = make(Target::Windows, Some(b"second")).unwrap();
        assert_ne!(a, b);
        assert!(generated_sidecar(&a));
        assert!(generated_sidecar(&b));
    }

    #[test]
    fn round_trip_is_deterministic_and_selects_exact_payload() {
        let source = sample();
        let encoded = source.encode().unwrap();
        let decoded = Package::decode(&encoded).unwrap();
        assert_eq!(source, decoded);
        assert_eq!(decoded.encode().unwrap(), encoded);
        assert_eq!(decoded.payload(Target::Macos), source.macos);
        assert_eq!(decoded.payload(Target::Linux), source.linux);
        assert_eq!(decoded.payload(Target::Windows), source.windows);
    }

    #[test]
    fn damaged_and_truncated_packages_rejected() {
        let mut bytes = sample().encode().unwrap();
        for n in [0, 7, 32, 64, bytes.len() - 1] {
            assert!(Package::decode(&bytes[..n]).is_err());
        }
        bytes[PREFIX + 1] ^= 1;
        assert!(Package::decode(&bytes).unwrap_err().contains("checksum"));
        bytes[9..13].copy_from_slice(&u32::MAX.to_le_bytes());
        let len = bytes.len() - HASH;
        let checksum = Sha256::digest(&bytes[..len]);
        bytes[len..].copy_from_slice(&checksum);
        assert!(Package::decode(&bytes).unwrap_err().contains("truncated"));
    }

    #[test]
    fn require_all_platforms_and_header_functions() {
        let mut p = sample();
        p.macos.clear();
        assert!(p.validate().unwrap_err().contains("macos-arm64"));
        p.macos = archive(Target::Macos, "unrelated");
        assert!(
            p.validate()
                .unwrap_err()
                .contains("missing public symbol 'score'")
        );
        p.macos = p.linux.clone();
        assert!(p.validate().unwrap_err().contains("MachO"));
        p.header.clear();
        assert!(p.validate().unwrap_err().contains("prototype"));
    }

    #[test]
    fn import_and_static_archives_are_not_interchangeable() {
        let mut p = sample();
        p.kind = Kind::Dynamic;
        assert!(p.validate().unwrap_err().contains("import library"));
        p.import_lib = Some(p.windows.clone());
        assert!(p.validate().unwrap_err().contains("windows-x64 dynamic"));
        p.kind = Kind::Static;
        assert!(p.validate().unwrap_err().contains("import library"));
        let functions = public_functions(&p.header).unwrap();
        assert!(
            validate_archive(&p.windows, Target::Windows, Some("score.dll"), &functions).is_err()
        );
        assert!(validate_archive(b"!<thin>\n", Target::Windows, None, &functions).is_err());
    }

    #[test]
    fn cannot_publish_an_unindexed_archive() {
        let mut p = sample();
        // Remove the GNU symbol index and keep the valid object member.
        p.linux.drain(8..82);
        assert!(
            p.validate()
                .unwrap_err()
                .contains("missing archive symbol index")
        );
    }

    #[test]
    fn package_names_cannot_change_extraction_paths() {
        for invalid in [
            "", "..", "../score", "C:foo", "a\\b", "a.b", "con", "COM1", "lpt9", "x\0y",
        ] {
            assert!(validate_name(invalid).is_err(), "{invalid}");
        }
        assert!(validate_name("my_score_42").is_ok());
    }

    #[test]
    fn failed_publish_preserves_prior_package_and_lock_digest() {
        let path = std::env::temp_dir().join(format!(
            "huelib-roundtrip-{}-{}.huelib",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        let mut p = sample();
        p.write(&path).unwrap();
        let expected = fs::read(&path).unwrap();
        let (decoded, digest) = Package::read_with_digest(&path).unwrap();
        assert_eq!(decoded, p);
        assert_eq!(digest, blake3::hash(&expected).to_hex().to_string());
        p.linux.clear();
        assert!(p.write(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), expected);
        fs::remove_file(path).unwrap();
    }
}
