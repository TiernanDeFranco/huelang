//! Experimental x86-64 Actually Portable Executable output. Never substitute the
//! host driver: its headers and data model may differ from the ones we proved.
use super::{
    Backend, BuildFailure, Built, Options, Workspace, invoke, publish_file, workspace_slot,
};
use hue::{diag::Sources, native::NativeSource};
use std::{fs, io::Read, path::Path, process::Command, time::Instant};
#[path = "ape_library.rs"]
mod library;
#[path = "ape_sdk.rs"]
mod sdk;
pub(super) use sdk::Sdk;

const ARTIFACT: &str = "program.com";
const DRIVER: &str = "x86_64-unknown-cosmo-cc";
const GUARD: &str = "#if !defined(__COSMOCC__) || !defined(__COSMOPOLITAN__) || !defined(__x86_64__)\n#error Hue ape requires the Cosmopolitan x86-64 compiler\n#endif\n";
const FS_API: &str = include_str!("../../../../std/src/fs.hue");
const FS_SOURCE: &[u8] = include_bytes!("../../../../std/src/fs/native.c");
const FS_HEADER: &[u8] = include_bytes!("../../../../std/src/fs/opaque.h");

pub(super) fn validate(options: &Options) -> Result<(), String> {
    library::validate(options)?;
    if options.backend != Backend::C || options.firmware.is_some() || options.library {
        return Err(
            "target 'ape' requires a hosted executable with the C backend, not firmware".into(),
        );
    }
    if options
        .output
        .as_ref()
        .is_some_and(|p| p.extension().is_none_or(|ext| ext != "com"))
    {
        return Err("target 'ape' output must have a .com extension".into());
    }
    if options.cc.is_some()
        || options.linker.is_some()
        || options.c_cache
        || !options.c_includes.is_empty()
        || !options.c_library_paths.is_empty()
        || !options.c_defines.is_empty()
        || options.debug_artifact.is_some()
        || options.link_map.is_some()
    {
        return Err("target 'ape' does not accept host C options, caches, linker overrides, debug artifacts or maps".into());
    }
    Ok(())
}

fn compiler(dir: &Path, driver: &Sdk) -> Result<Command, String> {
    let path = driver.path()?;
    #[cfg(windows)]
    {
        // WSL translates this working directory; the compiler only sees simple,
        // relative staging names. No shell or user-controlled command string.
        let mut cmd = sdk::wsl()?;
        cmd.arg("--cd")
            .arg(super::tool_path(dir).as_ref())
            .arg("--exec")
            .arg(path);
        Ok(cmd)
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new(path);
        cmd.current_dir(dir);
        Ok(cmd)
    }
}

/// Pair independently lowered units without rewriting symbols or embedding
/// one platform executable inside another. Compile C source shared by both
/// projections once, using Cosmopolitan rather than the host toolchain.
pub(super) fn combine(
    mut first: NativeSource,
    second: Option<NativeSource>,
    os: hue::target::SourceOs,
    entry: hue::diag::Span,
) -> Result<NativeSource, hue::diag::Diagnostic> {
    let reject = |reason: &str| hue::diag::Diagnostic::error("HUE-B006", reason, entry);
    let mut second = second.ok_or_else(|| reject("missing second APE projection"))?;
    for (host, source) in [(os, &mut first), (os.counterpart().unwrap(), &mut second)] {
        if !source.links.is_empty()
            || !source.exports.is_empty()
            || !source.foreign_units.is_empty()
            || source.units.len() != 1
        {
            return Err(reject(&format!(
                "{}: target 'ape' cannot link arbitrary native dependencies",
                host.name()
            )));
        }
        let body = &mut source.units[0];
        *body = format!(
            "#define main hue_entry_{}\n{}\n{body}",
            host.name(),
            source.header
        );
    }
    first.ape_std_sources.extend(second.ape_std_sources);
    if first.ape_std_sources.len() > 1 {
        return Err(reject("APE hosts must use the same std::fs bridge"));
    }
    first.c_sources.extend(second.c_sources);
    first.c_sources.sort_by(|a, b| a.0.cmp(&b.0));
    first.c_sources.dedup_by(|a, b| a.0 == b.0);
    first.functions += second.functions;
    first.optimization_ms += second.optimization_ms;
    first.promoted_storage += second.promoted_storage;
    first.shared_count_pairs_elided += second.shared_count_pairs_elided;
    first.header.clear();
    first.units.extend(second.units);
    first.units.push(
        r#"
#ifndef _COSMO_SOURCE
#define _COSMO_SOURCE
#endif
#include <libc/dce.h>
extern int hue_entry_windows(void);
extern int hue_entry_linux(void);
int main(void) {
    if (IsWindows()) return hue_entry_windows();
    if (IsLinux()) return hue_entry_linux();
    return 126;
}
"#
        .into(),
    );
    Ok(first)
}

pub(super) fn compile(
    options: &Options,
    output: &Path,
    source: &NativeSource,
    sources: &Sources,
) -> Result<Built, BuildFailure> {
    validate(options)?;
    if !source.links.is_empty()
        || !source.exports.is_empty()
        || !source.foreign_units.is_empty()
        || source.ape_std_sources.len() > 1
        || source.units.is_empty()
    {
        return Err("target 'ape' cannot link arbitrary native dependencies".into());
    }
    let slot = workspace_slot(output, options.package_workspace);
    let workspace = Workspace::open(output.parent().expect("absolute output"), slot.as_deref())
        .map_err(|e| format!("cannot open ape staging directory: {e}"))?;
    let dir = &workspace.dir;
    let mut cc = compiler(dir, &options.ape_sdk)?;
    cc.args(["-std=gnu11", if options.release { "-O2" } else { "-O0" }]);
    let mut source_bytes = 0;
    let mut stage = |name: &str, data: &[u8]| -> Result<(), String> {
        fs::write(dir.join(name), data).map_err(|e| format!("cannot stage {name}: {e}"))?;
        source_bytes += data.len() as u64;
        Ok(())
    };
    stage(
        super::HEADER,
        format!("{GUARD}{}", source.header).as_bytes(),
    )?;
    for (i, unit) in source.units.iter().enumerate() {
        let name = super::c_name(i);
        stage(&name, format!("#include \"program.h\"\n{unit}").as_bytes())?;
        cc.arg(name);
    }
    if let Some(path) = source.ape_std_sources.first() {
        // Only the checked std::fs boundary is supported. Compile the exact
        // bytes we shipped, never a similarly named dependency or host header.
        let root = path
            .parent()
            .and_then(Path::parent)
            .ok_or("invalid std::fs path")?;
        let api = fs::canonicalize(root.join("fs.hue")).map_err(|e| e.to_string())?;
        if !sources
            .files
            .iter()
            .any(|f| f.text.as_str() == FS_API && fs::canonicalize(&f.path).is_ok_and(|p| p == api))
            || fs::read(path).as_deref().ok() != Some(FS_SOURCE)
            || fs::read(path.with_file_name("opaque.h")).as_deref().ok() != Some(FS_HEADER)
        {
            return Err("target 'ape' requires the matching bundled std::fs sources".into());
        }
        stage("opaque.h", FS_HEADER)?;
    }
    for (i, (path, _)) in source.c_sources.iter().enumerate() {
        let name = super::c_name(source.units.len() + i);
        if source.ape_std_sources.contains(path) {
            stage(&name, FS_SOURCE)?;
        } else {
            let bytes = fs::read(path)
                .map_err(|e| format!("cannot read APE C source {}: {e}", path.display()))?;
            stage(&name, &bytes)?;
        }
        cc.arg(name);
    }
    library::stage(options, &mut cc, &mut stage)?;
    cc.args(["-o", ARTIFACT]);
    let start = Instant::now();
    invoke(
        cc,
        "Cosmopolitan x86-64 (HUE_COSMOCC)",
        "ape compile and link",
    )?;
    let c_compile_ms = start.elapsed().as_secs_f64() * 1000.0;
    let publish = Instant::now();
    let binary = dir.join(ARTIFACT);
    let mut file = fs::File::open(&binary).map_err(|e| format!("missing ape output: {e}"))?;
    let mut magic = [0; 8];
    file.read_exact(&mut magic)
        .map_err(|e| format!("truncated ape output: {e}"))?;
    if &magic != b"MZqFpD='" {
        return Err("expected a Cosmopolitan x86-64 ape executable, not a host binary".into());
    }
    let output_bytes = file.metadata().map_err(|e| e.to_string())?.len();
    drop(file);
    publish_file(&binary, output)?;
    Ok(Built {
        c_compile_ms,
        c_compile_invocations: 1,
        object_write_ms: 0.0,
        link_ms: 0.0, // One Cosmo driver invocation contains both phases.
        publish_ms: publish.elapsed().as_secs_f64() * 1000.0,
        output_bytes,
        debug_artifact_bytes: 0,
        link_map_bytes: 0,
        object_bytes: 0,
        source_bytes,
        toolchain: "cosmopolitan-x86_64",
        linker: DRIVER.into(),
        c_cache_hits: 0,
        c_phase_timing:None,
    })
}
