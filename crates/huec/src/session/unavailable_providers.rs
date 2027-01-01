//! A missing provider is a typed declaration, never a trusted callee or
//! executable stub. Walk the complete lowered graph before proof publication.
use std::{collections::{BTreeSet,VecDeque},sync::Arc};
use crate::{diag::{Diagnostic,Related},ir::Function,resolve::Project,syntax::FunctionKind};

pub(super) fn classify(project:&Project,functions:&[Arc<Function>])->(BTreeSet<usize>,Vec<Diagnostic>) {
    if project.unavailable_slots().next().is_none() { return Default::default(); }
    let mut callers=vec![Vec::new();functions.len()];
    for function in functions {
        for callee in crate::native::provider_dependencies(function) {
            callers[callee].push(function.id);
        }
    }
    let mut paths=vec![None;functions.len()];
    let mut pending=VecDeque::new();
    for slot in project.unavailable_slots() {
        paths[slot]=Some(slot);
        pending.push_back(slot);
    }
    while let Some(callee)=pending.pop_front() {
        for &caller in &callers[callee] {
            if paths[caller].is_none() {
                paths[caller]=Some(callee);
                pending.push_back(caller);
            }
        }
    }
    let unavailable=paths.iter().enumerate().filter_map(|(id,path)|path.map(|_|id)).collect::<BTreeSet<_>>();
    let mut diagnostics=Vec::new();
    for &id in &unavailable {
        let entry=&project.functions[id];
        if project.is_unavailable_slot(id) && project.slot_provider()!=Some(id) {continue;}
        let is_root = entry.function.kind==FunctionKind::Runtime && (
            project.is_runtime_entry(entry)
            || project.library_entry() && project.is_entry_package(entry.module)
            || project.slot_provider()==Some(id)
            || functions[id].signature.ffi.as_ref().is_some_and(|ffi|ffi.export));
        if !is_root {continue;}
        let mut cursor=id;
        let mut chain=Vec::new();
        while let Some(next)=paths[cursor] {
            if next==cursor {break;}
            cursor=next;
            chain.push(Related{span:functions[cursor].signature.declaration,message:format!("calls or references '{}'",project.functions[cursor].function.name)});
        }
        if let Some(span)=project.unavailable_provider_explicit_span(cursor) {
            chain.push(Related{span,message:"selected provider explicitly marks this method unavailable".into()});
        }
        let mut diagnostic=Diagnostic::error("HUE-R017",project.unavailable_provider_message(cursor).expect("chain terminates at missing provider"),functions[id].signature.declaration);
        diagnostic.related=chain;
        diagnostics.push(diagnostic);
    }
    (unavailable,diagnostics)
}

/// The ordinary missing-allocator verification has already run. Determine
/// which distributed std bodies have no demanded executable or authored
/// consumer, then classify actual missing-allocator failures and their
/// dependent dormant std bodies. This does not establish any proof for them.
pub(super) fn missing_allocator_dormant(
    project: &Project,
    functions: &[Arc<Function>],
    reports: &[Option<Arc<crate::verify::Report>>],
) -> Vec<(usize, Vec<Diagnostic>)> {
    use crate::verify::Report;
    if !project.distributed_std || functions.len() != reports.len()
        || functions.len() != project.functions.len()
    {
        return Vec::new();
    }
    let seeds = functions.iter().filter_map(|function| {
        let id = function.id;
        let report = reports.get(id)?.as_deref()?;
        (project.is_std_module(project.functions.get(id)?.module)
            && report.diagnostics.iter().any(|d| d.code == "HUE-M013")).then_some(id)
    }).collect::<Vec<_>>();
    if seeds.is_empty() { return Vec::new(); }

    let count = functions.len();
    let mut dependencies = Vec::with_capacity(count);
    let mut callers = vec![Vec::new(); count];
    let mut demanded = vec![false; count];
    let mut pending = VecDeque::new();
    for (id, function) in functions.iter().enumerate() {
        // Fail closed rather than discarding any diagnostics on inconsistent IR.
        if function.id != id || reports[id].is_none() { return Vec::new(); }
        let deps = crate::native::provider_dependencies(function);
        for &callee in &deps {
            if callee >= count { return Vec::new(); }
            callers[callee].push(id);
        }
        dependencies.push(deps);
        let entry = &project.functions[id];
        // ALL authored definitions are demand roots, not just executable main.
        // Also preserve native exports, the library's own bodies and selected
        // allocator entry points, even if defined in std.
        if !project.is_std_module(entry.module)
            || (project.library_entry() && project.is_entry_package(entry.module))
            || project.is_runtime_entry(entry)
            || project.slot_provider() == Some(id)
            || function.signature.ffi.as_ref().is_some_and(|ffi| ffi.export)
        {
            demanded[id] = true;
            pending.push_back(id);
        }
    }
    for (_, _, mode) in project.module_allocator_selections() {
        if let Some(crate::ir::AllocatorMode::SlotProvider(id)) = mode {
            if id >= count { return Vec::new(); }
            if !demanded[id] {
                demanded[id] = true;
                pending.push_back(id);
            }
        }
    }
    while let Some(id) = pending.pop_front() {
        for &callee in &dependencies[id] {
            if !demanded[callee] {
                demanded[callee] = true;
                pending.push_back(callee);
            }
        }
    }

    let mut unavailable = BTreeSet::new();
    for id in seeds {
        if !demanded[id] && unavailable.insert(id) { pending.push_back(id); }
    }
    while let Some(id) = pending.pop_front() {
        for &caller in &callers[id] {
            if !demanded[caller] && unavailable.insert(caller) {
                pending.push_back(caller);
            }
        }
    }
    if unavailable.is_empty() { return Vec::new(); }
    // The root closure must exclude every unavailable function, including
    // trait witnesses, function references, proof operands and scoped selectors.
    if unavailable.iter().any(|&id| demanded[id]
        || !project.is_std_module(project.functions[id].module))
        || callers.iter().enumerate().any(|(callee, parents)| {
            unavailable.contains(&callee) && parents.iter().any(|&id| demanded[id])
        })
    {
        return Vec::new();
    }
    // Actual verifier traces must agree with the conservative typed graph.
    // A future dependency-collector omission must not hide a demanded call.
    if reports.iter().enumerate().any(|(id, report)| demanded[id]
        && report.as_deref().is_some_and(|r| r.reached_calls.iter()
            .any(|call| call.callee >= count || unavailable.contains(&call.callee))))
    {
        return Vec::new();
    }
    let checked = reports.iter().map(|report|
        report.as_deref().expect("complete reports")).collect::<Vec<&Report>>();
    causal_allocator_diagnostics(&checked, &unavailable)
}

/// Keep every ordinary diagnostic except the exact missing allocator and the
/// downstream diagnostics whose typed call dependency and original error
/// identify that capability failure. Never suppress arbitrary M012/M090, even
/// in an unavailable body.
fn causal_allocator_diagnostics(
    reports: &[&crate::verify::Report],
    unavailable: &BTreeSet<usize>,
) -> Vec<(usize, Vec<Diagnostic>)> {
    use std::collections::HashSet;
    use crate::diag::Span;

    let mut suppressed = vec![Vec::new(); reports.len()];
    let mut origins = vec![HashSet::<Span>::new(); reports.len()];
    for &id in unavailable {
        suppressed[id] = reports[id].diagnostics.iter().map(|d| d.code == "HUE-M013").collect();
    }

    // Summary propagation can retain either the direct allocator diagnostic
    // span or an intermediate blocked-call span. Follow only actual reached
    // call IDs and the summary's related origin, iterating to a fixed point.
    loop {
        let mut changed = false;
        for &id in unavailable {
            let report = reports[id];
            for (i, d) in report.diagnostics.iter().enumerate() {
                if !suppressed[id][i] { continue; }
                // Two diagnostics at one source span can be independent;
                // don't use an ambiguous span as causal origin.
                let unambiguous = report.diagnostics.iter().enumerate().all(|(j, other)|
                    other.span != d.span || suppressed[id][j]);
                if unambiguous {
                    changed |= origins[id].insert(d.span);
                }
                if d.code == "HUE-M012" {
                    for related in &d.related {
                        // This related origin was already checked against the
                        // exact callee before marking this diagnostic.
                        changed |= origins[id].insert(related.span);
                    }
                }
            }
        }
        for &id in unavailable {
            let report = reports[id];
            for (i, d) in report.diagnostics.iter().enumerate() {
                if suppressed[id][i] || d.code != "HUE-M012" { continue; }
                let mut edges = report.reached_calls.iter().filter(|call| call.span == d.span);
                let Some(call) = edges.next() else { continue; };
                if edges.next().is_some() || !unavailable.contains(&call.callee) {
                    continue;
                }
                if let [related] = d.related.as_slice()
                    && related.message == "Original verification error"
                    && origins[call.callee].contains(&related.span)
                {
                    suppressed[id][i] = true;
                    changed = true;
                }
            }
            for (i, d) in report.diagnostics.iter().enumerate() {
                if suppressed[id][i] || d.code != "HUE-M090"
                    || d.status.as_deref() != Some("UNPROVEN")
                    || d.reason.as_slice() != ["Transferring heap ownership at a call requires a completed verified callee."]
                { continue; }
                let mut owners = report.unverified_owner_calls.iter().filter(|call| call.span == d.span);
                let Some(owner) = owners.next() else { continue; };
                if owners.next().is_some() || !unavailable.contains(&owner.callee) { continue; }
                let mut edges = report.reached_calls.iter().filter(|call| call.span == d.span);
                if edges.next() != Some(owner) || edges.next().is_some() { continue; }
                let causes = report.diagnostics.iter().enumerate()
                    .filter(|(_, other)| other.code == "HUE-M012" && other.span == d.span)
                    .map(|(j, _)| suppressed[id][j]).collect::<Vec<_>>();
                if !causes.is_empty() && causes.iter().all(|&causal| causal) {
                    suppressed[id][i] = true;
                    changed = true;
                }
            }
        }
        if !changed { break; }
    }
    unavailable.iter().map(|&id| (id,
        reports[id].diagnostics.iter().enumerate()
            .filter(|(i, _)| !suppressed[id][*i])
            .map(|(_, d)| d.clone()).collect()
    )).collect()
}

#[cfg(test)]
mod allocator_diagnostic_tests {
    use super::*;
    use crate::{diag::Span, verify::{ReachedCall, Report}};
    fn span(n: usize) -> Span { Span::new(1, n, n + 1) }
    fn call(at: usize, callee: usize) -> ReachedCall { ReachedCall { span: span(at), callee } }
    fn dependency(at: usize, origin: usize) -> Diagnostic {
        let mut d = Diagnostic::error("HUE-M012", "Call depends on a rejected callee", span(at));
        d.related.push(Related { span: span(origin), message: "Original verification error".into() });
        d
    }
    fn owner(at: usize) -> Diagnostic {
        let mut d = Diagnostic::error("HUE-M090", "Operation is outside the verified subset", span(at));
        d.status = Some("UNPROVEN".into());
        d.reason.push("Transferring heap ownership at a call requires a completed verified callee.".into());
        d
    }
    #[test]
    fn allocator_causal_diagnostics_keep_unrelated_and_ambiguous_errors() {
        let seed = Report {
            diagnostics: vec![Diagnostic::error("HUE-M013", "missing allocator", span(1)),
                              Diagnostic::error("HUE-M009", "independent error", span(9))],
            ..Default::default()
        };
        let caller = Report {
            diagnostics: vec![dependency(2, 1), owner(2), dependency(5, 1), owner(5),
                Diagnostic::error("HUE-M009", "unrelated bad proof", span(3))],
            reached_calls: vec![call(2, 0), call(5, 0)],
            unverified_owner_calls: vec![call(2, 0)],
            ..Default::default()
        };
        let transitive = Report {
            diagnostics: vec![dependency(4, 2), owner(4)],
            reached_calls: vec![call(4, 1)],
            unverified_owner_calls: vec![call(4, 1)],
            ..Default::default()
        };
        let ambiguous = Report {
            diagnostics: vec![dependency(6, 1), owner(6)],
            reached_calls: vec![call(6, 0), call(6, 1)],
            unverified_owner_calls: vec![call(6, 0)],
            ..Default::default()
        };
        let kept = causal_allocator_diagnostics(
            &[&seed, &caller, &transitive, &ambiguous], &[0,1,2,3].into_iter().collect());
        assert_eq!(kept[0].1.iter().map(|d| d.span).collect::<Vec<_>>(), [span(9)]);
        assert_eq!(kept[1].1.iter().map(|d| d.span).collect::<Vec<_>>(), [span(5),span(3)]);
        assert!(kept[2].1.is_empty());
        assert_eq!(kept[3].1.len(), 2);
        // If the original span also has a genuine independent diagnostic,
        // the summary's origin alone cannot tell us which one it refers to.
        let mixed_seed = Report {
            diagnostics: vec![Diagnostic::error("HUE-M013", "missing allocator", span(1)),
                Diagnostic::error("HUE-M009", "independent error at same span", span(1))],
            ..Default::default()
        };
        let kept = causal_allocator_diagnostics(&[&mixed_seed,&caller], &[0,1].into_iter().collect());
        assert_eq!(kept[0].1.len(), 1);
        assert_eq!(kept[1].1.len(), caller.diagnostics.len());
    }
}
