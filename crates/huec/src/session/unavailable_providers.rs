//! A missing provider is a typed declaration, never a trusted callee or
//! executable stub. Walk the complete lowered graph before proof publication.
use std::{collections::{BTreeSet,VecDeque},sync::Arc};
use crate::{diag::{Diagnostic,Related},ir::Function,resolve::Project,syntax::FunctionKind};

pub(super) fn classify(project:&Project,functions:&[Arc<Function>])->(BTreeSet<usize>,Vec<Diagnostic>) {
    if project.unavailable_provider_slots.is_empty() { return Default::default(); }
    let mut callers=vec![Vec::new();functions.len()];
    for function in functions {
        for callee in crate::native::provider_dependencies(function) {
            callers[callee].push(function.id);
        }
    }
    let mut paths=vec![None;functions.len()];
    let mut pending=VecDeque::new();
    for &slot in project.unavailable_provider_slots.keys() {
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
        if project.unavailable_provider_slots.contains_key(&id) && project.slot_provider()!=Some(id) {continue;}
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
