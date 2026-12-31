//! First explicit external native provider boundary. This is a conditional
//! target assertion, never an independently verified native implementation.
use std::{collections::{BTreeSet,VecDeque}, fs::{self,File}, io::Read};
use object::{Architecture,BinaryFormat,Object,ObjectKind,ObjectSymbol,SymbolKind};
use crate::{Check, VerificationStatus, diag::{Diagnostic,Related,Span},
    ffi::{CAbi,ForeignTrust}, ir::{ExprKind as E,Int,Signature,Type},
    native::ReviewedProviderObject, resolve::TargetKind,
    syntax::{AllocationEffect,BinOp,FfiAbi,FunctionKind}};

pub(crate) struct Admitted {
    pub leaf:usize,
    pub conditional_heap_functions:BTreeSet<usize>,
    pub object:ReviewedProviderObject,
}

fn error(span:Span,message:impl Into<String>)->Diagnostic{
    Diagnostic::error("HUE-R019",message,span)
}

fn view_type(ty:&Type)->bool {
    matches!(ty,Type::Ptr{mutable:true,inner} if matches!(inner.as_ref(),Type::Slice(element) if element.as_ref()==&Type::Int(Int{signed:false,bits:8})))
}

fn input_len(e:&crate::ir::Expr)->bool{
    match &e.kind { E::Local(0)=>true,E::Deref(p)=>matches!(p.kind,E::Local(0)),_=>false }
}

// Deliberately one exact canonical contract: no stronger native requirement,
// no alternate predicate that could hide another premise.
fn bounded_view(s:&Signature)->bool{
    if s.allocation!=AllocationEffect::Free || s.body_allocation!=AllocationEffect::Free
        || s.type_params!=0 || s.params.len()!=1 || !view_type(&s.params[0].ty)
        || s.ret!=Type::USIZE || !s.requires.is_empty() || s.ensures.len()!=1 {return false;}
    matches!(&s.ensures[0].kind,E::Binary(BinOp::Le,left,right)
        if matches!(&left.kind,E::Local(usize::MAX))
        && matches!(&right.kind,E::Len(view) if input_len(view)))
}

fn native_leaf(s:&Signature,abi:CAbi,symbol:&str)->bool{
    bounded_view(s)
        && s.foreign.is_some_and(|f|f.abi==abi && f.trust==Some(ForeignTrust::Declared{noalloc:true}))
        && s.ffi.as_ref().is_some_and(|f| f.abi==FfiAbi::C && !f.export && !f.trusted_caller
            && f.library.is_none() && f.symbol==symbol)
        && s.permission_frame.as_ref().is_some_and(|frame|
            frame.reads.is_empty() && frame.writes.len()==1
            && frame.writes[0].parameter==0 && frame.writes[0].projections.is_empty()
            && frame.static_reads.is_empty() && frame.static_writes.is_empty()
            && !frame.allocates && !frame.deallocates && frame.callbacks.is_empty()
            && frame.spawned_callbacks.is_empty() && frame.spawned_partitions.is_empty()
            && frame.lent_callbacks.is_empty() && frame.started_callbacks.is_empty()
            && frame.dispatched_callbacks.is_empty() && frame.handle.is_none()
            && frame.handle_borrows.is_empty())
}

fn snapshot(p:&crate::target::ReviewedProvider,abi:CAbi,span:Span)->Result<ReviewedProviderObject,Diagnostic>{
    const LIMIT:u64=16*1024*1024;
    if !fs::metadata(&p.object).is_ok_and(|m|m.is_file() && m.len()<=LIMIT){
        return Err(error(span,"reviewed provider object unavailable or not a bounded regular file"));
    }
    let file=File::open(&p.object).map_err(|e|error(span,format!("reviewed provider object unavailable: {e}")))?;
    if !file.metadata().is_ok_and(|m|m.is_file() && m.len()<=LIMIT){
        return Err(error(span,"reviewed provider requires a regular object file of at most 16 MiB"));
    }
    let mut bytes=Vec::new();
    file.take(LIMIT+1).read_to_end(&mut bytes).map_err(|e|error(span,format!("reviewed provider object read failed: {e}")))?;
    if bytes.len() as u64>LIMIT || blake3::hash(&bytes).to_hex().as_str()!=p.blake3 {
        return Err(error(span,"reviewed provider object BLAKE3 digest mismatch"));
    }
    let object=object::File::parse(bytes.as_slice()).map_err(|_|error(span,"reviewed provider input is not an object"))?;
    let arch=match abi{CAbi::Sysv64=>Architecture::X86_64,CAbi::Aapcs64=>Architecture::Aarch64,_=>return Err(error(span,"reviewed provider requires ELF ABI"))};
    if object.format()!=BinaryFormat::Elf || object.architecture()!=arch || !object.is_64()
        || !object.is_little_endian() || object.kind()!=ObjectKind::Relocatable {
        return Err(error(span,"reviewed provider object must match the selected little-endian ELF64 ABI"));
    }
    let mut named=0;
    for sym in object.symbols(){
        if sym.is_undefined() && (sym.is_global()||sym.is_weak()){
            return Err(error(span,"reviewed provider object must have no unresolved global or weak symbols"));
        }
        if !sym.is_undefined() && (sym.is_global()||sym.is_weak()) {
            if sym.name().ok()!=Some(p.symbol.as_str()) || sym.is_weak() || sym.kind()!=SymbolKind::Text {
                return Err(error(span,"reviewed provider object must define only its one strong global function symbol"));
            }
            named+=1;
        }
    }
    if named!=1{return Err(error(span,"reviewed provider object lacks its unique selected function symbol"));}
    drop(object);
    Ok(ReviewedProviderObject{symbol:p.symbol.clone(),bytes})
}

/// Walk all reachable operand edges independently of the ordinary target gate.
/// An authorized leaf is admissible only on a direct edge from the exact
/// selected provider method. An alternate second parent, reference, callback,
/// trait witness, export or allocator slot cannot reuse that admission.
pub(crate) fn admit(c:&Check)->Result<Option<Admitted>,Diagnostic>{
    let Some(target)=c.project.external_target.as_ref() else{return Ok(None)};
    let Some(spec)=target.reviewed_provider.as_ref() else{return Ok(None)};
    if !c.diagnostics.is_empty(){return Ok(None);}
    if target.environment!=TargetKind::Freestanding || c.project.target!=TargetKind::Freestanding
        || c.project.ape || c.project.firmware.is_some() || target.capabilities.contains("heap")
        || c.project.library_entry() || c.functions.len()!=c.reports.len() || c.functions.len()!=c.summaries.len() {
        return Err(error(Span::default(),"reviewed provider requires an allocation-free external freestanding executable"));
    }
    let root=c.project.custom_roots.get(&spec.module).copied();
    let provider=c.project.providers.iter().find(|p|Some(p.module)==root && p.declaration.name==spec.provider);
    let method=provider.and_then(|p|p.declaration.methods.iter().position(|m|m.function.name==spec.method)
        .and_then(|index|p.implementations.get(&index))).copied();
    // Scope both provider declaration and implementation to the exact
    // registered target root. No sibling adapter may grant this authority.
    let method=method.filter(|&id|Some(c.project.functions[id].module)==root
        && bounded_view(&c.functions[id].signature));
    let leaf=c.functions.iter().find(|f| {
        Some(c.project.functions[f.id].module)==root
        && c.project.functions[f.id].visibility.is_private()
        && native_leaf(&f.signature,target.abi,&spec.symbol)
    }).map(|f|f.id);

    let mut pending=VecDeque::new();
    let mut seen=vec![false;c.functions.len()];
    let mut reached=false;
    let mut conditional_heap_functions=BTreeSet::new();
    let mut verified_callers=vec![Vec::new();c.functions.len()];
    for f in &c.functions {
        let entry=&c.project.functions[f.id];
        if entry.function.kind==FunctionKind::Runtime && (c.project.is_runtime_entry(entry)
            || f.signature.ffi.as_ref().is_some_and(|x|x.export)) {
            pending.push_back(f.id);seen[f.id]=true;
        }
    }
    // Slot allocator is not a native provider boundary in this first slice.
    if c.project.slot_provider().is_some(){
        return Err(error(Span::default(),"reviewed provider mode cannot choose an allocator slot"));
    }
    while let Some(id)=pending.pop_front(){
        let f=&c.functions[id];let report=&c.reports[id];let summary=c.summaries[id];
        let span=f.signature.declaration;
        if f.signature.foreign.is_some() || f.signature.ffi.is_some(){
            if leaf!=Some(id) || !reached {
                return Err(error(span,"native function is outside the exact reviewed provider edge"));
            }
            continue; // admission is checked on each inbound edge below
        }
        if summary.status!=VerificationStatus::Verified || summary.assumes_local_trust
            || summary.assumes_allocation_success || report.allocation_origin.is_some()
            || report.reached_allocating_call || report.reached_resize || report.reached_deallocation
            || summary.effects.may_allocate || summary.effects.may_resize || summary.effects.may_deallocate
            || !report.local_trust.is_empty() || !report.unchecked_bounds.is_empty() {
            return Err(error(span,"reviewed provider mode requires verified Hue code without local allocation or unchecked trust"));
        }
        let mut edges=Vec::new(); let mut forbidden=None;let mut direct_spans=Vec::new();
        crate::native::capability_operands(f,|expr|match &expr.kind {
            E::Call(to,..)=>edges.push((*to,expr.span,true)),
            E::FunctionRef(to)=>edges.push((*to,expr.span,false)),
            E::PackTraitRef{methods,..}|E::PackTraitOwner{methods,..}|E::PackTraitInline{methods,..}=>{
                edges.extend(methods.iter().map(|&to|(to,expr.span,false)));
            }
            E::CallIndirect(..)|E::CallTrait{..}|E::InlineC(_)=>{forbidden=Some(expr.span);}
            _=>{}
        },|_|{});
        if let Some(span)=forbidden{return Err(error(span,"reviewed provider mode rejects opaque indirect dispatch and inline native code"));}
        // The graph proof and the verifier's trusted call witnesses must
        // agree. No other direct C trust site may become a heap exception.
        for &(to,site,direct) in &edges {
            if method==Some(to) && !direct {
                return Err(error(site,"reviewed provider method cannot be referenced through a callback, trait or indirect edge"));
            }
            let Some(next)=c.functions.get(to) else{return Err(error(site,"unresolved reviewed provider call edge"));};
            if next.signature.foreign.is_some()||next.signature.ffi.is_some(){
                if c.strict_heap_forbidden {
                    return Err(error(site,"build.heap = \"forbid\" rejects even a reviewed native provider; no strict heap trust exception"));
                }
                if leaf!=Some(to)||method!=Some(id)||!direct {
                    let mut diagnostic=error(site,"native call is not the exact direct selected reviewed provider method edge");
                    diagnostic.related.push(Related{span:next.signature.declaration,message:"reached native declaration".into()});
                    return Err(diagnostic);
                }
                reached=true;direct_spans.push(site);
                if !report.reached_calls.iter().any(|call|call.callee==to && call.span==site)
                    || !report.trusted_c.contains(&site) || !report.assumes_foreign_contracts {
                    return Err(error(site,"reviewed provider native edge lacks its exact verifier trust witness"));
                }
                conditional_heap_functions.insert(id);
                conditional_heap_functions.insert(to);
            }
            if !seen[to]{seen[to]=true;pending.push_back(to);}
        }
        for call in &report.reached_calls {
            let Some(callee)=c.functions.get(call.callee) else{return Err(error(call.span,"unresolved verified call edge"));};
            if callee.signature.foreign.is_some()||callee.signature.ffi.is_some(){
                if leaf!=Some(call.callee)||!direct_spans.contains(&call.span)||method!=Some(id){
                    return Err(error(call.span,"unmatched verified foreign call edge in reviewed provider mode"));
                }
            }
            // Reconcile execution summaries with actual verifier call paths,
            // rather than allowing a project-wide foreign assumption.
            if !edges.iter().any(|(to,_,direct)|*to==call.callee&&*direct){
                return Err(error(call.span,"verified call has no matching reviewed-provider graph edge"));
            }
            verified_callers[call.callee].push(id);
        }
        if report.trusted_c.iter().any(|s|!direct_spans.contains(s))
            || (report.assumes_foreign_contracts && direct_spans.is_empty()) {
            return Err(error(span,"unmatched trusted native call site in reviewed provider mode"));
        }
    }
    if !reached{return Ok(None);}
    let id=leaf.expect("reached leaf has exact identity");
    // Any propagated summary assumption must trace back through verified
    // call edges to the exact leaf. Only direct local trusted reports
    // (method and leaf) get the separate heap-check exception.
    let mut conditional_summary=BTreeSet::from([id]);
    let mut pending=VecDeque::from([id]);
    while let Some(to)=pending.pop_front(){
        for &caller in &verified_callers[to] {
            if conditional_summary.insert(caller){pending.push_back(caller);}
        }
    }
    for (function,&live) in seen.iter().enumerate(){
        if live && c.summaries[function].assumes_foreign_contracts
            && !conditional_summary.contains(&function){
            return Err(error(c.functions[function].signature.declaration,"unmatched propagated foreign assumption in reviewed provider mode"));
        }
    }
    Ok(Some(Admitted{leaf:id,conditional_heap_functions,object:snapshot(spec,target.abi,c.functions[id].signature.declaration)?}))
}
