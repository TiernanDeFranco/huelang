#[cfg(any(not(windows), test))]
use std::env;
use std::{
    borrow::Cow,
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    thread,
    time::{Duration, Instant, SystemTime},
};

use super::package::huelib_consumer;
use hue::{
    Check,
    diag::{Diagnostic, Sources, Span},
    ffi::{ForeignTrust, LinkKind},
    native,
    target::FirmwareTarget,
};
use serde_json::{Value, json};

#[path = "ape.rs"]
mod ape;

#[path = "default_backend.rs"]
mod default_backend;

#[path = "c_cache.rs"]
mod c_cache;
#[cfg(windows)]
#[path = "hermetic_c.rs"]
mod hermetic_c;
#[cfg(windows)]
pub(super) fn validate_hermetic_roots(roots:&[PathBuf])->Result<(),String>{hermetic_c::validate_roots(roots)}
#[cfg(not(windows))]
mod hermetic_c {pub(super) struct Snapshot;}
#[cfg(all(target_os="macos",target_arch="aarch64"))]
#[path = "apple_c_cache.rs"]
mod apple_c_cache;

#[path = "firmware.rs"]
mod firmware;

#[path = "external.rs"]
mod external;

#[cfg(windows)]
#[path = "windows_link.rs"]
mod windows_link;

#[cfg(windows)]
#[path = "app_icon_windows.rs"]
mod app_icon_windows;

#[cfg(target_os = "linux")]
#[path = "app_icon_linux.rs"]
mod app_icon_linux;

#[cfg(target_os = "macos")]
#[path = "app_icon_macos.rs"]
mod app_icon_macos;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Backend {
    #[default]
    C,
    Cranelift,
}

impl Backend {
    fn name(self) -> &'static str {
        match self {
            Self::C => "c",
            Self::Cranelift => "cranelift",
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Options {
    pub huelibs: huelib_consumer::Dependencies,
    application_icon: Option<hue::resolve::ApplicationIcon>,
    pub backend: Backend,
    pub external: Option<super::toolchain::Target>,
    pub package_target: bool,
    pub deploy: bool,
    pub emit_header: bool,
    bridge: Option<String>,
    pub firmware: Option<FirmwareTarget>,
    pub ape: bool,
    pub install_ape: bool,
    ape_sdk: ape::Sdk,
    pub library: bool,
    pub package_workspace: bool,
    pub output: Option<PathBuf>,
    pub debug_artifact: Option<PathBuf>,
    pub link_map: Option<PathBuf>,
    pub cc: Option<OsString>,
    pub linker: Option<OsString>,
    pub release: bool,
    pub jobs: Option<usize>,
    pub detailed_timings: bool,
    pub c_includes: Vec<PathBuf>,
    pub c_library_paths: Vec<PathBuf>,
    pub c_defines: Vec<OsString>,
    pub c_cache: bool,
    pub c_hermetic_cache: bool,
    pub c_hermetic_roots: Vec<PathBuf>,
    pub shared_cache: Option<PathBuf>,
    pub deny_trusted_c: bool,
    pub allow_trusted_c: Vec<String>,
    pub allow_c_interfaces: Vec<String>,
    pub optimizations: native::Optimizations,
}

enum Generated {
    C(native::NativeSource),
    Cranelift(native::NativeObject),
}

impl Options {
    pub(super) fn select_default_backend(&mut self) {
        self.backend = default_backend::select(self.firmware.is_some(), self.ape);
    }

    pub(super) fn find_ape_sdk(&mut self, allow_prompt: bool) -> bool {
        self.ape_sdk = ape::Sdk::probe(allow_prompt);
        self.ape_sdk.ready()
    }

    pub(super) fn validate_ape(&self) -> Result<(), String> {
        ape::validate(self)
    }

    pub(super) fn check_cache_path(&self, cache: &Path) -> Result<(), String> {
        if [&self.output, &self.debug_artifact, &self.link_map]
            .into_iter()
            .flatten()
            .any(|output| {
                same_path(output, cache)
                    || std::path::absolute(output)
                        .ok()
                        .zip(std::path::absolute(cache).ok())
                        .is_some_and(|(out, proof)| same_path(&out, &proof))
                    || absolute_file(output)
                        .ok()
                        .zip(absolute_file(cache).ok())
                        .is_some_and(|(out, proof)| same_path(&out, &proof))
            })
            || in_workspace(cache)
            || absolute_file(cache).is_ok_and(|path| in_workspace(&path))
        {
            return Err(
                "choose distinct build output and proof cache paths outside the build workspace"
                    .into(),
            );
        }
        Ok(())
    }
}

pub(super) struct Projection {
    source: native::NativeSource,
    sites: Vec<(String, Span)>,
    interfaces: Vec<Value>,
}

fn audit_trust(check: &mut Check, options: &Options) -> (Vec<(String, Span)>, Vec<Value>) {
    let mut interfaces = Vec::new();
    let active = active_foreign_functions(check);
    for (id, function) in check.project.functions.iter().enumerate() {
        if !active[id] {
            continue;
        }
        if !function
            .function
            .foreign
            .as_ref()
            .is_some_and(|foreign| foreign.contract)
        {
            continue;
        }
        let name = format!(
            "{}::{}",
            check.project.qualified_module(function.module),
            function.function.name
        );
        if !options.allow_c_interfaces.is_empty() && !options.allow_c_interfaces.contains(&name) {
            check.diagnostics.push(Diagnostic::error(
                "HUE-B007",
                format!("Trusted C interface '{name}' is denied by build policy"),
                function.span,
            ));
        }
        interfaces.push(json!({"name": name, "location": check.sources.location(function.span)}));
    }
    let mut trusted_sites = trusted_sites(check, &active, options.deny_trusted_c);
    if let Some(ext) = &options.external
        && ext.has_native_inputs()
    {
        trusted_sites.push((format!("target::{}", ext.name), Span::default()));
    }
    if options.deny_trusted_c {
        for (module, span) in &trusted_sites {
            if !options.allow_trusted_c.contains(module) {
                check.diagnostics.push(Diagnostic::error(
                    "HUE-B007",
                    format!("Trusted C in module '{module}' is denied by build policy"),
                    *span,
                ));
            }
        }
    }
    (trusted_sites, interfaces)
}

pub(super) fn lower_alternate(
    check: &mut Check,
    options: &Options,
    offset: usize,
) -> Option<Projection> {
    let (mut sites, interfaces) = audit_trust(check, options);
    if !check.diagnostics.is_empty() {
        return None;
    }
    for (_, span) in &mut sites {
        span.file += offset;
    }
    match native::emit_c(check, 1, options.optimizations) {
        Ok(source) => Some(Projection {
            source,
            sites,
            interfaces,
        }),
        Err(error) => {
            check.diagnostics.push(error);
            None
        }
    }
}

fn emit_ape(check: &Check, options: &Options) -> Result<native::NativeSource, Diagnostic> {
    native::emit_c(check, 1, options.optimizations).map_err(|mut error| {
        error.message = format!("{}: {}", check.project.source_os.name(), error.message);
        error
    })
}

pub(super) fn run(
    check: Check,
    alternate: Option<Projection>,
    mut options: Options,
    structured: bool,
    timings: Option<Vec<Value>>,
    cache: Value,
    package: Option<&str>,
    report: Option<&mut Value>,
) -> bool {
    if let Some(target) = options.firmware {
        return firmware::run(
            target, &check, &options, structured, timings, package, report,
        );
    }
    let (
        entry,
        mut sources,
        mut diagnostics,
        generated,
        emitted,
        trusted_sites,
        headers,
        bindings,
        header_warnings,
        warning_text,
        interfaces,
    ) = {
        let mut check = check;
        options.application_icon = check.project.application_icon.clone();
        let c_config = &check.project.c_build;
        options
            .c_includes
            .splice(..0, c_config.includes.iter().cloned());
        options
            .c_library_paths
            .splice(..0, c_config.library_paths.iter().cloned());
        options
            .c_defines
            .splice(..0, c_config.defines.iter().map(Into::into));
        let bindings = super::c_bindings(&check);
        let header_warnings = super::c_header_diagnostics(&check);
        let warning_text = (!structured).then(|| {
            check
                .project
                .c_header_diagnostics
                .iter()
                .map(|diagnostic| {
                    diagnostic
                        .render(&check.sources)
                        .replacen("error[", "warning[", 1)
                })
                .collect::<Vec<_>>()
        });
        let (mut trusted_sites, mut interfaces) = audit_trust(&mut check, &options);
        if options.emit_header && check.diagnostics.is_empty() {
            let vendor_main = options.external.as_ref().filter(|target| target.vendor_main).and_then(|target| target.vendor_entry.as_deref());
            match native::c_bridge_header_for_entry(&check, vendor_main) {
                Ok(header) => options.bridge = Some(header),
                Err(error) => check.diagnostics.push(error),
            }
        }
        let alternate = alternate.map(|other| {
            for (module, span) in other.sites {
                if !trusted_sites.iter().any(|(existing, location)| {
                    existing == &module
                        && location.start == span.start
                        && location.end == span.end
                        && check.sources.files[location.file].path
                            == check.sources.files[span.file].path
                }) {
                    trusted_sites.push((module, span));
                }
            }
            for interface in other.interfaces {
                if !interfaces.contains(&interface) {
                    interfaces.push(interface);
                }
            }
            other.source
        });
        let entry = check
            .functions
            .iter()
            .find(|f| f.signature.name == "main" && check.project.functions[f.id].module == 0)
            .map_or(Span::default(), |f| f.signature.declaration);
        let headers: Vec<_> = check
            .project
            .c_modules
            .values()
            .flat_map(|module| module.headers.iter().cloned())
            .collect();
        let start = Instant::now();
        let generated = check.diagnostics.is_empty().then(|| {
            match (options.backend, options.library) {
                (Backend::C, false) if options.external.is_some() => {
                    let target = options.external.as_ref().unwrap();
                    if target.frontend.environment==hue::resolve::TargetKind::Freestanding {
                        native::emit_c_external_freestanding(&check,options.optimizations,target.vendor_entry.as_deref().expect("validated freestanding vendor-main entry")).map(Generated::C)
                    } else if target.vendor_main {
                        native::emit_c_vendor_main(&check, options.optimizations, target.vendor_entry.as_deref().expect("validated entry")).map(Generated::C)
                    } else if let Some(symbol) = &target.vendor_entry {
                        native::emit_c_archive(&check, options.optimizations).and_then(|source| {
                            if source.exports.contains(symbol) {
                                Ok(Generated::C(source))
                            } else {
                                Err(Diagnostic::error(
                                    "HUE-N001",
                                    format!(
                                        "vendor entry '{symbol}' must name a Hue ffi export fn"
                                    ),
                                    entry,
                                ))
                            }
                        })
                    } else {
                        native::emit_c(&check, 1, options.optimizations).map(Generated::C)
                    }
                }
                (Backend::C, false) if options.ape => emit_ape(&check, &options)
                    .and_then(|source| {
                        ape::combine(source, alternate, check.project.source_os, entry)
                    })
                    .map(Generated::C),
                (Backend::C, false) => native::emit_c(
                    &check,
                    options
                        .jobs
                        .unwrap_or_else(|| thread::available_parallelism().map_or(1, usize::from)),
                    options.optimizations,
                )
                .map(Generated::C),
                (Backend::Cranelift, archive) => native::emit_cranelift_build(
                    &check,
                    options.release,
                    options.optimizations,
                    archive,
                    options.shared_cache.as_deref(),
                    options.jobs.unwrap_or_else(||thread::available_parallelism().map_or(1,usize::from)),
                )
                .map(Generated::Cranelift),
                (Backend::C, true) => {
                    native::emit_c_archive(&check, options.optimizations).map(Generated::C)
                }
            }
        });
        (
            entry,
            check.sources,
            check.diagnostics,
            generated,
            start.elapsed(),
            trusted_sites,
            headers,
            bindings,
            header_warnings,
            warning_text,
            interfaces,
        )
    };
    let output = options.output.as_deref().expect("validated output path");
    let mut phases = Value::Null;
    if let Some(generated) = generated {
        let result = generated.and_then(|generated| {
            let cranelift_cache_hit = matches!(&generated, Generated::Cranelift(plan) if plan.code.cache_hit);
            let native_body_copy_workers=match &generated{Generated::Cranelift(plan)=>plan.body_copy_workers,_=>1};
            let object_cache_times=match &generated{Generated::Cranelift(plan)=>(plan.object_cache_key_ms,plan.object_cache_lookup_ms,plan.object_cache_publish_ms),_=>(0.0,0.0,0.0)};
            let native_codegen_workers=match &generated{Generated::Cranelift(plan)=>plan.code.codegen_workers,_=>0};
            let stencil_stats=match &generated {Generated::Cranelift(plan)=>(plan.code.function_cache_hits,plan.code.function_cache_misses,plan.code.function_cache_read_ms,plan.code.function_cache_publish_ms),_=>(0,0,0.0,0.0)};
            let (generated, object, optimize_ms, lower_ms, machine_codegen_ms, object_ms) = match &generated {
                Generated::C(source) => (source, None, source.optimization_ms, 0.0, 0.0, 0.0),
                Generated::Cranelift(plan) => (&plan.foreign, Some(plan.code.bytes.as_slice()), plan.optimization_ms, plan.code.lower_ms, plan.code.codegen_ms, plan.code.object_ms),
            };
            let emit_ms = (super::ms(emitted) - optimize_ms - lower_ms - machine_codegen_ms - object_ms).max(0.0);
            let built = compile(&sources, &options, output, generated, object, &headers).map_err(|failure| {
                let message = failure.message;
                let tool_failure = message.starts_with("host ") && message.contains("could not start");
                let bundle_failure = message.starts_with("bundled native tool");
                let linker_failure = message.starts_with("linker override ");
                let span = failure.origin.map_or(entry, |origin| {
                    compiler_span(&mut sources, generated, &headers, &message).unwrap_or(origin)
                });
                let mut diagnostic = Diagnostic::error("HUE-B006", message, span);
                if bundle_failure {
                    diagnostic.help.push("Extract the complete Hue package and keep libexec beside hue.exe.".into());
                } else if linker_failure {
                    let help = if cfg!(windows) {
                        "Use a Windows x64 LLD build, or omit --linker to use bundled LLD."
                    } else {
                        "Use --linker with a linker name supported by the host compiler driver, or select Clang with --cc clang to use a linker path."
                    };
                    diagnostic.help.push(help.into());
                } else if tool_failure {
                    diagnostic.help.push("Use an installed host C11 compiler with --cc.".into());
                }
                diagnostic
            })?;
            phases = json!({
                "backend": options.backend.name(),
                "emit_ms": emit_ms,
                "optimize_ms": optimize_ms,
                "storage_elision": options.optimizations.storage_elision,
                "instrument_trust": options.optimizations.instrument_trust,
                "instrumented_postconditions": generated.instrumented_postconditions.iter().map(|span| sources.location(*span)).collect::<Vec<_>>(),
                "instrumented_local_trust": generated.instrumented_local_trust.iter().map(|site| json!({
                    "location": sources.location(site.span),
                    "reason": site.reason,
                })).collect::<Vec<_>>(),
                "promoted_storage": generated.promoted_storage,
                "shared_count_pairs_elided": generated.shared_count_pairs_elided,
                "lower_ms": lower_ms,
                "machine_codegen_ms": machine_codegen_ms,
                "cranelift_cache_hit": cranelift_cache_hit,
                "cranelift_codegen_workers": native_codegen_workers,
                "cranelift_function_cache_hits": stencil_stats.0,
                "cranelift_function_cache_misses": stencil_stats.1,
                "cranelift_function_cache_read_ms": stencil_stats.2,
                "cranelift_function_cache_publish_ms": stencil_stats.3,
                "object_ms": object_ms + built.object_write_ms,
                "object_write_ms": built.object_write_ms,
                "c_compile_ms": built.c_compile_ms,
                "c_compile_invocations": built.c_compile_invocations,
                "codegen_ms": machine_codegen_ms + built.c_compile_ms,
                "link_ms": built.link_ms,
                "publish_ms": built.publish_ms,
                "output_bytes": built.output_bytes,
                "debug_artifact_bytes": built.debug_artifact_bytes,
                "link_map_bytes": built.link_map_bytes,
                "source_bytes": built.source_bytes,
                "object_bytes": built.object_bytes,
                "scratch_payload_bytes_upper_bound": built.source_bytes + built.object_bytes
                    + built.output_bytes + built.debug_artifact_bytes + built.link_map_bytes,
                "toolchain": built.toolchain,
                "linker": built.linker,
                "link_driver": if options.library { "archiver" } else if direct_host_link(&options,generated,object.is_some()) { "direct" } else { "c-driver" },
                "functions": generated.functions,
                "exports": generated.exports,
                "units": generated.units.len() + usize::from(object.is_some()),
                "c_units": generated.foreign_units.len() + generated.c_sources.len(),
                "c_cache_hits": built.c_cache_hits,
                "profile": if options.release { "release" } else { "development" },
                "target_cpu": if options.optimizations.target_cpu==native::TargetCpu::Native {"native"}else{"baseline"},
                "cpu_features": options.optimizations.target_cpu.features().into_iter().map(|(feature,_)|feature).collect::<Vec<_>>(),
            });
            phases["retain_unused_verified"] = json!(options.optimizations.retain_unused_verified);
            if let Some(t)=&built.c_phase_timing {
                phases["c_phase_timings"]=json!({"input_stage_wall_ms":t.input_stage_wall_ms,"cache_identity_wall_ms":t.cache_identity_wall_ms,"worker_wall_ms":t.worker_wall_ms,"hermetic_verify_wall_ms":t.hermetic_verify_wall_ms,"hermetic_reference_publish_wall_ms":t.hermetic_reference_publish_wall_ms,"preprocess_worker_elapsed_sum_ms":t.preprocess_sum_ms,"cache_lookup_worker_elapsed_sum_ms":t.cache_lookup_sum_ms,"compile_worker_elapsed_sum_ms":t.compile_sum_ms,"cache_publish_worker_elapsed_sum_ms":t.cache_publish_sum_ms,"integrated_preprocess_compile_calls":t.integrated_compile_calls,"hermetic_preprocess_hits":t.hermetic_hits,"hermetic_asm_fallbacks":t.hermetic_fallbacks,"apple_direct_preprocess_invocations":t.apple_direct_preprocess_calls});
            }
            phases["native_body_copy_workers"] = json!(native_body_copy_workers);
            phases["object_cache_key_ms"] = json!(object_cache_times.0);
            phases["object_cache_lookup_ms"] = json!(object_cache_times.1);
            phases["object_cache_publish_ms"] = json!(object_cache_times.2);
            if let Some(icon) = &options.application_icon {
                phases["application_icon"] = json!({"path":icon.path,"sha256":icon.sha256,"bytes":icon.bytes,"width":icon.width});
                #[cfg(target_os = "macos")]
                { phases["application_bundle"] = json!(output.with_file_name(format!("{}.app",output.file_name().unwrap().to_string_lossy()))); }
                #[cfg(target_os = "linux")]
                { phases["desktop_entry"] = json!(output.with_file_name(format!("{}.desktop-entry",output.file_name().unwrap().to_string_lossy()))); }
            }
            if options.emit_header {
                phases["header"] = json!(external::output_dir(output).join(external::BRIDGE));
            }
            if let Some(ext) = &options.external {
                phases["target"] = ext.summary();
                phases["link_driver"] = json!("external");
                phases["adapters"] = json!(ext.tools.sources.len());
                phases["checked_objects"] = json!(built.c_compile_invocations + ext.tools.startup.len());
                phases["generated_dir"] = json!(external::output_dir(output));
                phases["packaged"] = json!(options.package_target);
                phases["deployed"] = json!(options.deploy);
            }
            if options.ape {
                phases["target"] = json!("ape");
                phases["hosts"] = json!(["windows", "linux"]);
                phases["c_abi"] = json!("sysv64");
            }
            Ok(())
        });
        if let Err(error) = result {
            diagnostics.push(error);
        }
    }
    let ok = diagnostics.is_empty();
    if structured {
        let mut response = json!({
            "ok": ok,
            "status": if ok { "BUILT" } else { "REJECTED" },
            "diagnostics": diagnostics.iter().map(|d| d.json(&sources)).collect::<Vec<_>>(),
            "verification_cache": cache,
            "native": phases,
            "c_bindings": bindings,
            "c_header_diagnostics": header_warnings,
            "trusted_c_interfaces": interfaces,
            "trusted_c": trusted_sites.iter().map(|(module, span)| json!({
                "module": module, "location": sources.location(*span),
            })).collect::<Vec<_>>(),
        });
        if ok {
            response["output"] = json!(output);
        }
        if let Some(timings) = timings {
            response["timings"] = json!(timings);
        }
        if let Some(name) = package {
            response["package"] = json!(name);
            response["kind"] = json!(if options.library { "lib" } else { "exe" });
        }
        if let Some(report) = report {
            *report = response;
        } else {
            println!("{response}");
        }
    } else {
        for warning in warning_text.into_iter().flatten() {
            eprint!("{warning}");
        }
        for diagnostic in &diagnostics {
            eprint!("{}", diagnostic.render(&sources));
        }
        if ok {
            println!("Built {}", output.display());
            if options.emit_header {
                println!(
                    "Header {}",
                    external::output_dir(output)
                        .join(external::BRIDGE)
                        .display()
                );
            }
            if options.optimizations.instrument_trust {
                println!(
                    "Instrumented {} foreign result postcondition(s) and {} local trust premise(s).",
                    phases["instrumented_postconditions"]
                        .as_array()
                        .map_or(0, Vec::len),
                    phases["instrumented_local_trust"]
                        .as_array()
                        .map_or(0, Vec::len)
                );
            }
            if !trusted_sites.is_empty() {
                eprintln!(
                    "Build includes {} trusted foreign site(s).",
                    trusted_sites.len()
                );
            }
            if timings.is_some() {
                eprintln!(
                    "native emit {:.3} ms  codegen {:.3} ms  link {:.3} ms  publish {:.3} ms",
                    phases["emit_ms"].as_f64().unwrap(),
                    phases["codegen_ms"].as_f64().unwrap(),
                    phases["link_ms"].as_f64().unwrap(),
                    phases["publish_ms"].as_f64().unwrap(),
                );
                if options.backend == Backend::Cranelift {
                    eprintln!(
                        "native optimize {:.3} ms  lower {:.3} ms  machine codegen {:.3} ms  object {:.3} ms  C compile {:.3} ms",
                        phases["optimize_ms"].as_f64().unwrap(),
                        phases["lower_ms"].as_f64().unwrap(),
                        phases["machine_codegen_ms"].as_f64().unwrap(),
                        phases["object_ms"].as_f64().unwrap(),
                        phases["c_compile_ms"].as_f64().unwrap(),
                    );
                }
            }
        }
    }
    ok
}

fn active_foreign_functions(check: &Check) -> Vec<bool> {
    let project = &check.project;
    let mut active = vec![false; project.functions.len()];
    let mut pending: Vec<_> = project
        .functions
        .iter()
        .enumerate()
        .filter_map(|(id, function)| check.is_trust_audit_root(function.module).then_some(id))
        .collect();
    while let Some(id) = pending.pop() {
        if std::mem::replace(&mut active[id], true) {
            continue;
        }
        if let Some(function) = check.functions.get(id) {
            pending.extend(function.callees.iter().copied());
        }
    }
    active
}

fn trusted_sites(check: &Check, active: &[bool], deny_by_default: bool) -> Vec<(String, Span)> {
    let project = &check.project;
    let mut sites = BTreeSet::new();
    let mut add = |module, span: Span| {
        sites.insert((
            project.qualified_module(module),
            span.file,
            span.start,
            span.end,
        ));
    };
    let active_std_modules: BTreeSet<_> = project
        .functions
        .iter()
        .enumerate()
        .filter(|(id, function)| active[*id] && project.is_std_module(function.module))
        .map(|(_, function)| function.module)
        .collect();
    for (&id, module) in &project.c_modules {
        if project.is_std_module(id) && !active_std_modules.contains(&id) {
            continue;
        }
        for (_, span) in module.sources.iter().chain(&module.headers) {
            add(id, *span);
        }
        for block in &module.blocks {
            add(id, block.span);
        }
    }
    for (_, span) in project.links.values() {
        add(0, *span);
    }
    for (id, function) in check.functions.iter().enumerate() {
        if !active[id] {
            continue;
        }
        let module = project.functions[id].module;
        if deny_by_default {
            super::lint::visit_inline_c(function, &mut add);
        }
        if function
            .signature
            .foreign
            .is_some_and(|foreign| matches!(foreign.trust, Some(ForeignTrust::Declared { .. })))
            || function
                .signature
                .ffi
                .as_ref()
                .is_some_and(|ffi| ffi.trusted_caller)
        {
            add(module, function.signature.declaration);
        }
        let Some(report) = check.reports.get(id) else {
            continue;
        };
        for span in &report.trusted_c {
            let owner = report
                .reached_calls
                .iter()
                .find(|call| call.span == *span)
                .and_then(|call| {
                    check
                        .functions
                        .get(call.callee)
                        .filter(|function| function.signature.foreign.is_some())
                        .map(|_| project.functions[call.callee].module)
                })
                .unwrap_or(module);
            add(owner, *span);
        }
    }
    sites
        .into_iter()
        .map(|(module, file, start, end)| (module, Span::new(file, start, end)))
        .collect()
}

const WORK_DIR: &str = ".hue-native";
const OWNER: &[u8] = b"Hue native build workspace v1\n";
const BINARY: &str = "program.exe";
const ARCHIVE: &str = "program.a";
const DEBUG_TWIN: &str = "program.debug";
const LINK_MAP: &str = "program.map";
const HEADER: &str = "program.h";
const EXPORTS: &str = "exports.def";
const APPLICATION_ICON: &str = "application-icon.obj";
const RUN_OWNER: &str = "target";
const RUN_OWNER_TEMP: &str = "target.tmp";
const INCLUDE: &[u8] = b"#include \"program.h\"\n";

struct Toolchain {
    driver: OsString,
    linker: Option<Linker>,
    #[cfg(all(target_os="macos",target_arch="aarch64"))]
    apple_cache: Option<apple_c_cache::Identity>,
}

enum Linker {
    #[cfg(windows)]
    Bundled(PathBuf),
    Override(PathBuf),
    #[cfg(not(windows))]
    DriverName(OsString),
}

impl Toolchain {
    #[cfg(windows)]
    fn select(options: &Options, needs_c_driver: bool) -> Result<Self, String> {
        if options.cc.is_some() {
            return Err("Windows builds use the native tools installed with Hue".into());
        }
        let bin = hue::installation::bundled_native_tools()
            .map_err(|error| format!("bundled native toolchain unavailable: {error}"))?;
        Self::select_bundled(
            &bin,
            options.linker.as_deref(),
            needs_c_driver,
            !options.library,
        )
    }

    #[cfg(all(windows, test))]
    fn from_bundled_bin(bin: &Path, override_linker: Option<&OsStr>) -> Result<Self, String> {
        Self::select_bundled(bin, override_linker, true, true)
    }

    #[cfg(windows)]
    fn select_bundled(
        bin: &Path,
        override_linker: Option<&OsStr>,
        needs_c_driver: bool,
        needs_linker: bool,
    ) -> Result<Self, String> {
        let driver = bin.join("clang.exe");
        if needs_c_driver && !driver.is_file() {
            return Err(format!(
                "bundled native tool missing at {}",
                driver.display()
            ));
        }
        let linker = if !needs_linker {
            None
        } else if let Some(linker) = override_linker {
            Some(Linker::Override(resolve_linker_path(linker)?))
        } else {
            let path = bin.join("ld.lld.exe");
            if !path.is_file() {
                return Err(format!("bundled native tool missing at {}", path.display()));
            }
            Some(Linker::Bundled(path))
        };
        Ok(Self {
            driver: driver.into_os_string(),
            linker,
        })
    }

    #[cfg(not(windows))]
    fn select(options: &Options, _needs_c_driver: bool) -> Result<Self, String> {
        let driver = options
            .cc
            .clone()
            .or_else(|| env::var_os("HUE_CC"))
            .unwrap_or_else(|| "cc".into());
        let driver = if Path::new(&driver).components().count() > 1 {
            fs::canonicalize(&driver)
                .map_err(|error| format!("{}: {error}", Path::new(&driver).display()))?
                .into_os_string()
        } else {
            driver
        };
        let linker = match options.linker.as_deref().filter(|_| !options.library) {
            Some(value) if value.is_empty() => return Err("linker override is empty".into()),
            Some(value) if value.as_encoded_bytes().contains(&b'/') => {
                Some(Linker::Override(resolve_linker_path(value)?))
            }
            Some(name) => Some(Linker::DriverName(name.to_owned())),
            None => None,
        };
        Ok(Self { driver, linker, #[cfg(all(target_os="macos",target_arch="aarch64"))] apple_cache:None })
    }

    fn name(&self) -> &'static str {
        if cfg!(windows) { "bundled" } else { "host" }
    }

    fn command(&self, dir: &Path) -> Command {
        let mut command = Command::new(&self.driver);
        command.current_dir(dir);
        #[cfg(all(target_os="macos",target_arch="aarch64"))]
        if let Some(identity)=&self.apple_cache {identity.configure(&mut command);}
        #[cfg(windows)]
        {
            let bin = Path::new(&self.driver).parent().expect("bundled bin path");
            let sysroot = bin.parent().expect("bundled sysroot");
            hue::installation::configure_native_tool(&mut command, bin);
            command
                .arg(format!("--target={}", hue::installation::WINDOWS_C_TARGET))
                .arg(option_argument("--sysroot=", sysroot))
                .arg(option_argument("--config-user-dir=", bin))
                .arg(option_argument("--config-system-dir=", bin));
        }
        command
    }

    fn check_apple_cache_identity(&self)->Result<(),String> {
        #[cfg(all(target_os="macos",target_arch="aarch64"))]
        if self.apple_cache.as_ref().is_some_and(|identity|!identity.unchanged()) {
            return Err("selected Apple toolchain changed during C object caching; retry the build".into());
        }
        Ok(())
    }

    fn linker_name(&self) -> &OsStr {
        match &self.linker {
            #[cfg(windows)]
            Some(Linker::Bundled(path)) => path.as_os_str(),
            Some(Linker::Override(path)) => path.as_os_str(),
            #[cfg(not(windows))]
            Some(Linker::DriverName(name)) => name,
            None => OsStr::new("default"),
        }
    }

    fn configure_link(&self, command: &mut Command) {
        #[cfg(windows)]
        command.arg("-static");
        match &self.linker {
            #[cfg(windows)]
            Some(Linker::Bundled(path)) => {
                command
                    .arg("-fuse-ld=lld")
                    .arg(option_argument("--ld-path=", path));
            }
            Some(Linker::Override(path)) => {
                // The shipped Clang configuration marks the default linker as LLD.
                #[cfg(windows)]
                command.arg("-fuse-ld=ld");
                command.arg(option_argument("--ld-path=", path));
            }
            #[cfg(not(windows))]
            Some(Linker::DriverName(name)) => {
                command.arg(option_argument("-fuse-ld=", name));
            }
            None => {}
        }
    }

    fn archive_command(&self, dir: &Path, objects: &[String]) -> Result<Command, String> {
        #[cfg(windows)]
        let mut command = {
            let bin = Path::new(&self.driver).parent().expect("bundled bin path");
            let tool = bin.join("llvm-ar.exe");
            if !tool.is_file() {
                return Err(format!("bundled native tool missing at {}", tool.display()));
            }
            let mut command = Command::new(tool);
            hue::installation::configure_native_tool(&mut command, bin);
            command
        };
        #[cfg(not(windows))]
        let mut command = Command::new("ar");
        command
            .current_dir(dir)
            .args(["rcs", ARCHIVE])
            .args(objects);
        Ok(command)
    }
}

fn resolve_linker_path(linker: &OsStr) -> Result<PathBuf, String> {
    let path = std::path::absolute(linker)
        .map_err(|error| format!("linker override '{}': {error}", Path::new(linker).display()))?;
    match fs::metadata(&path) {
        Ok(metadata) if metadata.is_file() => Ok(path),
        Ok(_) => Err(format!(
            "linker override '{}' is not a file",
            path.display()
        )),
        Err(error) => Err(format!("linker override '{}': {error}", path.display())),
    }
}

fn option_argument(prefix: &str, value: impl AsRef<OsStr>) -> OsString {
    let mut argument = OsString::from(prefix);
    argument.push(value);
    argument
}

struct Workspace {
    dir: PathBuf,
    root: PathBuf,
    _output_lock: Option<File>,
    _root_lock: File,
}

fn workspace_slot(output: &Path, shared_root: bool) -> Option<String> {
    shared_root.then(|| {
        let name = output
            .file_name()
            .expect("validated output basename")
            .to_string_lossy();
        let name = if cfg!(windows) {
            Cow::Owned(name.to_ascii_lowercase())
        } else {
            name
        };
        if name.len() <= 24 {
            return format!("o-{name}");
        }
        // Keep lock path components bounded even for long package names.
        let key = blake3::hash(name.as_bytes()).to_hex();
        format!("h-{}", &key.as_str()[..24])
    })
}

impl Workspace {
    fn open(parent: &Path, slot: Option<&str>) -> io::Result<Self> {
        let root = parent.join(WORK_DIR);
        let root_lock = workspace_lock(&root, slot.is_some())?;
        let output_lock = slot
            .map(|slot| workspace_lock(&root.join(slot), false))
            .transpose()?;
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_name().to_str().is_some_and(is_run_name)
                && slot.is_none_or(|slot| run_belongs_to(&path, slot))
            {
                clear_run(&path)?;
            }
        }
        let mut epoch = SystemTime::UNIX_EPOCH
            .elapsed()
            .unwrap_or_default()
            .as_nanos();
        let dir = loop {
            let candidate = root.join(format!("run-{}-{epoch}", std::process::id()));
            match fs::create_dir(&candidate) {
                Ok(()) => break candidate,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => epoch += 1,
                Err(error) => return Err(error),
            }
        };
        let workspace = Self {
            dir,
            root,
            _output_lock: output_lock,
            _root_lock: root_lock,
        };
        if let Some(slot) = slot {
            let temporary = workspace.dir.join(RUN_OWNER_TEMP);
            fs::write(&temporary, slot)?;
            fs::rename(temporary, workspace.dir.join(RUN_OWNER))?;
        }
        Ok(workspace)
    }
}

fn run_belongs_to(dir: &Path, slot: &str) -> bool {
    let owner = dir.join(RUN_OWNER);
    if !plain_metadata(dir).is_ok_and(|meta| meta.is_dir())
        || !plain_metadata(&owner).is_ok_and(|meta| meta.is_file())
    {
        return false;
    }
    let mut marker = Vec::new();
    File::open(owner)
        .and_then(|file| file.take(slot.len() as u64 + 1).read_to_end(&mut marker))
        .is_ok()
        && marker == slot.as_bytes()
}

fn workspace_lock(dir: &Path, shared: bool) -> io::Result<File> {
    // Serialize marker initialization within this process. Per-output locks
    // remain independent after their markers are ready.
    static OPENING: Mutex<()> = Mutex::new(());
    let _opening = OPENING.lock().expect("workspace initialization lock");
    let created = match fs::create_dir(dir) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
        Err(error) => return Err(error),
    };
    if !plain_metadata(dir)?.is_dir() {
        return Err(io::Error::other("build workspace is not a real directory"));
    }
    let owner = dir.join("owner");
    if created {
        let temporary = dir.join("owner.tmp");
        let mut marker = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        marker.write_all(OWNER)?;
        drop(marker);
        fs::rename(temporary, &owner)?;
    }
    // A different process can observe the directory before its creator
    // publishes the marker.
    let mut attempts = 0;
    loop {
        match plain_metadata(&owner) {
            Ok(meta) if meta.is_file() => break,
            Err(error) if error.kind() == io::ErrorKind::NotFound && attempts < 5 => {}
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {
                return Err(io::Error::other(
                    "build workspace has no regular ownership marker",
                ));
            }
        }
        attempts += 1;
        thread::sleep(Duration::from_millis(5));
    }
    let mut lock = OpenOptions::new().read(true).write(true).open(owner)?;
    let locked = if shared {
        lock.try_lock_shared()
    } else {
        lock.try_lock()
    };
    locked.map_err(|error| io::Error::other(format!("cannot lock build workspace: {error}")))?;
    let mut marker = Vec::new();
    (&mut lock)
        .take(OWNER.len() as u64 + 1)
        .read_to_end(&mut marker)?;
    if marker != OWNER {
        return Err(io::Error::other(
            "build workspace ownership marker is unrecognized",
        ));
    }
    Ok(lock)
}

fn is_run_name(name: &str) -> bool {
    name.strip_prefix("run-")
        .and_then(|suffix| suffix.split_once('-'))
        .is_some_and(|(pid, epoch)| pid.parse::<u32>().is_ok() && epoch.parse::<u128>().is_ok())
}

fn clear_run(dir: &Path) -> io::Result<()> {
    if !plain_metadata(dir)?.is_dir() {
        return Err(io::Error::other(
            "build staging path is not a real directory",
        ));
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let unit = name
            .strip_prefix("unit")
            .and_then(|name| name.split_once('.'));
        let is_unit = unit.is_some_and(|(number, extension)| {
            number.parse::<usize>().is_ok()
                && matches!(extension, "c" | "o" | "i" | "mi" | "a" | "lib" | "dll")
        });
        let is_blob = name
            .strip_prefix("hue_blob_")
            .and_then(|key| key.strip_suffix(".bin"))
            .is_some_and(|index| !index.is_empty() && index.bytes().all(|c| c.is_ascii_digit()));
        if ![
            HEADER,
            BINARY,
            ARCHIVE,
            DEBUG_TWIN,
            LINK_MAP,
            EXPORTS,
            APPLICATION_ICON,
            RUN_OWNER,
            RUN_OWNER_TEMP,
            "start.S",
            "link.ld",
            "memory.c",
            "stdlib.h",
            "string.h",
            "firmware.bin",
            "program.com",
            "program.com.dbg",
            "opaque.h",
            external::BRIDGE,
            external::ABI,
            "hue_libraries.c",
            "hue_libraries.h",
        ]
        .contains(&name)
            && !is_blob
            && !is_unit
            && !huelib_consumer::is_staged_library(name)
            && name!="hermetic-overlay.json"
            && !name.strip_prefix("hermetic-").and_then(|n|n.strip_suffix(".input")).is_some_and(|n|n.parse::<usize>().is_ok())
        {
            continue;
        }
        match fs::remove_file(entry.path()) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    fs::remove_dir(dir)
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = clear_run(&self.dir);
    }
}

/// Optional measurements. Worker sums are elapsed-time sums, not CPU time or
/// disjoint wall phases; multiple C workers can overlap.
#[derive(Default)]
struct CPhaseTiming {
    input_stage_wall_ms:f64,
    cache_identity_wall_ms:f64,
    worker_wall_ms:f64,
    hermetic_verify_wall_ms:f64,
    hermetic_reference_publish_wall_ms:f64,
    preprocess_sum_ms:f64,
    cache_lookup_sum_ms:f64,
    compile_sum_ms:f64,
    cache_publish_sum_ms:f64,
    integrated_compile_calls:usize,
    hermetic_hits:usize,
    hermetic_fallbacks:usize,
    apple_direct_preprocess_calls:usize,
}
#[derive(Default)]
struct CUnitTiming {
    hit:bool,
    preprocess_ms:f64,
    cache_lookup_ms:f64,
    compile_ms:f64,
    cache_publish_ms:f64,
    integrated_compile:bool,
    hermetic_hit:bool,
    hermetic_fallback:bool,
    apple_direct_preprocess:bool,
    fast_record:Option<(String,String)>,
}
fn optional_elapsed(start:Option<Instant>)->f64 {start.map_or(0.,|s|super::ms(s.elapsed()))}
struct Built {
    c_compile_ms: f64,
    c_compile_invocations: usize,
    object_write_ms: f64,
    link_ms: f64,
    publish_ms: f64,
    output_bytes: u64,
    debug_artifact_bytes: u64,
    link_map_bytes: u64,
    object_bytes: u64,
    source_bytes: u64,
    toolchain: &'static str,
    linker: String,
    c_cache_hits: usize,
    c_phase_timing: Option<CPhaseTiming>,
}

struct BuildFailure {
    message: String,
    origin: Option<Span>,
}

impl From<String> for BuildFailure {
    fn from(message: String) -> Self {
        Self {
            message,
            origin: None,
        }
    }
}

impl From<&str> for BuildFailure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl BuildFailure {
    fn for_c(message: String, origin: Span) -> Self {
        Self {
            message,
            origin: Some(origin),
        }
    }
}

struct Unit {
    path: PathBuf,
    foreign: Option<Span>,
}

fn apple_cache_unit(unit:&Unit)->bool{unit.path.extension().is_some_and(|ext|ext=="c")}
fn apple_objc_unit(unit:&Unit)->bool{unit.path.extension().is_some_and(|ext|ext=="m")}

struct ForeignFlags {
    binaries: huelib_consumer::LinkInputs,
    include_dirs: Vec<PathBuf>,
    library_dirs: Vec<PathBuf>,
}

impl ForeignFlags {
    fn resolve(options: &Options) -> Result<Self, String> {
        fn directories(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
            paths
                .iter()
                .map(|path| {
                    let resolved = fs::canonicalize(path)
                        .map_err(|error| format!("{}: {error}", path.display()))?;
                    if !resolved.is_dir() {
                        return Err(format!("{} is not a directory", path.display()));
                    }
                    Ok(resolved)
                })
                .collect()
        }
        Ok(Self {
            binaries: huelib_consumer::LinkInputs::default(),
            include_dirs: directories(&options.c_includes)?,
            library_dirs: directories(&options.c_library_paths)?,
        })
    }
}

fn compile(
    sources: &Sources,
    options: &Options,
    output: &Path,
    source: &native::NativeSource,
    object: Option<&[u8]>,
    headers: &[(PathBuf, Span)],
) -> Result<Built, BuildFailure> {
    if options.optimizations.target_cpu==native::TargetCpu::Native && (!options.optimizations.target_cpu.supported() || options.external.is_some() || options.ape || options.firmware.is_some()){
        return Err("native CPU specialization requires a hosted x86-64 Windows or Linux target".into());
    }
    if options.application_icon.is_some() &&
        (options.library || options.ape || options.external.is_some() || options.firmware.is_some()
            || !cfg!(any(target_os = "windows", target_os = "linux", target_os = "macos")))
    {
        return Err("application icon requires an ordinary hosted desktop executable".into());
    }
    if options.library && (options.debug_artifact.is_some() || options.link_map.is_some()) {
        return Err("debug artifacts and link maps require an executable target".into());
    }
    if options.debug_artifact.is_some() && !options.release {
        return Err("--debug-artifact requires --release".into());
    }
    if (options.debug_artifact.is_some() || options.link_map.is_some())
        && !cfg!(any(windows, target_os = "linux"))
    {
        return Err(
            "native debug artifacts and link maps are supported on Windows and Linux".into(),
        );
    }
    let mut resolved_options;
    let options = if options.ape && !options.ape_sdk.ready() {
        // This path runs after verification, trust policy and lowering succeed.
        resolved_options = options.clone();
        resolved_options.ape_sdk = options.ape_sdk.ensure(options.install_ape)?;
        if options.package_workspace {
            super::create_parent(output)?;
        }
        &resolved_options
    } else {
        options
    };
    #[cfg(windows)]
    if options.c_hermetic_cache {
        hermetic_c::validate_output_paths([Some(output),options.debug_artifact.as_deref(),options.link_map.as_deref()].into_iter().flatten())?;
    }
    let output = build_file(output)?;
    let debug_artifact = options
        .debug_artifact
        .as_deref()
        .map(build_file)
        .transpose()?;
    let link_map = options.link_map.as_deref().map(build_file).transpose()?;
    let outputs = [
        &output,
        debug_artifact.as_ref().unwrap_or(&output),
        link_map.as_ref().unwrap_or(&output),
    ];
    if debug_artifact
        .as_ref()
        .is_some_and(|path| same_path(path, &output))
        || link_map.as_ref().is_some_and(|path| {
            same_path(path, &output)
                || debug_artifact
                    .as_ref()
                    .is_some_and(|other| same_path(path, other))
        })
    {
        return Err("choose distinct output, debug artifact and link map paths".into());
    }
    let parent = output.parent().expect("absolute output path");
    let scratch = parent.join(WORK_DIR);
    if sources
        .files
        .iter()
        .map(|file| &file.path)
        .chain(source.c_sources.iter().map(|(path, _)| path))
        .chain(headers.iter().map(|(path, _)| path))
        .chain(options.application_icon.iter().map(|icon| &icon.canonical_path))
        .filter_map(|path| fs::canonicalize(path).ok())
        .any(|file| {
            outputs.iter().any(|path| same_path(&file, path))
                || file
                    .ancestors()
                    .any(|ancestor| same_path(ancestor, &scratch))
        })
    {
        return Err("keep all source files and build outputs separate from the build workspace and from each other".into());
    }
    if options.ape {
        return ape::compile(options, &output, source, sources);
    }
    let c_count = source.units.len() + source.foreign_units.len() + source.c_sources.len();
    let object = object.filter(|_| !options.library || source.functions != 0);
    let empty_archive = options.library && c_count == 0 && object.is_none();
    #[allow(unused_mut)]
    let mut toolchain = (!empty_archive && options.external.is_none())
        .then(|| Toolchain::select(options, c_count != 0 || object.is_none()))
        .transpose()?;
    if let Some(Linker::Override(path)) = toolchain.as_ref().and_then(|tools| tools.linker.as_ref())
    {
        let path = fs::canonicalize(path)
            .map_err(|error| format!("linker override '{}': {error}", path.display()))?;
        if outputs.iter().any(|output| same_path(output, &path)) {
            return Err("linker override and build outputs must be separate files".into());
        }
        if path
            .ancestors()
            .any(|ancestor| same_path(ancestor, &scratch))
        {
            return Err("keep the linker outside the build workspace".into());
        }
    }
    let slot = workspace_slot(
        &output,
        options.package_workspace && debug_artifact.is_none() && link_map.is_none(),
    );
    let workspace = Workspace::open(parent, slot.as_deref())
        .map_err(|error| format!("cannot open build workspace: {error}"))?;
    let object_start = Instant::now();
    let direct = object
        .map(|bytes| {
            let name = object_name(c_count);
            fs::write(workspace.dir.join(&name), bytes).map_err(|error| error.to_string())?;
            Ok::<_, String>(name)
        })
        .transpose()?;
    let object_write_ms = direct
        .as_ref()
        .map_or(0.0, |_| super::ms(object_start.elapsed()));
    let write = Instant::now();
    let mut source_bytes = 0;
    if !source.units.is_empty() || !source.foreign_units.is_empty() {
        fs::write(workspace.dir.join(HEADER), &source.header).map_err(|error| error.to_string())?;
        source_bytes = source.header.len() as u64;
    }
    let mut units = Vec::with_capacity(c_count);
    for (index, unit) in source.units.iter().enumerate() {
        let path = PathBuf::from(c_name(index));
        let file = File::create(workspace.dir.join(&path)).map_err(|error| error.to_string())?;
        let mut writer = BufWriter::new(file);
        writer
            .write_all(INCLUDE)
            .and_then(|()| writer.write_all(unit.as_bytes()))
            .and_then(|()| writer.flush())
            .map_err(|error| error.to_string())?;
        source_bytes += (unit.len() + INCLUDE.len()) as u64;
        units.push(Unit {
            path,
            foreign: None,
        });
    }
    for unit in &source.foreign_units {
        let path = PathBuf::from(c_name(units.len()));
        fs::write(workspace.dir.join(&path), &unit.text)
            .map_err(|error| BuildFailure::for_c(error.to_string(), unit.origin))?;
        source_bytes += unit.text.len() as u64;
        units.push(Unit {
            path,
            foreign: Some(unit.origin),
        });
    }
    for (path, origin) in &source.c_sources {
        source_bytes += fs::metadata(path)
            .map_err(|error| BuildFailure::for_c(format!("{}: {error}", path.display()), *origin))?
            .len();
        units.push(Unit {
            path: tool_path(path).into_owned(),
            foreign: Some(*origin),
        });
    }
    let mut flags = ForeignFlags::resolve(options)?;
    if let Some(header) = &options.bridge {
        fs::write(workspace.dir.join(external::BRIDGE), header)
            .map_err(|error| error.to_string())?;
        source_bytes += header.len() as u64;
    }
    if let Some(ext) = &options.external {
        return external::compile(
            ext,
            options,
            &output,
            sources,
            source,
            &workspace,
            &flags,
            units,
            source_bytes,
        );
    }
    if !options.library {
        flags.binaries = huelib_consumer::LinkInputs::prepare(
            &options.huelibs,
            &workspace.dir,
            &output,
            &outputs,
        )?;
    }
    let input_stage_wall_ms=if options.detailed_timings {super::ms(write.elapsed())}else{0.};
    let identity_started=options.detailed_timings.then(Instant::now);
    // Central native object caching requires an identified toolchain.
    let jobs = options
        .jobs
        .unwrap_or_else(|| thread::available_parallelism().map_or(1, usize::from));
    // An Apple tool identity hashes the complete Xcode Clang executable.
    // Avoid this cost on small builds and count only eligible C sources;
    // The C gate is unchanged; an independently identified stock Objective-C
    // path may reuse its own objects in the same participating large build.
    #[cfg(all(target_os="macos",target_arch="aarch64"))]
    let apple_workload = source.header.len() as u64 + units.iter().filter(|unit|apple_cache_unit(unit))
        .filter_map(|unit|fs::metadata(workspace.dir.join(&unit.path)).ok())
        .map(|metadata|metadata.len()).sum::<u64>();
    #[cfg(all(target_os="macos",target_arch="aarch64"))]
    let (apple_objects,apple_objc_objects) = if options.shared_cache.is_some() && apple_workload>=256*1024 && units.iter().any(apple_cache_unit) {
        toolchain.as_mut().and_then(|tools| {
            let identity=apple_c_cache::Identity::discover(options,&tools.driver,units.iter().any(apple_objc_unit))?;
            let root=options.shared_cache.as_deref()?;
            fs::create_dir_all(root).ok()?;
            let cache=c_cache::ObjectCache::open_apple_shared(root,identity.compiler).ok()?;
            let objc=identity.objc_compiler.and_then(|compiler|c_cache::ObjectCache::open_apple_objc_shared(root,compiler).ok());
            tools.driver=OsString::from("/usr/bin/cc");
            tools.apple_cache=Some(identity);
            Some((Some(cache),objc))
        }).unwrap_or((None,None))
    } else {(None,None)};
    #[cfg(not(all(target_os="macos",target_arch="aarch64")))]
    let (apple_objects,apple_objc_objects):(Option<c_cache::ObjectCache>,Option<c_cache::ObjectCache>)=(None,None);
    let shared_windows = cfg!(windows) && options.shared_cache.is_some() && !units.is_empty();
    let shared_apple=apple_objects.is_some();
    let object_cache = if apple_objects.is_some() {
        apple_objects
    } else if shared_windows {
        let root = options.shared_cache.as_deref().unwrap();
        fs::create_dir_all(root)
            .and_then(|()| {
                c_cache::ObjectCache::open_shared(
                    root,
                    Path::new(&toolchain.as_ref().expect("tools for C units").driver),
                    jobs,
                )
            })
            .ok()
    } else if !cfg!(target_os="macos") && options.c_cache && units.iter().any(|unit| unit.foreign.is_some()) {
        Some(
            c_cache::ObjectCache::open(
                &workspace.root,
                Path::new(&toolchain.as_ref().expect("tools for C units").driver),
                jobs,
            )
            .map_err(|error| format!("cannot open the C object cache: {error}"))?,
        )
    } else {
        None
    };
    let cache_for=|unit:&Unit| {
        if shared_apple && apple_objc_unit(unit) {apple_objc_objects.as_ref()}
        else {object_cache.as_ref().filter(|_|shared_windows || (shared_apple && apple_cache_unit(unit)) || (!shared_apple && unit.foreign.is_some()))}
    };
    #[cfg(windows)]
    let hermetic = if options.c_hermetic_cache && units.iter().any(|u|u.foreign.is_some()&&u.path.is_absolute()) {
        let tools=toolchain.as_ref().ok_or("hermetic C tools unavailable")?;
        let snapshot=hermetic_c::Snapshot::capture(&workspace,tools,sources,&units,options,&flags,&outputs)?;
        object_cache.as_ref().ok_or("hermetic C requires object cache")?.verify_compiler(Path::new(&tools.driver),jobs).map_err(|e|e.to_string())?;
        Some(snapshot)
    }else{None};
    #[cfg(not(windows))]let hermetic:Option<hermetic_c::Snapshot>=None;
    let cache_identity_wall_ms=optional_elapsed(identity_started);
    let compile_unit = |(index, unit): (usize, &Unit)| {
        codegen(
            toolchain.as_ref().expect("tools for C units"),
            &workspace.dir,
            sources,
            index,
            unit,
            options,
            &flags,
            cache_for(unit),
            hermetic.as_ref(),
        )
        .map_err(|message| BuildFailure {
            message,
            origin: unit.foreign,
        })
    };
    let worker_started=options.detailed_timings.then(Instant::now);
    let results=super::schedule::run_indexed(units.len(), jobs, |index| {
        compile_unit((index, &units[index]))
    })?;
    let worker_wall_ms=optional_elapsed(worker_started);
    #[cfg(not(windows))]let (hermetic_verify_wall_ms,hermetic_reference_publish_wall_ms)=(0.,0.);
    #[cfg(windows)]let (hermetic_verify_wall_ms,hermetic_reference_publish_wall_ms)=if hermetic.is_some(){
        let cache=object_cache.as_ref().ok_or("hermetic C cache unavailable")?;
        let verify=options.detailed_timings.then(Instant::now);
        cache.verify_compiler(Path::new(&toolchain.as_ref().expect("hermetic C tools").driver),jobs).map_err(|e|e.to_string())?;
        let verify_ms=optional_elapsed(verify);
        let publish=options.detailed_timings.then(Instant::now);
        cache.store_fast_batch(results.iter().filter_map(|r|r.fast_record.as_ref().map(|(fast,key)|(fast.as_str(),key.as_str())))).map_err(|e|e.to_string())?;
        (verify_ms,optional_elapsed(publish))
    }else{(0.,0.)};
    // All actual C reads and cache-reference publication are complete. The
    // ordinary linker must be free to create/rename its private output.
    drop(hermetic);
    let c_cache_hits=results.iter().filter(|result|result.hit).count();
    let c_phase_timing=options.detailed_timings.then(||{
        let mut t=CPhaseTiming{input_stage_wall_ms,cache_identity_wall_ms,worker_wall_ms,hermetic_verify_wall_ms,hermetic_reference_publish_wall_ms,..Default::default()};
        for result in &results {
            t.preprocess_sum_ms+=result.preprocess_ms;t.cache_lookup_sum_ms+=result.cache_lookup_ms;
            t.compile_sum_ms+=result.compile_ms;t.cache_publish_sum_ms+=result.cache_publish_ms;
            t.integrated_compile_calls+=usize::from(result.integrated_compile);t.hermetic_hits+=usize::from(result.hermetic_hit);t.hermetic_fallbacks+=usize::from(result.hermetic_fallback);t.apple_direct_preprocess_calls+=usize::from(result.apple_direct_preprocess);
        }
        t
    });
    if let Some(tools)=&toolchain {tools.check_apple_cache_identity()?;}
    let c_compile_ms = if units.is_empty() {
        0.0
    } else {
        super::ms(write.elapsed())
    };
    let c_compile_invocations = units.len() - c_cache_hits
        + units.iter().filter(|unit|cache_for(unit).is_some()).count() - results.iter().filter(|r|r.hermetic_hit).count();
    let start = Instant::now();
    #[allow(unused_mut)]
    let mut objects: Vec<_> = direct
        .into_iter()
        .chain((0..units.len()).map(object_name))
        .collect();
    #[cfg(windows)]
    if let Some(icon) = &options.application_icon {
        let name = APPLICATION_ICON.to_string();
        let bytes = app_icon_windows::resource_object(icon)?;
        fs::write(workspace.dir.join(&name), bytes).map_err(|error| error.to_string())?;
        objects.push(name);
    }
    #[cfg(windows)]
    if !options.library && !source.exports.is_empty() {
        let contents = format!("EXPORTS\n{}\n", source.exports.join("\n"));
        fs::write(workspace.dir.join(EXPORTS), &contents).map_err(|error| error.to_string())?;
        source_bytes += contents.len() as u64;
    }
    let binary = workspace
        .dir
        .join(if options.library { ARCHIVE } else { BINARY });
    let debug_binary = workspace.dir.join(DEBUG_TWIN);
    let linker = if empty_archive {
        fs::write(&binary, b"!<arch>\n").map_err(|error| error.to_string())?;
        "none".into()
    } else if options.library {
        let tools = toolchain.as_ref().expect("tools for archive members");
        let command = tools.archive_command(&workspace.dir, &objects)?;
        let archiver = command.get_program().to_string_lossy().into_owned();
        invoke(command, tools.name(), "archiving")?;
        archiver
    } else {
        let tools = toolchain.as_ref().expect("tools for linking");
        let linker = tools.linker_name().to_string_lossy().into_owned();
        let command_name = options
            .linker
            .is_some()
            .then(|| format!("linker override '{linker}'"));
        let command_name = command_name.as_deref().unwrap_or(tools.name());
        let link = |strip, map, phase| {
            let command = link_command(
                tools,
                &workspace.dir,
                &objects,
                &source.links,
                &source.exports,
                &flags,
                LinkOptions {
                    direct: direct_host_link(options,source,object.is_some()),
                    strip,
                    map,
                    debug_twin: debug_artifact.is_some(),
                },
            )?;
            invoke(command, command_name, phase).map_err(BuildFailure::from)
        };
        if debug_artifact.is_some() {
            // Keep the linker's output basename the same for both passes: PE/COFF
            // uses it in the export table (including its size and addresses).
            link(false, false, "linking the debug artifact")?;
            fs::rename(&binary, &debug_binary)
                .map_err(|error| format!("cannot stage debug artifact: {error}"))?;
        }
        link(options.release, link_map.is_some(), "linking")?;
        linker
    };
    let link_ms = super::ms(start.elapsed());
    let publish = Instant::now();
    let object_bytes = objects
        .iter()
        .try_fold(0, |bytes, name| {
            fs::metadata(workspace.dir.join(name)).map(|meta| bytes + meta.len())
        })
        .map_err(|error| error.to_string())?;
    let output_bytes = fs::metadata(&binary)
        .map_err(|error| error.to_string())?
        .len();
    let artifact_size = |file: &Path, requested: bool| {
        if requested {
            fs::metadata(file)
                .map(|metadata| metadata.len())
                .map_err(|error| format!("cannot read native build artifact: {error}"))
        } else {
            Ok(0)
        }
    };
    let debug_artifact_bytes = artifact_size(&debug_binary, debug_artifact.is_some())?;
    let staging_map = workspace.dir.join(LINK_MAP);
    let link_map_bytes = artifact_size(&staging_map, link_map.is_some())?;
    if let Some(path) = debug_artifact {
        match_debug_artifact(&binary, &debug_binary)?;
        publish_file(&debug_binary, &path)?;
    }
    if let Some(path) = link_map {
        publish_file(&staging_map, &path)?;
    }
    if options.emit_header {
        external::publish_sources(&workspace.dir, &output, &[external::BRIDGE.into()])?;
    }
    flags.binaries.publish()?;
    #[cfg(target_os = "macos")]
    if let Some(icon) = &options.application_icon {
        app_icon_macos::publish(icon, &binary, &output)?;
    }
    #[cfg(target_os = "linux")]
    if let Some(icon) = &options.application_icon {
        app_icon_linux::publish(icon, &binary, &output)?;
    }
    publish_file(&binary, &output)?;
    Ok(Built {
        c_compile_ms,
        c_compile_invocations,
        object_write_ms,
        link_ms,
        publish_ms: super::ms(publish.elapsed()),
        output_bytes,
        debug_artifact_bytes,
        link_map_bytes,
        object_bytes,
        source_bytes,
        toolchain: toolchain.as_ref().map_or("none", Toolchain::name),
        linker,
        c_cache_hits,
        c_phase_timing,
    })
}

fn build_file(path: &Path) -> Result<PathBuf, String> {
    let resolved = absolute_file(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if in_workspace(path) || in_workspace(&resolved) {
        return Err("choose build output paths outside the build workspace".into());
    }
    match plain_metadata(&resolved) {
        Ok(meta) if !meta.is_file() => Err(format!("{} must be a regular file", path.display())),
        Ok(_) => Ok(resolved),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(resolved),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn publish_file(staged: &Path, path: &Path) -> Result<(), String> {
    fs::rename(staged, path).map_err(|error| format!("cannot publish {}: {error}", path.display()))
}

fn match_debug_artifact(binary: &Path, debug_binary: &Path) -> Result<(), String> {
    use object::{Object, ObjectSection, SectionFlags};
    use std::io::{Seek, SeekFrom};

    let executable = fs::read(binary).map_err(|error| error.to_string())?;
    let symbols = fs::read(debug_binary).map_err(|error| error.to_string())?;
    let parse_error = |error: object::Error| format!("cannot match debug artifact: {error}");
    let native = object::File::parse(&*executable).map_err(parse_error)?;
    let debug = object::File::parse(&*symbols).map_err(parse_error)?;
    let mismatch = "debug artifact link changed loaded image layout or contents";
    if native.entry() != debug.entry()
        || native.relative_address_base() != debug.relative_address_base()
    {
        return Err(mismatch.into());
    }
    for section in native.sections() {
        match section.flags() {
            SectionFlags::Elf { sh_flags, .. } if sh_flags.0 & object::elf::SHF_ALLOC.0 != 0 => {}
            SectionFlags::Coff { .. } => {}
            _ => continue,
        }
        let name = section.name().map_err(parse_error)?;
        let other = debug.section_by_name(name).ok_or(mismatch)?;
        if section.address() != other.address()
            || section.size() != other.size()
            || (!matches!(name, ".buildid" | ".note.gnu.build-id")
                && section.data().map_err(parse_error)? != other.data().map_err(parse_error)?)
        {
            return Err(format!("{mismatch}: {name}"));
        }
    }
    #[cfg(windows)]
    let (source_id, target_id) = (
        windows_link::image_identity(&executable),
        windows_link::image_identity(&symbols),
    );
    #[cfg(not(windows))]
    let (source_id, target_id) = (
        native.build_id().map_err(parse_error)?,
        debug.build_id().map_err(parse_error)?,
    );
    let (source_id, target_id) = source_id
        .zip(target_id)
        .filter(|(source_id, target_id)| source_id.len() == target_id.len())
        .ok_or("linker did not emit compatible image IDs for the debug artifact")?;
    if source_id != target_id {
        // Linker IDs hash the entire image, including the sections removed by
        // stripping. Give the verified debug twin the published image's ID.
        let offset = target_id.as_ptr() as usize - symbols.as_ptr() as usize;
        let mut file = OpenOptions::new()
            .write(true)
            .open(debug_binary)
            .map_err(|error| error.to_string())?;
        file.seek(SeekFrom::Start(offset as u64))
            .and_then(|_| file.write_all(source_id))
            .map_err(|error| format!("cannot pin debug artifact identity: {error}"))?;
    }
    Ok(())
}

struct LinkOptions {
    direct: bool,
    strip: bool,
    map: bool,
    debug_twin: bool,
}

impl LinkOptions {
    fn add_flags(&self, link: &mut Command) {
        let mut flag = |name: &str| {
            if cfg!(windows) && self.direct {
                link.arg(name);
            } else {
                link.arg(option_argument("-Wl,", name));
            }
        };
        if cfg!(any(windows, target_os = "linux")) {
            flag("--gc-sections");
        }
        if self.debug_twin {
            // MinGW LLD drops .buildid under --strip-all unless requested.
            // Retain it for both passes to keep matching loaded-section RVAs.
            // On ELF, request a build ID even if the host driver doesn't.
            flag("--build-id");
        }
        if self.strip && cfg!(any(windows, target_os = "linux")) {
            flag("--strip-all");
        }
        if self.map {
            flag(&format!("--Map={LINK_MAP}"));
        }
    }
}

// The generated-only C path uses the same bundled x64 C ABI and runtime as
// directly emitted objects. Foreign C/library/adapter input retains the C driver.
fn direct_host_link(options:&Options, source:&native::NativeSource, direct_object:bool)->bool{
    cfg!(windows) && (direct_object || (options.external.is_none() && !options.ape
        && options.huelibs.is_empty()
        && options.c_includes.is_empty() && options.c_defines.is_empty() && options.c_library_paths.is_empty()
        && source.foreign_units.is_empty() && source.c_sources.is_empty() && source.links.is_empty()))
}

fn link_command(
    toolchain: &Toolchain,
    dir: &Path,
    objects: &[String],
    libraries: &[native::NativeLibrary],
    exports: &[String],
    flags: &ForeignFlags,
    options: LinkOptions,
) -> Result<Command, BuildFailure> {
    #[cfg(windows)]
    if options.direct {
        let bin = Path::new(&toolchain.driver)
            .parent()
            .expect("bundled bin path");
        let (mut link, runtime) =
            windows_link::start(bin, Path::new(toolchain.linker_name()), dir)?;
        options.add_flags(&mut link);
        link.args(objects);
        if !exports.is_empty() {
            link.arg(EXPORTS);
        }
        flags.binaries.add_to(&mut link);
        configure_libraries(&mut link, libraries, flags, true)?;
        runtime.finish(&mut link);
        return Ok(link);
    }
    let mut link = toolchain.command(dir);
    toolchain.configure_link(&mut link);
    options.add_flags(&mut link);
    link.args(objects);
    #[cfg(windows)]
    if !exports.is_empty() {
        link.arg(EXPORTS);
    }
    #[cfg(target_os = "macos")]
    link.args(
        exports
            .iter()
            .map(|symbol| format!("-Wl,-exported_symbol,_{symbol}")),
    );
    #[cfg(not(any(windows, target_os = "macos")))]
    link.args(
        exports
            .iter()
            .map(|symbol| format!("-Wl,--export-dynamic-symbol={symbol}")),
    );
    flags.binaries.add_to(&mut link);
    configure_libraries(&mut link, libraries, flags, false)?;
    link.args(["-o", BINARY]);
    Ok(link)
}

fn c_name(unit: usize) -> String {
    format!("unit{unit}.c")
}

fn object_name(unit: usize) -> String {
    format!("unit{unit}.o")
}

fn codegen(
    toolchain: &Toolchain,
    dir: &Path,
    sources: &Sources,
    index: usize,
    unit: &Unit,
    options: &Options,
    flags: &ForeignFlags,
    cache: Option<&c_cache::ObjectCache>,
    hermetic:Option<&hermetic_c::Snapshot>,
) -> Result<CUnitTiming, String> {
    let mut timing=CUnitTiming::default();
    let mut uncached_preprocessed:Option<PathBuf>=None;
    #[cfg(windows)]let sealed=hermetic.filter(|_|unit.foreign.is_some()&&unit.path.is_absolute());
    #[cfg(not(windows))]let _=hermetic;
    let input = if let Some(cache) = cache {
        toolchain.check_apple_cache_identity()?;
        let objc=cfg!(all(target_os="macos",target_arch="aarch64")) && apple_objc_unit(unit);
        let path = PathBuf::from(if objc {format!("unit{index}.mi")} else {format!("unit{index}.i")});
        let absolute = dir.join(&path);
        let mut preprocess = toolchain.command(dir);
        preprocess.args(["-std=c11", "-E"]);
        if objc {preprocess.args(["-x","objective-c"]);}
        preprocess.arg(&unit.path)
            .arg("-o")
            .arg(&path);
        configure_profile(&mut preprocess, options.release, unit.foreign.is_none());
        configure_cpu(&mut preprocess, options.optimizations.target_cpu, unit.foreign.is_none());
        if let Some(origin) = unit.foreign {
            #[cfg(windows)]let quote=sealed.map_or(dir,|x|x.virtual_scratch.as_path());
            #[cfg(not(windows))]let quote=dir;
            configure_c_flags(&mut preprocess, quote, sources, origin, options, flags);
        }
        #[cfg(windows)]let fast=if let Some(s)=sealed{
            preprocess.args(["--no-default-config","-Werror=date-time"]).env("SOURCE_DATE_EPOCH","946684800").env("TZ","UTC0");
            let key=cache.fast_key(&s.digest,&preprocess);
            let start=options.detailed_timings.then(Instant::now);
            if cache.restore_fast(&key,&dir.join(object_name(index))).map_err(|e|e.to_string())?{timing.hit=true;timing.hermetic_hit=true;timing.cache_lookup_ms=optional_elapsed(start);return Ok(timing);}
            preprocess.arg("-ivfsoverlay").arg(s.overlay()?);Some(key)
        }else{None};
        #[cfg(all(target_os="macos",target_arch="aarch64"))]
        if let Some(direct)=toolchain.apple_cache.as_ref().and_then(|identity|
            identity.direct_preprocess(&preprocess,unit.foreign.is_none(),objc,options.release)) {
            preprocess=direct;
            timing.apple_direct_preprocess=true;
        }
        let started=options.detailed_timings.then(Instant::now);
        invoke(preprocess, toolchain.name(), "C preprocessing")?;
        timing.preprocess_ms=optional_elapsed(started);
        let lookup_started=options.detailed_timings.then(Instant::now);
        toolchain.check_apple_cache_identity()?;
        #[cfg(all(target_os="macos",target_arch="aarch64"))]
        let closed=apple_c_cache::closed_c_asm(&absolute);
        #[cfg(not(all(target_os="macos",target_arch="aarch64")))]
        let closed=true;
        #[cfg(windows)]if sealed.is_some()&&!hermetic_c::closed_asm(&absolute){
            // Preserve already validated closed C preprocessing even when
            // the assembler may read files. Compile this exact .i uncached;
            // no object/fast alias publication or second unsealed -E path.
            uncached_preprocessed=Some(path.clone());timing.hermetic_fallback=true;
        }
        let found=if !closed||uncached_preprocessed.is_some() { None } else { match cache.key(&absolute, options.release, unit.foreign.is_some(),options.optimizations.target_cpu) {
            Ok(key) => {
                #[cfg(windows)]let key=if sealed.is_some(){blake3::hash(format!("Hue sealed C object v3:{key}").as_bytes()).to_hex().to_string()}else{key};
                let output = dir.join(object_name(index));
                match cache.restore(&key, &output) {
                    Ok(true) => {timing.hit=true;#[cfg(windows)]if let Some(fast)=fast{timing.fast_record=Some((fast,key));}timing.cache_lookup_ms=optional_elapsed(lookup_started);return Ok(timing);},
                    Ok(false) => {#[cfg(windows)]if let Some(fast)=fast{timing.fast_record=Some((fast,key.clone()));}Some((key, path))},
                    #[cfg(windows)]
                    Err(error) if sealed.is_some() => return Err(format!("hermetic C object cache restore failed: {error}")),
                    Err(_) if options.shared_cache.is_some() => None,
                    Err(error) => return Err(error.to_string()),
                }
            }
            #[cfg(windows)]
            Err(error) if sealed.is_some() => return Err(format!("hermetic C object cache key failed: {error}")),
            Err(_) if options.shared_cache.is_some() => None,
            Err(error) => return Err(error.to_string()),
        }};
        timing.cache_lookup_ms=optional_elapsed(lookup_started);found
    } else {
        None
    };
    timing.integrated_compile=input.is_none()&&uncached_preprocessed.is_none();
    let mut codegen = toolchain.command(dir);
    codegen.args(["-std=c11", "-c"]);
    #[cfg(windows)]if sealed.is_some()&&input.is_some(){codegen.arg("--no-default-config").env("SOURCE_DATE_EPOCH","946684800").env("TZ","UTC0");}
    if input.is_some() && cfg!(all(target_os="macos",target_arch="aarch64")) && apple_objc_unit(unit) {codegen.args(["-x","objective-c-cpp-output"]);}
    codegen.arg(input.as_ref().map(|(_,path)|path).or(uncached_preprocessed.as_ref()).unwrap_or(&unit.path))
        .arg("-o")
        .arg(object_name(index));
    if input.is_none()
        && let Some(origin) = unit.foreign
    {
        #[cfg(windows)]
        if let (Some(_),Some(snapshot))=(&uncached_preprocessed,sealed){
            // Driver-level -I/-iquote are discarded on .i input. Explicit
            // one-argument cc1 forwarding preserves assembler lookup order
            // without sending C source through preprocessing again.
            configure_asm_search(&mut codegen, dir, sources, origin, flags, snapshot.asm_system_paths(toolchain)?);
        }else{
            configure_c_flags(&mut codegen, dir, sources, origin, options, flags);
        }
        #[cfg(not(windows))]
        configure_c_flags(&mut codegen, dir, sources, origin, options, flags);
    }
    configure_profile(&mut codegen, options.release, unit.foreign.is_none());
    configure_cpu(&mut codegen, options.optimizations.target_cpu, unit.foreign.is_none());
    // Hue's generated units are already pruned. Splitting them triples
    // intermediate object bytes on the modular workload without a size win.
    if unit.foreign.is_some() && cfg!(any(windows, target_os = "linux")) {
        codegen.args(["-ffunction-sections", "-fdata-sections"]);
    }
    let started=options.detailed_timings.then(Instant::now);
    invoke(codegen, toolchain.name(), "code generation")?;
    timing.compile_ms=optional_elapsed(started);
    if let (Some(cache), Some((key, preprocessed))) = (cache, input) {
        let started=options.detailed_timings.then(Instant::now);
        toolchain.check_apple_cache_identity()?;
        if let Err(error) =
            cache.store(&key, &dir.join(object_name(index)), &dir.join(preprocessed))
            && options.shared_cache.is_none()
        {
            return Err(error.to_string());
        }
        timing.cache_publish_ms=optional_elapsed(started);
    }
    Ok(timing)
}

fn configure_cpu(command:&mut Command,cpu:native::TargetCpu,generated:bool){
    for (_,flag) in cpu.features(){command.arg(flag);}
    if generated && cpu==native::TargetCpu::Native {command.arg("-ffp-contract=off");}
}

fn configure_profile(command: &mut Command, release: bool, generated: bool) {
    if release {
        command.arg("-O2");
        // Allow Clang to optimize verified Hue helpers across local call edges.
        // Preserve the historical profile of foreign and vendor translation units.
        if !generated {
            command.arg("-fno-inline");
        }
    } else {
        command.arg("-O0");
    }
}

#[cfg(windows)]
fn configure_asm_search(
    command:&mut Command, scratch:&Path, sources:&Sources, origin:Span,
    flags:&ForeignFlags, system:&[PathBuf],
){
    let mut forward=|name:&str,path:&Path|{
        command.arg("-Xclang").arg(name).arg("-Xclang").arg(tool_path(path).as_ref());
    };
    forward("-iquote",scratch);
    if let Some(path)=sources.files.get(origin.file).and_then(|source|fs::canonicalize(&source.path).ok())
        && let Some(parent)=path.parent(){forward("-iquote",parent);}
    for path in &flags.include_dirs{forward("-I",path);}
    for path in system{forward("-internal-isystem",path);}
}

fn configure_c_flags(
    command: &mut Command,
    scratch: &Path,
    sources: &Sources,
    origin: Span,
    options: &Options,
    flags: &ForeignFlags,
) {
    command.arg("-iquote").arg(tool_path(scratch).as_ref());
    if let Some(path) = sources
        .files
        .get(origin.file)
        .and_then(|source| fs::canonicalize(&source.path).ok())
        && let Some(parent) = path.parent()
    {
        command.arg("-iquote").arg(tool_path(parent).as_ref());
    }
    for path in &flags.include_dirs {
        command.arg("-I").arg(tool_path(path).as_ref());
    }
    for definition in &options.c_defines {
        command.arg(option_argument("-D", definition));
    }
}

// An explicitly named static archive is a link input, not a search name.
// Resolve the complete host path and pass it as one argv element. Do not
// interpret a path as a linker option or silently fall back to a named lib.
fn explicit_static_archive(name: &str, kind: LinkKind) -> Result<Option<PathBuf>, String> {
    let path = Path::new(name);
    if !path.is_absolute() { return Ok(None); }
    if kind != LinkKind::Static || !path.extension().and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("a") || ext.eq_ignore_ascii_case("lib")) {
        return Err(format!("Explicit FFI library path must name a static .a or .lib archive: {name}"));
    }
    validated_static_archive(path).map(Some)
}

fn validated_static_archive(path: &Path) -> Result<PathBuf, String> {
    let name = path.display();
    let resolved = fs::canonicalize(path).map_err(|err| format!("Static archive {name}: {err}"))?;
    if !resolved.is_file() { return Err(format!("Static archive {name} is not a regular file")); }
    let mut magic = [0u8; 8];
    File::open(&resolved).and_then(|mut file| file.read_exact(&mut magic))
        .map_err(|err| format!("Static archive {name}: {err}"))?;
    if &magic != b"!<arch>\n" { return Err(format!("Static archive {name} is not a regular ar archive")); }
    Ok(resolved)
}

// Darwin ld does not implement GNU -Bstatic/-Bdynamic. Selecting an archive
// by its complete path guarantees static linkage and preserves the driver's
// usual lazy archive-member selection. Search only explicit, canonicalized
// library directories in their already-resolved order; a .dylib cannot
// satisfy this contract, and a malformed first matching .a is an error.
#[cfg(target_os = "macos")]
fn darwin_named_static_archive(name: &str, dirs: &[PathBuf]) -> Result<PathBuf, String> {
    let filename = format!("lib{name}.a");
    for dir in dirs {
        let path = dir.join(&filename);
        match fs::symlink_metadata(&path) {
            Ok(_) => return validated_static_archive(&path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("Static archive {}: {err}", path.display())),
        }
    }
    Err(format!("Static archive {filename} not found in declared library search directories; specify c_library_path or --c-library-path (dynamic libraries cannot satisfy a static request)"))
}
fn configure_libraries(
    link: &mut Command,
    libraries: &[native::NativeLibrary],
    flags: &ForeignFlags,
    direct: bool,
) -> Result<(), BuildFailure> {
    if libraries.is_empty() {
        return Ok(());
    }
    for path in &flags.library_dirs {
        link.arg("-L").arg(tool_path(path).as_ref());
    }
    for library in libraries {
        let name = &library.name;
        if let Some(path) = explicit_static_archive(name, library.kind).map_err(|err| BuildFailure::for_c(err,library.span))? {
            link.arg(tool_path(&path).as_ref());
            continue;
        }
        if name.starts_with('-')
            || !name.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'+' | b'.')
            })
        {
            return Err(BuildFailure::for_c(
                format!("Invalid FFI library name '{name}'"),
                library.span,
            ));
        }
        #[cfg(target_os = "macos")]
        if let Some(framework) = name.strip_suffix(".framework") {
            if framework.is_empty() || library.kind != LinkKind::Dynamic {
                return Err(BuildFailure::for_c("frameworks require a nonempty dynamic name".into(), library.span));
            }
            link.arg("-framework").arg(framework);
            continue;
        }
        #[cfg(target_os = "macos")]
        if library.kind == LinkKind::Dynamic {
            link.arg(format!("-l{name}"));
            continue;
        }
        #[cfg(target_os = "macos")]
        if library.kind == LinkKind::Static {
            let archive = darwin_named_static_archive(name, &flags.library_dirs)
                .map_err(|err| BuildFailure::for_c(err, library.span))?;
            link.arg(tool_path(&archive).as_ref());
            continue;
        }
        #[cfg(windows)]
        if let Some(dll) = &library.dll_name
            && let Some(path) = windows_link::find_dll(dll, &flags.library_dirs)
        {
            link.arg(tool_path(&path).as_ref());
            continue;
        }
        let selection = match (direct, library.kind) {
            (true, LinkKind::Static) => "-Bstatic",
            (true, LinkKind::Dynamic) => "-Bdynamic",
            (false, LinkKind::Static) => "-Wl,-Bstatic",
            (false, LinkKind::Dynamic) => "-Wl,-Bdynamic",
        };
        link.arg(selection).arg(format!("-l{name}"));
    }
    if !cfg!(target_os = "macos") { link.arg(match (direct, cfg!(windows)) {
        (true, true) => "-Bstatic",
        (true, false) => "-Bdynamic",
        (false, true) => "-Wl,-Bstatic",
        (false, false) => "-Wl,-Bdynamic",
    }); }
    Ok(())
}

fn tool_path(path: &Path) -> Cow<'_, Path> {
    #[cfg(windows)]
    {
        use std::{
            os::windows::ffi::{OsStrExt, OsStringExt},
            path::{Component, Prefix},
        };
        if let Some(Component::Prefix(prefix)) = path.components().next() {
            // Clang opens verbatim paths but does not search their parent for
            // quoted includes. Pass the ordinary drive/UNC spelling instead.
            let prefix_length = match prefix.kind() {
                Prefix::VerbatimDisk(_) => 4,
                Prefix::VerbatimUNC(..) => 8,
                _ => return Cow::Borrowed(path),
            };
            let mut name = Vec::new();
            if prefix_length == 8 {
                name.extend([b'\\' as u16; 2]);
            }
            name.extend(path.as_os_str().encode_wide().skip(prefix_length));
            return Cow::Owned(PathBuf::from(OsString::from_wide(&name)));
        }
    }
    Cow::Borrowed(path)
}

fn compiler_span(
    sources: &mut Sources,
    native: &native::NativeSource,
    headers: &[(PathBuf, Span)],
    message: &str,
) -> Option<Span> {
    for line in message.lines() {
        let Some((location, _)) = line
            .split_once(": error:")
            .or_else(|| line.split_once(": fatal error:"))
        else {
            continue;
        };
        let mut pieces = location.rsplitn(3, ':');
        let (Some(column), Some(line), Some(path)) = (pieces.next(), pieces.next(), pieces.next())
        else {
            continue;
        };
        let (Ok(column), Ok(line)) = (column.parse::<usize>(), line.parse::<usize>()) else {
            continue;
        };
        let path = Path::new(path);
        let full = fs::canonicalize(path).ok();
        let matches = |other: &Path| {
            same_path(path, other)
                || full.as_ref().is_some_and(|path| {
                    fs::canonicalize(other).is_ok_and(|other| same_path(path, &other))
                })
        };
        let file = if let Some(file) = sources
            .files
            .iter()
            .position(|source| matches(&source.path))
        {
            file
        } else if let Some((declared, _)) = native
            .c_sources
            .iter()
            .chain(headers)
            .find(|(source, _)| matches(source))
        {
            // Only read files explicitly included by the project. C `#line` can
            // report arbitrary names, including paths that are not build inputs.
            sources.add(declared.clone(), fs::read_to_string(declared).ok()?)
        } else {
            continue;
        };
        let text = &sources.files[file].text;
        let offset = match line {
            0 => continue,
            1 => 0,
            _ => text.match_indices('\n').nth(line - 2)?.0 + 1,
        };
        let width = text[offset..].find('\n').unwrap_or(text.len() - offset);
        let mut start = offset + column.saturating_sub(1).min(width);
        while !text.is_char_boundary(start) {
            start -= 1;
        }
        let end = start
            + text[start..]
                .chars()
                .next()
                .filter(|chr| *chr != '\n')
                .map_or(0, char::len_utf8);
        return Some(Span::new(file, start, end));
    }
    None
}

fn plain_metadata(path: &Path) -> io::Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    let redirected = {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & REPARSE_POINT != 0
    };
    #[cfg(not(windows))]
    let redirected = metadata.is_symlink();
    if redirected {
        return Err(io::Error::other(
            "build paths must not be symbolic links or reparse points",
        ));
    }
    Ok(metadata)
}

fn absolute_file(path: &Path) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("expected a filename"))?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(fs::canonicalize(parent)?.join(name))
}

fn same_path(left: &Path, right: &Path) -> bool {
    left == right
        || cfg!(windows)
            && left
                .to_string_lossy()
                .eq_ignore_ascii_case(&right.to_string_lossy())
}

fn in_workspace(path: &Path) -> bool {
    path.components()
        .any(|part| same_path(Path::new(part.as_os_str()), Path::new(WORK_DIR)))
}

fn invoke(mut command: Command, toolchain: &str, phase: &str) -> Result<(), String> {
    let result = command
        .output()
        .map_err(|error| format!("{toolchain} {phase} could not start: {error}"))?;
    if result.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&result.stderr);
    let stdout = String::from_utf8_lossy(&result.stdout);
    let detail = stdout
        .lines()
        .chain(stderr.lines())
        .take(12)
        .collect::<Vec<_>>()
        .join("\n");
    Err(format!(
        "{toolchain} {phase} failed ({})\n{detail}",
        result.status
    ))
}

#[cfg(test)]
mod workspace_tests {
    use super::*;

    #[test]
    fn project_outputs_have_independent_workspaces_and_guard_the_shared_root() {
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = env::temp_dir().join(format!("hue-build-slots-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir).unwrap();

        let first = Workspace::open(&dir, Some("target-first")).unwrap();
        let second = Workspace::open(&dir, Some("target-second")).unwrap();
        assert_ne!(first.dir, second.dir);
        assert!(first.dir.is_dir() && second.dir.is_dir());
        assert!(Workspace::open(&dir, Some("target-first")).is_err());
        assert!(Workspace::open(&dir, None).is_err());

        let interrupted = first.dir.parent().unwrap().join("run-1-1");
        let untagged = first.dir.parent().unwrap().join("run-1-2");
        drop(first);
        fs::create_dir(&interrupted).unwrap();
        fs::write(interrupted.join(RUN_OWNER), "target-first").unwrap();
        fs::write(interrupted.join(ARCHIVE), []).unwrap();
        fs::create_dir(&untagged).unwrap();
        fs::write(untagged.join(RUN_OWNER_TEMP), "target-first").unwrap();
        let first = Workspace::open(&dir, Some("target-first")).unwrap();
        assert!(!interrupted.exists());
        assert!(second.dir.is_dir() && untagged.is_dir());
        drop((first, second));
        let exclusive = Workspace::open(&dir, None).unwrap();
        assert!(Workspace::open(&dir, Some("target-first")).is_err());
        assert!(!untagged.exists());
        drop(exclusive);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn explicit_static_archive_requires_real_regular_archive_and_static_selection() {
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = env::temp_dir().join(format!("Hue archive {} {nonce}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let good = dir.join("engine library.a");
        let bad = dir.join("not archive.a");
        let ext = dir.join("not archive.txt");
        fs::write(&good, b"!<arch>\n").unwrap();
        fs::write(&bad, b"!<thin>\n").unwrap();
        fs::write(&ext, b"!<arch>\n").unwrap();
        assert_eq!(explicit_static_archive(good.to_str().unwrap(), LinkKind::Static).unwrap(), Some(fs::canonicalize(&good).unwrap()));
        assert!(explicit_static_archive(good.to_str().unwrap(), LinkKind::Dynamic).is_err());
        assert!(explicit_static_archive(bad.to_str().unwrap(), LinkKind::Static).is_err());
        assert!(explicit_static_archive(ext.to_str().unwrap(), LinkKind::Static).is_err());
        assert!(explicit_static_archive(dir.join("missing.a").to_str().unwrap(), LinkKind::Static).is_err());
        assert_eq!(explicit_static_archive("engine", LinkKind::Static).unwrap(), None);
        for path in [good, bad, ext] { fs::remove_file(path).unwrap(); }
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn windows_build_uses_only_the_bundled_driver_and_linker() {
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let sysroot = env::temp_dir().join(format!("Hue tools {} {nonce}", std::process::id()));
        let bin = sysroot.join("bin");
        let driver = bin.join("clang.exe");
        let linker = bin.join("ld.lld.exe");
        fs::create_dir(&sysroot).unwrap();
        fs::create_dir(&bin).unwrap();
        assert!(
            matches!(Toolchain::from_bundled_bin(&bin, None), Err(e) if e.contains("clang.exe"))
        );
        fs::write(&linker, []).unwrap();
        let direct = Toolchain::select_bundled(&bin, None, false, true).unwrap();
        assert_eq!(direct.linker_name(), linker.as_os_str());
        assert!(!driver.exists());
        fs::remove_file(&linker).unwrap();
        fs::write(&driver, []).unwrap();
        assert!(
            matches!(Toolchain::from_bundled_bin(&bin, None), Err(e) if e.contains("ld.lld.exe"))
        );
        fs::write(&linker, []).unwrap();

        let toolchain = Toolchain::from_bundled_bin(&bin, None).unwrap();
        let mut command = toolchain.command(&sysroot);
        assert_eq!(toolchain.name(), "bundled");
        assert_eq!(command.get_program(), driver.as_os_str());
        assert_eq!(command.get_current_dir(), Some(sysroot.as_path()));
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == "PATH" && value == Some(bin.as_os_str()))
        );
        assert!(
            command
                .get_args()
                .any(|arg| arg == "--target=x86_64-w64-windows-gnu")
        );
        assert!(
            command
                .get_args()
                .any(|arg| arg == option_argument("--sysroot=", &sysroot))
        );
        toolchain.configure_link(&mut command);
        assert!(
            command
                .get_args()
                .any(|arg| arg == option_argument("--ld-path=", &linker))
        );
        assert!(command.get_args().any(|arg| arg == "-static"));
        assert!(command.get_args().any(|arg| arg == "-fuse-ld=lld"));
        assert_eq!(toolchain.linker_name(), linker.as_os_str());

        fs::remove_file(linker).unwrap();
        fs::remove_file(driver).unwrap();
        fs::remove_dir(bin).unwrap();
        fs::remove_dir(sysroot).unwrap();
    }

    #[test]
    fn linker_override_changes_only_the_link_command() {
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let sysroot = env::temp_dir().join(format!("Hue override {} {nonce}", std::process::id()));
        let bin = sysroot.join("bin");
        let driver = bin.join("clang.exe");
        let linker = sysroot.join("custom linker.exe");
        fs::create_dir(&sysroot).unwrap();
        fs::create_dir(&bin).unwrap();
        fs::write(&driver, []).unwrap();
        let select = || Toolchain::from_bundled_bin(&bin, Some(linker.as_os_str()));
        assert!(matches!(select(), Err(e) if e.starts_with("linker override ")));
        fs::write(&linker, []).unwrap();

        let toolchain = select().unwrap();
        assert_eq!(toolchain.linker_name(), linker.as_os_str());
        let mut command = toolchain.command(&sysroot);
        assert_eq!(command.get_program(), driver.as_os_str());
        assert!(
            command
                .get_args()
                .any(|arg| arg == option_argument("--sysroot=", &sysroot))
        );
        assert!(
            !command
                .get_args()
                .any(|arg| arg.to_string_lossy().starts_with("--ld-path="))
        );
        toolchain.configure_link(&mut command);
        assert!(
            command
                .get_args()
                .any(|arg| arg == option_argument("--ld-path=", &linker))
        );
        assert!(command.get_args().any(|arg| arg == "-static"));
        assert!(command.get_args().any(|arg| arg == "-fuse-ld=ld"));
        assert!(!command.get_args().any(|arg| arg == "-fuse-ld=lld"));

        fs::remove_file(linker).unwrap();
        fs::remove_file(driver).unwrap();
        fs::remove_dir(bin).unwrap();
        fs::remove_dir(sysroot).unwrap();
    }
}
