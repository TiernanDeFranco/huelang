//! GNU-style compiler drivers. All paths/arguments are passed without a shell.
//! Reuse the ordinary verified C emitter, staging area and publication checks.
use super::*;
use crate::toolchain::{Driver, Target, link_slot};
use hue::ffi::CAbi;
use std::collections::BTreeMap;
#[path = "target_object.rs"]
mod target_object;

pub(super) const BRIDGE: &str = "hue_bridge.h";
pub(super) const ABI: &str = "hue_abi.h";

pub(super) fn output_dir(output: &Path) -> PathBuf {
    let mut name = output.as_os_str().to_owned();
    name.push(".hue");
    name.into()
}

pub(super) fn publish_sources(dir: &Path, output: &Path, files: &[String]) -> Result<(), String> {
    let root = output_dir(output);
    // Never adopt an arbitrary existing directory, follow a reparse point,
    // or truncate an existing hard link in place.
    let _lock = workspace_lock(&root, false).map_err(|e| format!("{}: {e}", root.display()))?;
    for name in files {
        let dest = build_file(&root.join(name))?;
        publish_file(&dir.join(name), &dest)?;
    }
    Ok(())
}

fn command(target: &Target, driver: &Driver, dir: &Path) -> Command {
    let mut cmd = Command::new(&driver.program);
    #[cfg(windows)]
    hue::installation::configure_if_bundled_native_tool(&mut cmd);
    cmd.args(&driver.args);
    cmd.current_dir(tool_path(dir).as_ref());
    if let Some(root) = &target.tools.sysroot {
        cmd.arg(format!("--sysroot={root}"));
    }
    cmd.args(&target.tools.flags);
    cmd
}

fn abi_guard(abi: CAbi) -> String {
    let (arch, os, long) = match abi {
        CAbi::Win64 => ("(!defined(__x86_64__) && !defined(_M_X64))", "!defined(_WIN64)", 4),
        CAbi::Sysv64 => ("(!defined(__x86_64__) && !defined(_M_X64))", "defined(_WIN32)", 8),
        CAbi::Aapcs64 => ("!defined(__aarch64__)", "defined(_WIN32) || defined(__APPLE__)", 8),
        CAbi::AppleArm64 => ("!defined(__aarch64__)", "!defined(__APPLE__) || defined(_WIN32)", 8),
    };
    format!(
        r#"#pragma once
#include <limits.h>
#include <stddef.h>
#include <stdint.h>
#if {arch} || {os}
#error Wrong architecture or operating system for selected Hue ABI
#endif
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ != __ORDER_LITTLE_ENDIAN__
#error Hue requires little endian
#endif
#ifdef __cplusplus
#define HUE_ASSERT static_assert
#define HUE_ALIGN alignof
#else
#define HUE_ASSERT _Static_assert
#define HUE_ALIGN _Alignof
#endif
HUE_ASSERT(CHAR_BIT == 8 && CHAR_MIN < 0 && sizeof(short) == 2 &&
           sizeof(int) == 4 && sizeof(long) == {long} && sizeof(long long) == 8 &&
           sizeof(size_t) == 8 && sizeof(void *) == 8 && HUE_ALIGN(void *) == 8 &&
           sizeof(float) == 4 && sizeof(double) == 8 && HUE_ALIGN(double) == 8 &&
           HUE_ALIGN(uint64_t) == 8 && HUE_ALIGN(uint32_t) == 4, "Hue target scalar layout");
#undef HUE_ASSERT
#undef HUE_ALIGN
"#
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compile(
    target: &Target,
    options: &Options,
    output: &Path,
    sources: &Sources,
    source: &native::NativeSource,
    workspace: &Workspace,
    flags: &ForeignFlags,
    mut units: Vec<Unit>,
    mut source_bytes: u64,
) -> Result<Built, BuildFailure> {
    let tools = &target.tools;
    let dir = &workspace.dir;
    let begin = Instant::now();
    let abi = target.frontend.abi;
    let mut generated = vec![BRIDGE.to_owned(), HEADER.to_owned(), ABI.to_owned()];
    generated.extend((0..source.units.len() + source.foreign_units.len()).map(c_name));
    let mut guard = abi_guard(abi);
    if target.frontend.environment==hue::resolve::TargetKind::Freestanding {
        guard.push_str("\n#if !defined(__STDC_HOSTED__) || __STDC_HOSTED__ != 0\n#error Freestanding target compiler must explicitly select freestanding C\n#endif\n");
    }
    fs::write(dir.join(ABI), &guard).map_err(|e| e.to_string())?;
    source_bytes += guard.len() as u64;
    if target.generate_main {
        let symbol = target.vendor_entry.as_deref().expect("validated startup");
        let startup = format!(
            "#include \"{BRIDGE}\"\n_Static_assert(_Generic(&{symbol}, int32_t (*)(void): 1, default: 0), \"Hue c-main requires fn() -> i32\");\nint main(void) {{ return {symbol}(); }}\n"
        );
        let name = c_name(units.len());
        fs::write(dir.join(&name), &startup).map_err(|e| e.to_string())?;
        source_bytes += startup.len() as u64;
        units.push(Unit {
            path: PathBuf::from(&name),
            foreign: None,
        });
        generated.push(name);
    }
    let adapter_start = units.len();
    let mut seen: BTreeSet<_> = source
        .c_sources
        .iter()
        .filter_map(|(p, _)| fs::canonicalize(p).ok())
        .collect();
    for input in &tools.sources {
        let path = fs::canonicalize(input).map_err(|e| format!("adapter {input}: {e}"))?;
        if !seen.insert(path.clone()) {
            return Err(format!("adapter already included: {input}").into());
        }
        source_bytes += fs::metadata(&path).map_err(|e| e.to_string())?.len();
        units.push(Unit {
            path: tool_path(&path).into_owned(),
            foreign: None,
        });
    }
    let mut object_bytes = 0;
    let mut objects = Vec::new();
    let mut startup_inputs=tools.startup.clone();
    if let Some(bridge)=&source.reviewed_provider_object {
        // Check precisely the same startup object bytes passed to the linker:
        // a competing definition cannot race a prior symbol inspection.
        for (index,startup) in startup_inputs.iter_mut().enumerate(){
            let bytes=fs::read(&*startup).map_err(|e|e.to_string())?;
            let name=object_name(units.len()+index);
            let path=dir.join(&name);
            fs::write(&path,&bytes).map_err(|e|e.to_string())?;
            target_object::inspect(&path,abi,false)?;
            target_object::reject_symbol(&path,&bridge.symbol)?;
            *startup=name;
        }
    }else{
        for startup in &startup_inputs {
            target_object::inspect(Path::new(startup), abi, false)?;
        }
    }
    for (index, unit) in units.iter().enumerate() {
        let adapter = index >= adapter_start;
        let cpp = adapter && unit.path.extension().is_some_and(|ext| ext != "c");
        let compiler = if cpp { &tools.cxx } else { &tools.cc };
        let mut cmd = command(target, compiler, dir);
        cmd.args(if cpp { &tools.cxxflags } else { &tools.cflags });
        cmd.args(if cpp {
            ["-x", "c++", "-std=c++17"]
        } else {
            ["-x", "c", "-std=c11"]
        });
        configure_profile(&mut cmd, options.release, false);
        configure_c_flags(
            &mut cmd,
            dir,
            sources,
            unit.foreign.unwrap_or_default(),
            options,
            flags,
        );
        cmd.args(["-fsigned-char", "-include", ABI]);
        if adapter {
            // A wrong C signature, missing C linkage or incompatible exception
            // specification must be diagnosed in the defining translation unit.
            cmd.args(["-include", BRIDGE]);
        }
        let name = object_name(index);
        cmd.arg("-c").arg(&unit.path).arg("-o").arg(&name);
        invoke(
            cmd,
            &compiler.program,
            &format!("compiling {}", unit.path.display()),
        )
        .map_err(|message| BuildFailure {
            message,
            origin: unit.foreign,
        })?;
        let object = dir.join(&name);
        target_object::inspect(&object, abi, false)?;
        object_bytes += fs::metadata(object).map_err(|e| e.to_string())?.len();
        objects.push(name);
    }
    if let Some(bridge)=&source.reviewed_provider_object {
        if target.frontend.reviewed_provider.as_ref().is_none_or(|review|
            review.symbol!=bridge.symbol || blake3::hash(&bridge.bytes).to_hex().as_str()!=review.blake3) {
            return Err("native reviewed-provider snapshot does not match the selected target pin".into());
        }
        // The compiler has already hashed the exact immutable snapshot;
        // never reopen the original provider object after verification.
        let name=object_name(units.len()+startup_inputs.len());
        let object=dir.join(&name);
        fs::write(&object,&bridge.bytes).map_err(|e|e.to_string())?;
        target_object::inspect(&object,abi,false)?;
        object_bytes+=bridge.bytes.len() as u64;
        objects.push(name);
    }
    let c_compile_ms = super::super::ms(begin.elapsed());
    let link = Instant::now();
    let cmd = if tools.link_arguments.is_empty() {
        let mut cmd = command(target, &tools.linker, dir);
        cmd.args(&tools.ldflags).args(&startup_inputs).args(&objects);
        for path in &flags.library_dirs {
            cmd.arg("-L").arg(tool_path(path).as_ref());
        }
        // Do not use the host's DLL search, startup objects, or default libraries.
        for lib in &source.links {
            if let Some(path) = explicit_static_archive(&lib.name, lib.kind)? {
                cmd.arg(tool_path(&path).as_ref());
                continue;
            }
            let mode = match lib.kind {
                LinkKind::Static => "-Wl,-Bstatic",
                LinkKind::Dynamic => "-Wl,-Bdynamic",
            };
            cmd.arg(mode).arg(format!("-l{}", lib.name));
        }
        if !source.links.is_empty() {
            cmd.arg("-Wl,-Bdynamic");
        }
        for lib in &tools.libraries {
            cmd.arg(format!("-l{lib}"));
        }
        cmd.args(["-o", BINARY]);
        cmd
    } else {
        let mut args = BTreeMap::new();
        args.insert("output",vec![BINARY.to_owned()]);
        args.insert("objects",objects.clone());
        args.insert("startup",startup_inputs);
        args.insert("library_paths",flags.library_dirs.iter().map(|p|tool_path(p).to_string_lossy().into_owned()).collect());
        args.insert("libraries",tools.libraries.clone());
        let mut archives=Vec::new(); let mut static_libs=Vec::new(); let mut dynamic_libs=Vec::new();
        for lib in &source.links {
            if let Some(path)=explicit_static_archive(&lib.name,lib.kind)? {
                archives.push(tool_path(&path).to_string_lossy().into_owned());
            } else {
                match lib.kind { LinkKind::Static=>static_libs.push(lib.name.clone()), LinkKind::Dynamic=>dynamic_libs.push(lib.name.clone()) }
            }
        }
        args.insert("archives",archives); args.insert("static_libraries",static_libs);args.insert("dynamic_libraries",dynamic_libs);
        // Explicit SDK argument dialect: do not inject GNU -Wl, -L, -l,
        // --sysroot, or common C-driver flags into the proprietary linker.
        let mut cmd=Command::new(&tools.linker.program);
        #[cfg(windows)]
        hue::installation::configure_if_bundled_native_tool(&mut cmd);
        cmd.current_dir(tool_path(dir).as_ref()).args(&tools.linker.args).args(&tools.ldflags);
        let mut seen=BTreeSet::new();
        for arg in &tools.link_arguments {
            if let Some((prefix,name,suffix))=link_slot(arg)? {
                seen.insert(name);
                for value in &args[name] {cmd.arg(format!("{prefix}{value}{suffix}"));}
            } else {cmd.arg(arg);}
        }
        for (name, values) in args {
            if !values.is_empty() && !seen.contains(name) {
                return Err(format!("missing SDK link placeholder {{{name}}} for actual build inputs").into());
            }
        }
        cmd
    };
    invoke(cmd, &tools.linker.program, "linking external target")?;
    let binary = dir.join(BINARY);
    target_object::inspect(&binary, abi, true)?;
    if target.frontend.environment==hue::resolve::TargetKind::Freestanding {
        target_object::inspect_freestanding(&binary)?;
        if let Some(bridge)=&source.reviewed_provider_object {
            target_object::require_symbol(&binary,&bridge.symbol)?;
        }
    }
    let link_ms = super::super::ms(link.elapsed());
    let publish = Instant::now();
    let output_bytes = fs::metadata(&binary).map_err(|e| e.to_string())?.len();
    publish_sources(dir, output, &generated)?;
    publish_file(&binary, output)?;
    for (selected, steps, phase) in [
        (options.package_target, &target.package, "packaging"),
        (options.deploy, &target.deploy, "deployment"),
    ] {
        if selected {
            for step in steps {
                let cmd = target.step_command(step, tool_path(output).as_ref())?;
                invoke(cmd, &step.program, phase)?;
            }
        }
    }
    Ok(Built {
        c_compile_ms,
        c_compile_invocations: units.len(),
        object_write_ms: 0.0,
        link_ms,
        publish_ms: super::super::ms(publish.elapsed()),
        output_bytes,
        debug_artifact_bytes: 0,
        link_map_bytes: 0,
        object_bytes,
        source_bytes,
        toolchain: "external",
        linker: tools.linker.program.clone(),
        c_cache_hits: 0,
        c_phase_timing:None,
    })
}
