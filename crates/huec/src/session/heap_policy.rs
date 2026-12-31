use std::collections::{BTreeSet,VecDeque};

use crate::{
    diag::{Diagnostic, Related},
    resolve::PackageKind,
    syntax,
};

use super::Check;

/// This opt-in never overrides an explicit build.heap = "forbid".
pub(crate) fn bounded_static_slots(result: &Check) -> bool {
    !result.strict_heap_forbidden
        && result.project.external_target.as_ref().is_some_and(|t|t.static_slots())
        && result.project.slot_provider().is_some()
}

/// An executable starts at main and its native exports. For a source library,
/// any of its own runtime functions may be consumed downstream.
pub(crate) fn check(result: &Check, kind: PackageKind, reviewed_provider:Option<&BTreeSet<usize>>, static_slots: bool) -> Option<Diagnostic> {
    let mut parents = vec![None; result.reports.len()];
    let mut visited = vec![false; result.reports.len()];
    let mut pending = VecDeque::new();
    for function in &result.functions {
        let id = function.id;
        let entry = &result.project.functions[id];
        if id >= visited.len() || entry.function.kind != syntax::FunctionKind::Runtime {
            continue;
        }
        if (kind == PackageKind::Exe && result.project.is_runtime_entry(entry))
            || (kind == PackageKind::Lib && result.project.is_entry_package(entry.module))
            || function
                .signature
                .ffi
                .as_ref()
                .is_some_and(|ffi| ffi.export)
        {
            visited[id] = true;
            pending.push_back(id);
        }
    }
    let mut fallback = None;
    let mut origin = None;
    while let Some(id) = pending.pop_front() {
        let report = &result.reports[id];
        let function = &result.functions[id];
        let bounds = function.signature.declaration;
        // Independently verified bounded slot code is checked for each actual
        // allocator operation by the verifier and concrete native layout plan.
        // It still cannot assume foreign effects or an unverified callee.
        if !static_slots && let Some(span) = report.allocation_origin {
            origin = Some((id, span, "reachable allocation request"));
            break;
        }
        if !static_slots && (report.reached_resize || report.reached_deallocation) {
            origin = Some((id, bounds, "reachable resize or deallocation"));
            break;
        }
        // The separate complete provider graph audit must succeed before
        // this narrow conditional policy is selected. Explicit forbid never
        // sets it, and all allocation/resize/deallocation checks remain.
        let exact_native_assumption=reviewed_provider.is_some_and(|functions|functions.contains(&id));
        let unknown = !exact_native_assumption && (report.assumes_foreign_contracts || function.signature.foreign.is_some());
        if fallback.is_none()
            && (unknown
                || (static_slots && !result.summaries.get(id).is_some_and(|s|s.independently_verified()))
                || (!static_slots && (report.reached_allocating_call
                || result.summaries.get(id).is_some_and(|summary| {
                    summary.effects.may_allocate
                        || summary.effects.may_resize
                        || summary.effects.may_deallocate
                }))))
        {
            let effect = if unknown {
                "a foreign call whose heap effects cannot be certified"
            } else if static_slots {
                "a call not independently verified for bounded static storage"
            } else {
                "a call that may use the heap"
            };
            fallback = Some((id, bounds, effect));
        }
        for call in &report.reached_calls {
            if call.callee < visited.len() && !visited[call.callee] {
                visited[call.callee] = true;
                parents[call.callee] = Some((id, call.span));
                pending.push_back(call.callee);
            }
        }
    }
    let (mut id, span, effect) = origin.or(fallback)?;
    let mut diagnostic = Diagnostic::error(
        "HUE-PKG002",
        if static_slots { format!("static_slots: {effect}") }
        else { format!("build.heap = \"forbid\": {effect}") },
        span,
    );
    while let Some((caller, span)) = parents[id] {
        diagnostic.related.push(Related {
            span,
            message: format!(
                "{} calls {}",
                qualified_name(result, caller),
                qualified_name(result, id)
            ),
        });
        id = caller;
    }
    diagnostic.help.push(
        "Use inline or caller-backed storage, or allow allocator-backed storage for this build."
            .into(),
    );
    Some(diagnostic)
}

fn qualified_name(result: &Check, id: usize) -> String {
    let entry = &result.project.functions[id];
    format!(
        "{}::{}",
        result.project.qualified_module(entry.module),
        entry.function.name
    )
}
