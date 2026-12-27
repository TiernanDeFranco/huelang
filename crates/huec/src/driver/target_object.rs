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

fn inspect_bytes(bytes: &[u8], abi: CAbi, image: bool) -> Result<(), String> {
    let file =
        object::File::parse(bytes).map_err(|error| format!("cannot parse artifact: {error}"))?;
    let (format, kind) = match (abi, image) {
        (CAbi::Win64, false) => (BinaryFormat::Coff, ObjectKind::Relocatable),
        (CAbi::Win64, true) => (BinaryFormat::Pe, ObjectKind::Executable),
        (CAbi::Sysv64, false) => (BinaryFormat::Elf, ObjectKind::Relocatable),
        (CAbi::Sysv64, true) => (BinaryFormat::Elf, ObjectKind::Executable),
    };

    if file.format() != format {
        return Err(format!(
            "incompatible object format: expected {format:?}, found {:?}",
            file.format()
        ));
    }
    if file.architecture() != Architecture::X86_64 {
        return Err(format!(
            "incompatible architecture: expected X86_64, found {:?}",
            file.architecture()
        ));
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
    let pie = image && format == BinaryFormat::Elf && file.kind() == ObjectKind::Dynamic
        && file.entry() != 0 && file.segments().any(|segment| {
            use object::ObjectSegment;
            let address = file.entry();
            address >= segment.address() && address - segment.address() < segment.size()
                && matches!(segment.flags(), object::SegmentFlags::Elf { p_flags, .. } if (p_flags & object::elf::PF_X) == object::elf::PF_X)
        });
    if file.kind() != kind && !pie {
        return Err(format!(
            "incompatible artifact kind: expected {kind:?}, found {:?}",
            file.kind()
        ));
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
    fn rejects_relocatable_when_image_required() {
        let bytes = object_bytes(BinaryFormat::Elf, Architecture::X86_64);
        let error = inspect_bytes(&bytes, CAbi::Sysv64, true).unwrap_err();
        assert!(error.contains("artifact kind"), "{error}");
    }
}
