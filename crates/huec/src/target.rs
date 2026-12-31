use crate::{ffi::CAbi, resolve::TargetKind};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

/// A local, declarative target supplied by an application or an SDK adapter.
///
/// `modules` maps source-level root names such as `platform` to absolute Hue
/// entry files. The compiler never writes these paths into generated source or
/// distributes them. `capabilities` is an allow-list for known optional
/// standard modules. An empty set therefore exposes no optional capabilities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalTarget {
    pub abi: CAbi,
    /// Explicit source and runtime environment, never inferred from an OS label.
    pub environment: TargetKind,
    /// Source selector identity of this exact manifest, independent of ABI and OS.
    pub name: Option<String>,
    pub capabilities: BTreeSet<String>,
    /// Project-defined compile-time switches, independent of std capability permissions.
    pub features: BTreeSet<String>,
    pub modules: BTreeMap<String, PathBuf>,
    /// Explicit conditional native trust for one bounded provider leaf.
    pub reviewed_provider: Option<ReviewedProvider>,
}

/// First native provider contract: synchronous initialized mutable byte
/// buffer -> written prefix length; no heap, escaping views or callbacks.
/// The target author explicitly trusts the exact pinned object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewedProvider {
    pub module: String,
    pub provider: String,
    pub method: String,
    pub symbol: String,
    pub object: PathBuf,
    pub blake3: String,
}

/// Features are simple source identifiers, never paths, flags, or permissions.
pub fn valid_feature_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 64 && bytes.next().is_some_and(|b| b.is_ascii_lowercase() || b == b'_')
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Exact stable identity for source projection caches. Empty profiles share
/// the ordinary host projection; sorted length-framed names cannot collide
/// through concatenation or ordering.
pub(crate) fn feature_key(target: Option<&ExternalTarget>, environment: TargetKind, firmware: Option<FirmwareTarget>) -> [u8; 32] {
    if environment == TargetKind::Hosted && firmware.is_none()
        && target.is_none_or(|t| t.features.is_empty() && t.name.is_none() && t.reviewed_provider.is_none()) {
        return [0; 32];
    }
    let mut hash = blake3::Hasher::new();
    hash.update(b"Hue target projection v3\0");
    hash.update(&[environment as u8]);
    if let Some(firmware) = firmware {
        hash.update(&[1]); hash.update(firmware.name().as_bytes()); hash.update(&[0]);
    } else {hash.update(&[0]);}
    if let Some(name)=target.and_then(|t|t.name.as_ref()) {
        hash.update(&[1]);hash.update(&(name.len() as u64).to_le_bytes());hash.update(name.as_bytes());
    } else {hash.update(&[0]);}
    for name in target.into_iter().flat_map(|target| &target.features) {
        hash.update(&(name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
    }
    if let Some(bridge)=target.and_then(|t|t.reviewed_provider.as_ref()) {
        hash.update(b"reviewed-provider-buffer-v1\0");
        for value in [&bridge.module,&bridge.provider,&bridge.method,&bridge.symbol,&bridge.blake3] {
            hash.update(&(value.len() as u64).to_le_bytes());hash.update(value.as_bytes());
        }
    }
    *hash.finalize().as_bytes()
}

/// These selector names denote actual built-in environments or recipes,
/// never an arbitrary external profile.
pub fn reserved_provider_target_name(name: &str) -> bool {
    matches!(name, "Hosted" | "Freestanding" | "X86_64Qemu")
}

impl ExternalTarget {
    /// Opt-in compiler-owned bounded storage, never a host heap or SDK allocator.
    pub fn static_slots(&self) -> bool {
        self.environment == TargetKind::Freestanding
            && matches!(self.abi, CAbi::Sysv64 | CAbi::Aapcs64)
            && self.capabilities.contains("static_slots")
            && !self.capabilities.contains("heap")
            && !self.capabilities.contains("virtual_data_stack")
            && self.reviewed_provider.is_none()
    }

    pub fn new(abi: CAbi) -> Self {
        Self {
            abi,
            environment: TargetKind::Hosted,
            name: None,
            capabilities: BTreeSet::new(),
            features: BTreeSet::new(),
            modules: BTreeMap::new(),
            reviewed_provider: None,
        }
    }
}

/// A cross-linked firmware recipe. This is independent of the hosted or
/// freestanding source environment and the build's allocator policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirmwareTarget {
    X86_64Qemu,
}

impl FirmwareTarget {
    pub const fn name(self) -> &'static str {
        match self {
            Self::X86_64Qemu => "x86_64-qemu",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        (name == Self::X86_64Qemu.name()).then_some(Self::X86_64Qemu)
    }

    pub(crate) const fn c_abi(self) -> CAbi {
        match self {
            Self::X86_64Qemu => CAbi::Sysv64,
        }
    }

    pub const fn clang_triple(self) -> &'static str {
        match self {
            Self::X86_64Qemu => "x86_64-unknown-none-elf",
        }
    }
}

/// Source selection is independent of ABI. Both APE projections use SysV64.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceOs {
    Windows,
    Linux,
    Other,
    Macos,
}

impl Default for SourceOs {
    fn default() -> Self {
        match std::env::consts::OS {
            "windows" => Self::Windows,
            "linux" => Self::Linux,
            "macos" => Self::Macos,
            _ => Self::Other,
        }
    }
}

impl SourceOs {
    pub fn name(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Other => "none",
            Self::Macos => "macos",
        }
    }
    pub fn counterpart(self) -> Option<Self> {
        match self {
            Self::Windows => Some(Self::Linux),
            Self::Linux => Some(Self::Windows),
            Self::Other | Self::Macos => None,
        }
    }
}
