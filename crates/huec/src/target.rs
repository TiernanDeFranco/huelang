use crate::ffi::CAbi;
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
    /// Source selector identity of this exact manifest, independent of ABI and OS.
    pub name: Option<String>,
    pub capabilities: BTreeSet<String>,
    /// Project-defined compile-time switches, independent of std capability permissions.
    pub features: BTreeSet<String>,
    pub modules: BTreeMap<String, PathBuf>,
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
pub(crate) fn feature_key(target: Option<&ExternalTarget>) -> [u8; 32] {
    let Some(target) = target.filter(|t| !t.features.is_empty() || t.name.is_some()) else {return [0; 32];};
    let mut hash = blake3::Hasher::new();
    hash.update(b"Hue target projection v2\0");
    if let Some(name)=&target.name {
        hash.update(&[1]);hash.update(&(name.len() as u64).to_le_bytes());hash.update(name.as_bytes());
    } else {hash.update(&[0]);}
    for name in &target.features {
        hash.update(&(name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
    }
    *hash.finalize().as_bytes()
}

impl ExternalTarget {
    pub fn new(abi: CAbi) -> Self {
        Self {
            abi,
            name: None,
            capabilities: BTreeSet::new(),
            features: BTreeSet::new(),
            modules: BTreeMap::new(),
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
