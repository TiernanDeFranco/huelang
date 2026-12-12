use crate::ffi::CAbi;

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
}

impl Default for SourceOs {
    fn default() -> Self {
        match std::env::consts::OS {
            "windows" => Self::Windows,
            "linux" => Self::Linux,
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
        }
    }
    pub fn counterpart(self) -> Option<Self> {
        match self {
            Self::Windows => Some(Self::Linux),
            Self::Linux => Some(Self::Windows),
            Self::Other => None,
        }
    }
}
