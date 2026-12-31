use std::collections::VecDeque;

use crate::{
    diag::{Diagnostic, Related, Span},
    ir::ExprKind as E,
    resolve::TargetKind,
    syntax::FunctionKind,
    target::SourceOs,
};

use super::Check;

/// Freestanding excludes reachable filesystem and loader calls. APE also
/// permits explicit trusted imports backed by portable C source. Standard
/// library discovery also loads unrelated shims, so inspect actual edges.
pub(super) fn check(result: &Check, approved_provider_leaf: Option<usize>) -> Option<Diagnostic> {
    let ape = result.project.ape;
    let freestanding = result.project.target == TargetKind::Freestanding;
    let external_target = result.project.external_target.as_ref();
    let pure_external = external_target.is_some_and(|t| t.environment==TargetKind::Freestanding);
    // Portable packages can mention the interface, even with no native
    // provider on this target. Only an edge to the actual service needs it.
    let window = if ape
        || freestanding
        || !matches!(
            result.project.source_os,
            SourceOs::Windows | SourceOs::Linux | SourceOs::Macos
        ) {
        (0..result.project.modules.len()).find(|&id| {
            result.project.is_std_module(id) && result.project.qualified_module(id) == "std::window"
        })
    } else {
        None
    };
    let net = if ape
        || freestanding
        || !matches!(
            result.project.source_os,
            SourceOs::Windows | SourceOs::Linux | SourceOs::Macos
        ) {
        (0..result.project.modules.len()).find(|&id| {
            result.project.is_std_module(id) && result.project.qualified_module(id) == "std::net"
        })
    } else {
        None
    };
    let is_process = |id| result.project.is_std_module(id)
        && (result.project.qualified_module(id) == "std::process"
            || result.project.qualified_module(id).starts_with("std::process::"));
    let process = if ape || freestanding || !matches!(result.project.source_os, SourceOs::Windows | SourceOs::Linux | SourceOs::Macos) {
        (0..result.project.modules.len()).find(|&id| is_process(id))
    } else { None };
    let is_stdio = |id| result.project.is_std_module(id)
        && result.project.qualified_module(id) == "std::io::stdio";
    let hosted = |id| {
        result.project.is_hosted_fs_module(id)
            || is_stdio(id)
            || is_process(id)
            || (result.project.is_std_module(id)
                && matches!(
                    result.project.qualified_module(id).as_str(),
                    "std::dylib" | "std::net" | "std::process"
                ))
    };
    if result.functions.len() != result.reports.len()
        || (!ape
            && external_target.is_none()
            && window.is_none()
            && net.is_none()
            && process.is_none()
            && !(0..result.project.modules.len()).any(is_stdio)
            && (!freestanding || !(0..result.project.modules.len()).any(&hosted)))
    {
        return None;
    }

    let mut visited = vec![false; result.functions.len()];
    let mut parents = vec![None; result.functions.len()];
    let mut pending = VecDeque::new();
    let slot_provider = result.project.slot_provider();
    for function in &result.functions {
        let id = function.id;
        let entry = &result.project.functions[id];
        if entry.function.kind == FunctionKind::Runtime
            && (result.project.is_runtime_entry(entry)
                || result.project.library_entry() && result.project.is_entry_package(entry.module)
                || slot_provider == Some(id)
                || function
                    .signature
                    .ffi
                    .as_ref()
                    .is_some_and(|ffi| ffi.export))
        {
            visited[id] = true;
            pending.push_back(id);
        }
    }

    let mut opaque = None;
    while let Some(id) = pending.pop_front() {
        let function = &result.functions[id];
        let entry = &result.project.functions[id];
        if let Some(capability) = unavailable_external_capability(result, entry.module) {
            return Some(diagnose(
                result,
                &parents,
                id,
                function.signature.declaration,
                format!("'{capability}' is unavailable on the selected external target"),
            ));
        }
        // A custom OS may expose the filesystem *capability* through a
        // selected provider. That does not select the canonical hosted C
        // adapters: their fallback preprocessor branches assume a real host.
        // Check the reached native definition, not every std::fs function:
        // portable status helpers, unused imports and custom provider methods
        // remain legal. Freestanding retains its separately stricter gate.
        if external_target.is_some()
            && !freestanding
            && result.project.source_os == SourceOs::Other
            && result.project.is_std_module(entry.module)
            && matches!(result.project.qualified_module(entry.module).as_str(),
                "std::fs" | "std::fs::async_io")
            && (function.signature.foreign.is_some() || function.signature.ffi.is_some())
        {
            let mut diagnostic = diagnose(result, &parents, id, function.signature.declaration,
                format!("'{}' requires a hosted Windows, Linux or macOS filesystem adapter; the selected external target has no hosted filesystem backend",
                    qualified_name(result, id)));
            diagnostic.help = vec!["Use the target-selected FileSystem provider for supported operations. Other hosted file operations need an explicit native adapter for this target.".into()];
            return Some(diagnostic);
        }
        // Legacy OS clocks now consume the selected Clock. The remaining
        // native numeric shim still imports the hosted OS source unit, so a
        // custom OS must not reach it merely by enabling the old os capability.
        if external_target.is_some()
            && result.project.source_os == SourceOs::Other
            && result.project.is_std_module(entry.module)
            && result.project.qualified_module(entry.module) == "std::os"
            && (function.signature.foreign.is_some() || function.signature.ffi.is_some())
        {
            return Some(diagnose(result, &parents, id, function.signature.declaration,
                "std::os native helpers require a hosted Windows, Linux or macOS adapter; use the target-selected Clock for portable clock operations".into()));
        }
        if (function.signature.foreign.is_some() || function.signature.ffi.is_some())
            && result.project.host_thread_adapter_unavailable(entry.module,function.signature.generated_thread_copy)
        {
            let mut diagnostic=diagnose(result,&parents,id,function.signature.declaration,
                "the selected external target has no hosted thread backend; built-in native jobs, channels and generated dispatch require Windows, Linux or macOS".into());
            diagnostic.help=vec!["Use the target-selected ThreadJobs provider for supported scalar jobs. Hosted queues and generated threading require their own target adapter.".into()];
            return Some(diagnostic);
        }
        if Some(entry.module) == window && function.signature.foreign.is_some() {
            let mut diagnostic = diagnose(
                result,
                &parents,
                id,
                function.signature.declaration,
                format!(
                    "'{}' requires the windowing capability, available on hosted Windows, Linux or macOS",
                    qualified_name(result, id)
                ),
            );
            diagnostic.help = vec!["Use a hosted Windows, Linux or macOS backend or keep this window operation out of the target's reachable code.".into()];
            return Some(diagnostic);
        }
        if Some(entry.module) == net && function.signature.foreign.is_some() {
            return Some(diagnose(
                result,
                &parents,
                id,
                function.signature.declaration,
                "std::net requires a hosted Windows, Linux or macOS networking provider".into(),
            ));
        }
        if process.is_some() && is_process(entry.module) && function.signature.foreign.is_some() {
            return Some(diagnose(result, &parents, id, function.signature.declaration,
                "std::process requires a hosted Windows, Linux or macOS process provider".into()));
        }
        if ape && result.project.is_bound_native_provider_method(id) {
            return Some(diagnose(result,&parents,id,function.signature.declaration,
                "target 'ape' does not yet support explicit native provider method bindings; use an existing portable whole-file provider".into()));
        }
        if ape && ape_project_c_import(result, id) {
            // The checked signature is the entire Hue/C boundary. The C
            // implementation and its native effects are explicitly trusted.
            continue;
        }
        if ape && (function.signature.ffi.is_some() || function.signature.foreign.is_some()) {
            return Some(diagnose(
                result,
                &parents,
                id,
                function.signature.declaration,
                format!(
                    "target 'ape' does not support the native FFI boundary '{}'",
                    qualified_name(result, id)
                ),
            ));
        }
        if is_stdio(entry.module) && function.signature.foreign.is_some()
            && (ape || freestanding || !matches!(result.project.source_os, SourceOs::Windows | SourceOs::Linux | SourceOs::Macos))
        {
            return Some(diagnose(result, &parents, id, function.signature.declaration,
                "std::io::stdio requires a hosted Windows, Linux or macOS standard-stream provider".into()));
        }
        if freestanding && hosted(entry.module) && Some(entry.module) != net && !is_process(entry.module) && !is_stdio(entry.module) {
            return Some(diagnose(
                result,
                &parents,
                id,
                function.signature.declaration,
                format!("'{}' requires a hosted target", qualified_name(result, id)),
            ));
        }
        if pure_external && approved_provider_leaf!=Some(id) && (function.signature.foreign.is_some()
            || function.signature.ffi.as_ref().is_some())
        {
            return Some(diagnose(result,&parents,id,function.signature.declaration,
                "external freestanding targets currently require pure Hue code; native SDK imports/exports require a reviewed target boundary".into()));
        }
        if function.signature.foreign.is_some() && approved_provider_leaf!=Some(id) {
            opaque.get_or_insert((
                id,
                function.signature.declaration,
                "a foreign function can call code outside Hue's call graph",
            ));
        }
        let mut edges = Vec::new();
        let mut selectors = Vec::new();
        crate::native::capability_operands(
            function,
            |expr| match &expr.kind {
                E::Call(target, ..) => edges.push((*target, expr.span, true)),
                E::FunctionRef(target) => edges.push((*target, expr.span, false)),
                E::PackTraitRef { methods, .. }
                | E::PackTraitOwner { methods, .. }
                | E::PackTraitInline { methods, .. } => {
                    edges.extend(methods.iter().map(|target| (*target, expr.span, false)));
                }
                E::CallIndirect(..) | E::CallTrait { .. } => {
                    opaque.get_or_insert((id, expr.span, "the call uses indirect dispatch"));
                }
                E::InlineC(_) => {
                    opaque.get_or_insert((
                        id,
                        expr.span,
                        "inline C can call code outside Hue's call graph",
                    ));
                }
                _ => {}
            },
            |id| selectors.push(id),
        );
        edges.extend(
            selectors
                .into_iter()
                .map(|id| (id, function.signature.declaration, false)),
        );
        for (target, span, direct) in edges {
            // Check the caller on every edge, not merely the first visit to a
            // symbol. Direct access to a handle API is not a whole-file call.
            if ape && direct && ape_file_edge(result, id, target) {
                continue;
            }
            if let Some(was_seen) = visited.get_mut(target) {
                if !std::mem::replace(was_seen, true) {
                    parents[target] = Some((id, span));
                    pending.push_back(target);
                }
            } else {
                opaque.get_or_insert((id, span, "the compiler did not resolve the call target"));
            }
        }
    }
    let (id, span, reason) = opaque?;
    if pure_external {
        return Some(diagnose(result,&parents,id,span,
            format!("Cannot prove external freestanding target uses only pure Hue calls: {reason}")));
    }
    if ape {
        return Some(diagnose(
            result,
            &parents,
            id,
            span,
            format!("Cannot prove target 'ape' uses only supported native calls: {reason}"),
        ));
    }
    // Standard-library discovery mounts hosted modules even for a pure std project.
    // Keep the indirect-edge restriction scoped to projects actually using
    // a hosted API; direct edges above are checked regardless.
    if !freestanding
        || !result
            .project
            .dependencies
            .iter()
            .any(|edge| !result.project.is_std_module(edge.from) && hosted(edge.to))
    {
        return None;
    }
    Some(diagnose(
        result,
        &parents,
        id,
        span,
        format!(
            "Cannot prove hosted filesystem, network or dynamic loader code is unreachable: {reason}"
        ),
    ))
}

fn unavailable_external_capability(result: &Check, module: usize) -> Option<String> {
    let target = result.project.external_target.as_ref()?;
    let name = result.project.qualified_module(module);
    let capability = match name.as_str() {
        nested if nested.starts_with("std::process::") => "std::process".to_owned(),
        "std::input::gamepad::windows" => "std::gamepad".to_owned(),
        "std::io::stdio" => "std::io".to_owned(),
        "std::io" | "std::fs" | "std::os" | "std::parallel" | "std::thread" | "std::compress"
        | "std::window" | "std::dylib" | "std::net" | "std::process" => name,
        _ => return None,
    };
    let short = capability
        .strip_prefix("std::")
        .unwrap_or(capability.as_str());
    (!target.capabilities.contains(&capability) && !target.capabilities.contains(short))
        .then_some(capability.to_owned())
}

pub(super) fn ape_project_c_import(result: &Check, id: usize) -> bool {
    let signature = &result.functions[id].signature;
    let entry = &result.project.functions[id];
    signature.ffi.as_ref().is_some_and(|ffi| {
        !ffi.export && ffi.library.is_none() && ffi.abi == crate::syntax::FfiAbi::C
    }) && signature
        .foreign
        .as_ref()
        .is_some_and(|ffi| ffi.trust.is_some())
        && !result.project.is_std_module(entry.module)
        && result
            .project
            .c_modules
            .get(&entry.module)
            .is_some_and(|c| !c.sources.is_empty() && c.headers.is_empty() && c.blocks.is_empty())
}

fn ape_file_edge(result: &Check, caller: usize, target: usize) -> bool {
    let Some(function) = result.functions.get(target) else {
        return false;
    };
    let signature = &function.signature;
    let Some(ffi) = &signature.ffi else {
        return false;
    };
    let project = &result.project;
    let module = project.functions[target].module;
    if module != project.functions[caller].module
        || !project.is_std_module(module)
        || project.qualified_module(module) != "std::fs"
        || ffi.export
        || ffi.library.is_some()
        || ffi.symbol != signature.name
        || signature.foreign.is_none()
    {
        return false;
    }
    // The whole-file provider calls a private, ordinary Hue helper in the
    // real standard module. Resolve that exact function identity rather than
    // trusting the name of an arbitrary provider method or a native alias.
    let native_read = project.lookup_function(module, &["self".into(), "read_all_native".into()]);
    let native_write = project.lookup_function(module, &["self".into(), "write_all_native".into()]);
    let valid_call = (native_read == Ok(caller)
        && matches!(signature.name.as_str(), "hue_fs_open" | "hue_fs_read_all_into" | "hue_fs_close"))
        || (native_write == Ok(caller)
        && matches!(signature.name.as_str(), "hue_fs_create" | "hue_fs_write_all_bytes" | "hue_fs_finish" | "hue_fs_close"));
    let Some(c) = project.c_modules.get(&module) else {
        return false;
    };
    let [(source, _)] = c.sources.as_slice() else {
        return false;
    };
    valid_call
        && c.blocks.is_empty()
        && c.headers.is_empty()
        && project.modules[module]
            .path
            .with_extension("")
            .join("native.c")
            .canonicalize()
            .is_ok_and(|path| path == *source)
}

fn diagnose(
    result: &Check,
    parents: &[Option<(usize, Span)>],
    mut id: usize,
    span: Span,
    message: String,
) -> Diagnostic {
    let mut diagnostic = Diagnostic::error("HUE-PKG004", message, span);
    let mut trace = Vec::new();
    while let Some((caller, span)) = parents[id] {
        trace.push(Related {
            span,
            message: format!(
                "{} references {}",
                qualified_name(result, caller),
                qualified_name(result, id)
            ),
        });
        id = caller;
    }
    trace.reverse();
    diagnostic.related = trace;
    diagnostic.help.push(if result.project.ape {
        "Use direct Hue calls or build for the native host instead of 'ape'.".into()
    } else {
        "Call the portable API directly, or select a hosted environment for files and dynamic libraries."
            .into()
    });
    diagnostic
}

fn qualified_name(result: &Check, id: usize) -> String {
    let entry = &result.project.functions[id];
    format!(
        "{}::{}",
        result.project.qualified_module(entry.module),
        entry.function.name,
    )
}
