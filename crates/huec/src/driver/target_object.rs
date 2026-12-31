//! Validation for artifacts produced by a user supplied native toolchain.
//!
//! External compilers are intentionally treated as untrusted inputs.  This
//! check only establishes that an object or linked image has the format and
//! machine ABI selected by the Hue target.  It does not prove the behaviour of
//! native code, its calling conventions, or its ownership contracts.

use hue::ffi::CAbi;
use object::{Architecture, BinaryFormat, Object, ObjectKind};
use std::{fs, path::Path};

/// Check one external-toolchain artifact against the selected Hue C ABI.
///
/// `image == false` is used for a compiler-produced relocatable object and
/// requires COFF (Win64) or ELF (SysV64).  `image == true` is used for the
/// final linked executable and requires PE64 or ELF64 executable output.  ELF
/// PIE images also require an entry point inside an executable segment.
pub(super) fn inspect(path: &Path, abi: CAbi, image: bool) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    inspect_bytes(&bytes, abi, image).map_err(|error| format!("{}: {error}", path.display()))
}

/// The first external freestanding image is an explicitly linked static
/// ELF executable. A hosted PIE/loader or unresolved imported symbol is not
/// a freestanding runtime, even if its machine layout matches.
pub(super) fn inspect_freestanding(path:&Path)->Result<(),String>{
    let bytes=fs::read(path).map_err(|error|format!("{}: {error}",path.display()))?;
    inspect_freestanding_bytes(&bytes).map_err(|error|format!("{}: {error}",path.display()))
}

/// Avoid a second startup definition of the explicitly reviewed function.
pub(super) fn reject_symbol(path:&Path,name:&str)->Result<(),String>{
    use object::ObjectSymbol;
    let bytes=fs::read(path).map_err(|e|e.to_string())?;
    let file=object::File::parse(bytes.as_slice()).map_err(|e|e.to_string())?;
    if file.symbols().any(|s|!s.is_undefined() && (s.is_global()||s.is_weak()) && s.name().ok()==Some(name)){
        return Err(format!("startup object also defines reviewed provider symbol '{name}'"));
    }
    Ok(())
}
pub(super) fn require_symbol(path:&Path,name:&str)->Result<(),String>{
    use object::{ObjectSymbol,SymbolKind};
    let bytes=fs::read(path).map_err(|e|e.to_string())?;
    let file=object::File::parse(bytes.as_slice()).map_err(|e|e.to_string())?;
    if file.symbols().filter(|s|!s.is_undefined() && s.is_global() && !s.is_weak() && s.kind()==SymbolKind::Text && s.name().ok()==Some(name)).count()!=1{
        return Err(format!("linked image must retain one reviewed provider symbol '{name}'"));
    }
    Ok(())
}

fn inspect_freestanding_bytes(bytes:&[u8])->Result<(),String>{
    use object::{ObjectSymbol,read::elf::ProgramHeader};
    let file=object::File::parse(bytes).map_err(|error|format!("cannot parse freestanding artifact: {error}"))?;
    let object::File::Elf64(elf)=&file else {
        return Err("external freestanding output requires ELF64".into());
    };
    if file.kind()!=ObjectKind::Executable {
        return Err("external freestanding output requires a static ELF executable, not a shared image or PIE".into());
    }
    if elf.elf_program_headers().iter().any(|ph|matches!(ph.p_type(elf.endian()),object::elf::PT_INTERP|object::elf::PT_DYNAMIC)){
        return Err("external freestanding ELF must not depend on a dynamic loader or runtime".into());
    }
    if file.symbols().any(|symbol|symbol.is_undefined()&&(symbol.is_global()||symbol.is_weak())){
        return Err("external freestanding ELF contains unresolved native symbols".into());
    }
    Ok(())
}

fn inspect_bytes(bytes: &[u8], abi: CAbi, image: bool) -> Result<(), String> {
    let file =
        object::File::parse(bytes).map_err(|error| format!("cannot parse artifact: {error}"))?;
    let (format, kind) = match (abi, image) {
        (CAbi::Win64, false) => (BinaryFormat::Coff, ObjectKind::Relocatable),
        (CAbi::Win64, true) => (BinaryFormat::Pe, ObjectKind::Executable),
        (CAbi::Sysv64 | CAbi::Aapcs64, false) => (BinaryFormat::Elf, ObjectKind::Relocatable),
        (CAbi::Sysv64 | CAbi::Aapcs64, true) => (BinaryFormat::Elf, ObjectKind::Executable),
        (CAbi::AppleArm64, false) => (BinaryFormat::MachO, ObjectKind::Relocatable),
        (CAbi::AppleArm64, true) => (BinaryFormat::MachO, ObjectKind::Executable),
    };

    if file.format() != format {
        return Err(format!(
            "incompatible object format: expected {format:?}, found {:?}",
            file.format()
        ));
    }
    let architecture = if matches!(abi,CAbi::Aapcs64|CAbi::AppleArm64) { Architecture::Aarch64 } else { Architecture::X86_64 };
    if file.architecture() != architecture {
        return Err(format!("incompatible architecture: expected {architecture:?}, found {:?}", file.architecture()));
    }
    if !file.is_little_endian() {
        return Err("incompatible byte order: expected little-endian".into());
    }
    // COFF relocatable objects do not carry the same 64-bit marker exposed by
    // ELF and PE in object 0.40. The architecture check above is authoritative
    // for that format. PE and ELF must also be explicitly 64-bit.
    if format != BinaryFormat::Coff && !file.is_64() {
        return Err("incompatible object width: expected 64-bit".into());
    }
    // Both shared libraries and position-independent executables use ET_DYN.
    // A DSO can have a nonzero e_entry too. Require the linker's explicit
    // DF_1_PIE marker, even when section names have been stripped.
    let pie = if image
        && file.kind() == ObjectKind::Dynamic
        && let object::File::Elf64(elf) = &file
    {
        use object::read::elf::{Dyn, ProgramHeader};
        let endian = elf.endian();
        elf.elf_program_headers().iter().any(|ph| {
            ph.dynamic(endian, bytes)
                .ok()
                .flatten()
                .is_some_and(|entries| {
                    entries
                        .iter()
                        .take_while(|entry| entry.d_tag(endian) != object::elf::DT_NULL)
                        .any(|entry| {
                            entry.d_tag(endian) == object::elf::DT_FLAGS_1
                                && entry.d_val(endian) & object::elf::DF_1_PIE.0 != 0
                        })
                })
        })
    } else {
        false
    };
    if file.kind() != kind && !pie {
        return Err(format!(
            "incompatible artifact kind: expected {kind:?}, found {:?}",
            file.kind()
        ));
    }
    if image && format == BinaryFormat::Elf {
        use object::ObjectSegment;
        let entry = file.entry();
        let executable = file.segments().any(|segment| {
            entry >= segment.address()
                && entry - segment.address() < segment.size()
                && matches!(segment.flags(), object::SegmentFlags::Elf { p_flags, .. }
                    if p_flags & object::elf::PF_X == object::elf::PF_X)
        });
        if entry == 0 || !executable {
            return Err("ELF entry point must be in an executable segment".into());
        }
    }
    if format == BinaryFormat::Elf {
        if let object::File::Elf64(elf) = &file {
            let os_abi = elf.elf_header().e_ident.os_abi;
            if !matches!(
                os_abi,
                object::elf::ELFOSABI_SYSV | object::elf::ELFOSABI_LINUX
            ) {
                return Err(format!(
                    "incompatible ELF ABI: expected System V or Linux, found {os_abi}"
                ));
            }
        } else {
            return Err("incompatible ELF width: expected ELF64".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use object::write::{self, StandardSection, SymbolSection};

    fn object_bytes(format: BinaryFormat, architecture: Architecture) -> Vec<u8> {
        let mut object = write::Object::new(format, architecture, object::Endianness::Little);
        let section = object.section_id(StandardSection::Text);
        object.append_section_data(section, &[0xc3], 1);
        object.add_symbol(write::Symbol {
            name: b"external_entry".to_vec(),
            value: 0,
            size: 1,
            kind: object::SymbolKind::Text,
            scope: object::SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(section),
            flags: object::SymbolFlags::None,
        });
        object.write().expect("write object")
    }

    #[test]
    fn accepts_sysv64_relocatable_elf() {
        let bytes = object_bytes(BinaryFormat::Elf, Architecture::X86_64);
        assert!(inspect_bytes(&bytes, CAbi::Sysv64, false).is_ok());
    }

    #[test]
    fn accepts_win64_relocatable_coff() {
        let bytes = object_bytes(BinaryFormat::Coff, Architecture::X86_64);
        assert!(inspect_bytes(&bytes, CAbi::Win64, false).is_ok());
    }

    #[test]
    fn aapcs64_accepts_only_little_endian_aarch64_elf_objects() {
        let arm = object_bytes(BinaryFormat::Elf, Architecture::Aarch64);
        assert!(inspect_bytes(&arm, CAbi::Aapcs64, false).is_ok());
        let x86 = object_bytes(BinaryFormat::Elf, Architecture::X86_64);
        assert!(inspect_bytes(&x86, CAbi::Aapcs64, false).unwrap_err().contains("architecture"));
        let pe = object_bytes(BinaryFormat::Coff, Architecture::Aarch64);
        assert!(inspect_bytes(&pe, CAbi::Aapcs64, false).unwrap_err().contains("format"));
    }

    #[test]
    fn rejects_host_object_for_other_abi() {
        let bytes = object_bytes(BinaryFormat::Elf, Architecture::X86_64);
        let error = inspect_bytes(&bytes, CAbi::Win64, false).unwrap_err();
        assert!(error.contains("object format"), "{error}");
    }

    #[test]
    fn rejects_non_x86_object() {
        let bytes = object_bytes(BinaryFormat::Elf, Architecture::Aarch64);
        let error = inspect_bytes(&bytes, CAbi::Sysv64, false).unwrap_err();
        assert!(error.contains("architecture"), "{error}");
    }

    #[test]
    fn elf_shared_object_with_entry_is_not_a_pie() {
        // Two program headers (an executable PT_LOAD and PT_DYNAMIC).
        let mut bytes = [0u8; 208];
        bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        bytes[16..18].copy_from_slice(&3u16.to_le_bytes()); // ET_DYN
        bytes[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
        bytes[20] = 1;
        bytes[24] = 64; // entry inside the executable segment
        bytes[32] = 64; // program header table offset
        bytes[52] = 64;
        bytes[54] = 56;
        bytes[56] = 2;
        bytes[64] = 1; // PT_LOAD
        bytes[68] = 5; // PF_R | PF_X
        bytes[96] = 208;
        bytes[104] = 208;
        bytes[120] = 2; // PT_DYNAMIC
        bytes[128] = 176;
        bytes[152] = 32;
        bytes[160] = 32;
        bytes[176..184].copy_from_slice(&0x6ffffffbu64.to_le_bytes()); // DT_FLAGS_1
        assert!(
            inspect_bytes(&bytes, CAbi::Sysv64, true)
                .unwrap_err()
                .contains("artifact kind")
        );
        bytes[184..192].copy_from_slice(&object::elf::DF_1_PIE.0.to_le_bytes());
        inspect_bytes(&bytes, CAbi::Sysv64, true).unwrap();
        bytes[68] = 4;
        assert!(
            inspect_bytes(&bytes, CAbi::Sysv64, true)
                .unwrap_err()
                .contains("entry point")
        );
    }

    #[test]
    fn external_freestanding_requires_static_elf_without_loader() {
        let mut bytes = [0u8; 176];
        bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        bytes[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
        bytes[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
        bytes[20] = 1;
        bytes[24] = 64;
        bytes[32] = 64;
        bytes[52] = 64;
        bytes[54] = 56;
        bytes[56] = 2;
        bytes[64] = 1; // PT_LOAD
        bytes[68] = 5; // PF_R | PF_X
        bytes[96] = 176;
        bytes[104] = 176;
        inspect_bytes(&bytes, CAbi::Sysv64, true).unwrap();
        inspect_freestanding_bytes(&bytes).unwrap();
        bytes[120] = 3; // PT_INTERP
        assert!(inspect_freestanding_bytes(&bytes).unwrap_err().contains("dynamic loader"));
        bytes[120] = 2; // PT_DYNAMIC
        assert!(inspect_freestanding_bytes(&bytes).unwrap_err().contains("dynamic loader"));
        bytes[120] = 0;
        bytes[16] = 3; // ET_DYN
        assert!(inspect_freestanding_bytes(&bytes).unwrap_err().contains("static ELF"));
    }

    #[test]
    fn rejects_relocatable_when_image_required() {
        let bytes = object_bytes(BinaryFormat::Elf, Architecture::X86_64);
        let error = inspect_bytes(&bytes, CAbi::Sysv64, true).unwrap_err();
        assert!(error.contains("artifact kind"), "{error}");
    }
}
