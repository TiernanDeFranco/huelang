//! First cross-linked Hue firmware: a Multiboot 1 image for QEMU x86-64.

#[cfg(not(windows))]
use std::ffi::OsString;
use std::{fs, io::Read, path::Path, process::Command};

use hue::{
    Check,
    diag::{Diagnostic, Span},
    native,
    target::FirmwareTarget,
};
use serde_json::{Value, json};

use super::{
    Backend, Options, Workspace, build_file, invoke, publish_file, same_path, workspace_slot,
};

const STARTUP: &str = include_str!("firmware/start.S");
const LINKER: &str = include_str!("firmware/link.ld");
const RUNTIME: &str = include_str!("firmware/memory.c");

// The initial mapping is 0..2 MiB; this image begins at 1 MiB.
const IMAGE_START: u64 = 1024 * 1024;
const MAPPED_END: u64 = 2 * 1024 * 1024;
const STACK_BYTES: u64 = 64 * 1024;

#[derive(serde::Serialize)]
struct Memory {
    image_bytes: u64,
    resident_ram_bytes: u64,
    resident_non_stack_bytes: u64,
    stack_reserved_bytes: u64,
    mapped_capacity_bytes: u64,
    peak_stack_bytes: Option<u64>,
}

impl Memory {
    fn multiboot(header: &[u8; 32], image_bytes: u64) -> Result<Self, String> {
        // The Multiboot address fields describe the flat file and its
        // NOLOAD storage, including the page tables and the boot stack.
        let word = |offset| u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap());
        let magic = word(0);
        let flags = word(4);
        let header_addr = u64::from(word(12));
        let load_addr = u64::from(word(16));
        let load_end = u64::from(word(20));
        let bss_end = u64::from(word(24));
        let entry = u64::from(word(28));
        if magic != 0x1badb002
            || flags & 0x10000 == 0
            || magic.wrapping_add(flags).wrapping_add(word(8)) != 0
            || header_addr != IMAGE_START
            || load_addr != IMAGE_START
            || load_end.checked_sub(load_addr) != Some(image_bytes)
            || !(load_addr + header.len() as u64..load_end).contains(&entry)
            || bss_end
                .checked_sub(load_end)
                .is_none_or(|bytes| bytes < STACK_BYTES)
            || bss_end > MAPPED_END
        {
            return Err("linked firmware does not match the Multiboot memory layout".into());
        }
        let resident_ram_bytes = bss_end - load_addr;
        Ok(Self {
            image_bytes,
            resident_ram_bytes,
            resident_non_stack_bytes: resident_ram_bytes - STACK_BYTES,
            stack_reserved_bytes: STACK_BYTES,
            mapped_capacity_bytes: MAPPED_END - IMAGE_START,
            peak_stack_bytes: None,
        })
    }
}

pub(super) fn run(
    target: FirmwareTarget,
    check: &Check,
    options: &Options,
    structured: bool,
    timings: Option<Vec<Value>>,
    package: Option<&str>,
    report: Option<&mut Value>,
) -> bool {
    let declared = options
        .output
        .as_deref()
        .expect("firmware output validated");
    let span = check
        .project
        .modules
        .first()
        .map_or(Span::default(), |module| Span::new(module.file, 0, 0));
    let result = if check.diagnostics.is_empty() {
        native::emit_firmware_c(check, options.optimizations)
            .map_err(|error| vec![error])
            .and_then(|source| {
                build(target, check, options, declared, &source)
                    .map_err(|message| vec![Diagnostic::error("HUE-B010", message, span)])
            })
    } else {
        Err(check.diagnostics.clone())
    };
    let ok = result.is_ok();
    if structured {
        let mut response = match &result {
            Ok(memory) => json!({"ok": true, "status": "BUILT", "backend": "c",
                "firmware": target.name(), "output": declared, "output_bytes": memory.image_bytes, "memory": memory, "diagnostics": []}),
            Err(errors) => json!({"ok": false, "status": "REJECTED", "backend": "c",
                "firmware": target.name(),
                "diagnostics": errors.iter().map(|error| error.json(&check.sources)).collect::<Vec<_>>() }),
        };
        if let Some(timings) = timings {
            response["timings"] = json!(timings);
        }
        if let Some(package) = package {
            response["package"] = json!(package);
        }
        if let Some(report) = report {
            *report = response;
        } else {
            println!("{response}");
        }
    } else {
        match &result {
            Ok(memory) => {
                println!("Built {} firmware {}", target.name(), declared.display());
                println!(
                    "  image {} B; resident RAM {} / {} B ({} B stack reserved; peak stack unknown)",
                    memory.image_bytes,
                    memory.resident_ram_bytes,
                    memory.mapped_capacity_bytes,
                    memory.stack_reserved_bytes,
                );
            }
            Err(errors) => {
                for error in errors {
                    eprint!("{}", error.render(&check.sources));
                }
            }
        }
    }
    ok
}

fn build(
    target: FirmwareTarget,
    check: &Check,
    options: &Options,
    declared: &Path,
    source: &native::NativeSource,
) -> Result<Memory, String> {
    if options.backend != Backend::C || options.library {
        return Err("firmware currently requires a C backend executable package".into());
    }
    if options.debug_artifact.is_some()
        || options.link_map.is_some()
        || options.c_cache
        || !options.c_includes.is_empty()
        || !options.c_library_paths.is_empty()
        || !options.c_defines.is_empty()
    {
        return Err(
            "hosted C inputs, cache and debug artifacts are not supported for firmware".into(),
        );
    }
    let output = build_file(declared)?;
    if output.extension().and_then(|part| part.to_str()) != Some("bin") {
        return Err("firmware output must use a .bin extension".into());
    }
    if check
        .sources
        .files
        .iter()
        .filter_map(|file| fs::canonicalize(&file.path).ok())
        .any(|file| same_path(&output, &file))
    {
        return Err("choose an output separate from the source files".into());
    }
    let parent = output.parent().expect("absolute firmware output");
    let slot = workspace_slot(&output, options.package_workspace);
    let workspace = Workspace::open(parent, slot.as_deref())
        .map_err(|error| format!("cannot stage firmware: {error}"))?;
    let dir = &workspace.dir;
    let write = |name: &str, text: &str| {
        fs::write(dir.join(name), text).map_err(|error| format!("cannot write {name}: {error}"))
    };
    write("program.h", &source.header)?;
    write("start.S", STARTUP)?;
    write("link.ld", LINKER)?;
    write("memory.c", RUNTIME)?;
    // memory.c supplies these primitives. The generated header declares the
    // startup abort hook directly, without exposing hosted heap functions.
    write(
        "string.h",
        "#include <stddef.h>\nvoid *memcpy(void *,const void *,size_t);\nvoid *memmove(void *,const void *,size_t);\nvoid *memset(void *,int,size_t);\nint memcmp(const void *,const void *,size_t);\n",
    )?;
    let mut inputs = vec!["start.S".to_string(), "memory.c".to_string()];
    for (index, unit) in source.units.iter().enumerate() {
        let name = format!("unit{index}.c");
        write(&name, &format!("#include \"program.h\"\n{unit}"))?;
        inputs.push(name);
    }
    for (index, unit) in source.foreign_units.iter().enumerate() {
        let name = format!("unit{}.c", index + source.units.len());
        write(&name, &unit.text)?;
        inputs.push(name);
    }

    #[cfg(windows)]
    let tools = hue::installation::bundled_native_tools()?;
    #[cfg(windows)]
    let (clang, lld) = (
        tools.join("clang.exe").into_os_string(),
        tools.join("ld.lld.exe").into_os_string(),
    );
    #[cfg(not(windows))]
    let (clang, lld) = (
        options.cc.clone().unwrap_or_else(|| "clang".into()),
        OsString::from("ld.lld"),
    );
    let linker = options.linker.as_ref().unwrap_or(&lld);
    let mut objects = Vec::new();
    for (index, input) in inputs.iter().enumerate() {
        let object = format!("unit{index}.o");
        let mut cmd = Command::new(&clang);
        #[cfg(windows)]
        hue::installation::configure_native_tool(&mut cmd, &tools);
        if input == "start.S" {
            cmd.arg(format!("-DHUE_BOOT_STACK_BYTES={STACK_BYTES}"));
        }
        cmd.arg(format!("--target={}", target.clang_triple()));
        cmd.current_dir(dir).args([
            "-ffreestanding",
            "-fno-builtin",
            "-fno-stack-protector",
            "-fno-pic",
            "-fno-asynchronous-unwind-tables",
            "-mno-red-zone",
            "-ffunction-sections",
            "-fdata-sections",
            "-I",
            ".",
            if options.release { "-O2" } else { "-O1" },
            "-c",
            input,
            "-o",
            &object,
        ]);
        invoke(cmd, "Clang (x86_64 ELF)", input)?;
        objects.push(object);
    }
    let mut cmd = Command::new(linker);
    #[cfg(windows)]
    hue::installation::configure_native_tool(&mut cmd, &tools);
    cmd.current_dir(dir)
        .args([
            "-m",
            "elf_x86_64",
            "--oformat=binary",
            "--gc-sections",
            "-T",
            "link.ld",
            "-o",
            "firmware.bin",
        ])
        .args(&objects);
    invoke(cmd, "LLD (x86_64 ELF)", "firmware linking")?;
    let staged = dir.join("firmware.bin");
    let invalid = |error| format!("cannot read linked firmware: {error}");
    let mut file = fs::File::open(&staged).map_err(invalid)?;
    let mut header = [0; 32];
    file.read_exact(&mut header).map_err(invalid)?;
    let memory = Memory::multiboot(&header, file.metadata().map_err(invalid)?.len())?;
    drop(file);
    publish_file(&staged, &output)?;
    Ok(memory)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiboot_entry_must_follow_the_header_and_precede_the_load_end() {
        let magic = 0x1badb002_u32;
        let flags = 0x10000_u32;
        let start = IMAGE_START as u32;
        let end = start + 128;
        let mut header = [0_u8; 32];
        for (i, word) in [
            magic,
            flags,
            (magic + flags).wrapping_neg(),
            start,
            start,
            end,
            end + STACK_BYTES as u32,
        ]
        .into_iter()
        .enumerate()
        {
            header[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        for (entry, valid) in [
            (0, false),
            (start + 31, false),
            (start + 32, true),
            (end - 1, true),
            (end, false),
            (end + 1, false),
        ] {
            header[28..].copy_from_slice(&entry.to_le_bytes());
            assert_eq!(Memory::multiboot(&header, 128).is_ok(), valid, "{entry:#x}");
        }
    }
}
