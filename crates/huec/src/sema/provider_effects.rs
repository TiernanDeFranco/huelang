//! Validate a provider's abstract ownership protocol against existing native
//! declarations. An expected frame is comparison data only; it never grants
//! trust, reaches the verifier as a native frame, or changes an imported ID.
use super::{Diagnostic, ForeignSignature, ForeignTrust, Project, Related, Signature, Type, ffi, frames};
use crate::{ir::{HandleEffect,PermissionFrame,RegistryEffect},syntax::{AllocationEffect,FfiAbi}};
use std::collections::{BTreeMap,BTreeSet};

/// The absent slot may describe the right *shape* of Release, not
/// an actual closer or foreign capability. Check it without installing
/// any frame. The complete abstract provider protocol is also checked
/// by validate below, including all of its other methods.
pub(super) fn abstract_release_matches(project:&Project,signatures:&[Signature],id:usize,handle:&Type)->bool {
    let Some(&(provider,method))=project.unavailable_provider_slots.get(&id) else{return false};
    let Some(declaration)=project.providers.get(provider).and_then(|p|p.declaration.methods.get(method)) else{return false};
    let Some(s)=signatures.get(id) else{return false};
    let f=&declaration.function;
    let Some(clause)=&f.permissions else{return false};
    let [parameter]=s.params.as_slice() else{return false};
    if clause.entries.len()!=1 || s.foreign.is_some() || s.ffi.is_some() || s.permission_frame.is_some()
        || s.allocation!=AllocationEffect::Free || s.body_allocation!=AllocationEffect::Free
        || s.type_params!=0 || s.ret!=Type::Unit || !s.requires.is_empty() || !s.ensures.is_empty()
        || !ffi::c_owned_handle(&parameter.ty)
        || ffi::c_handle_pointee(&parameter.ty)!=ffi::c_handle_pointee(handle) {
        return false;
    }
    let mut errors=Vec::new();
    let frame=frames::lower_permissions(project,project.providers[provider].module,&s.params,clause,true,&mut errors);
    errors.is_empty() && !frame.allocates && frame.handle==Some(HandleEffect::Release{parameter:0})
        && frame.handle_borrows.is_empty()
}

fn unsigned(ty:&Type,bits:u16)->bool {
    matches!(ty,Type::Int(n) if !n.signed&&u16::from(n.bits)==bits)
}

fn registry_shape(sig:&Signature,frame:&PermissionFrame)->bool {
    let no_authority=frame.deallocates&&frame.queue_drain.is_none()&&frame.handle.is_none()&&frame.handle_borrows.is_empty()
        &&frame.writes.is_empty()&&frame.static_reads.is_empty()&&frame.static_writes.is_empty()
        &&frame.callbacks.is_empty()&&frame.started_callbacks.is_empty()&&frame.spawned_callbacks.is_empty()
        &&frame.spawned_partitions.is_empty()&&frame.lent_callbacks.is_empty()&&frame.dispatched_callbacks.is_empty();
    if !no_authority{return false}
    match frame.registry {
        Some(RegistryEffect::Create{..})=>frame.allocates&&sig.allocation==AllocationEffect::MayAllocate
            &&unsigned(&sig.ret,64)&&sig.ensures.is_empty()
            &&matches!(frame.reads.as_slice(),[read] if read.projections.is_empty()
                &&sig.params.get(read.parameter).is_some_and(|p|!p.mutable
                    &&matches!(p.ty,Type::Ptr{mutable:false,..})&&ffi::c_argument(&p.ty))
                &&sig.params.iter().enumerate().all(|(i,p)|!p.mutable&&(i==read.parameter||ffi::c_scalar(&p.ty)))),
        Some(RegistryEffect::Stop{parameter:0})=>!frame.allocates&&sig.allocation==AllocationEffect::Free
            &&frame.reads.is_empty()&&unsigned(&sig.ret,8)&&sig.requires.is_empty()&&sig.ensures.is_empty()
            &&matches!(sig.params.as_slice(),[p] if !p.mutable&&unsigned(&p.ty,64)),
        _=>false,
    }
}

fn dispatch_clause(clause:&crate::syntax::PermissionClause)->bool {
    clause.entries.iter().any(|e|matches!(&e.kind,crate::syntax::ExprKind::Call(c,_,_)
        if matches!(&c.kind,crate::syntax::ExprKind::Path(n) if n.as_slice()==["Dispatch"])))
}

fn scalar_dispatch_shape(sig:&Signature,params:&[crate::ir::Local],frame:&PermissionFrame)->bool {
    !frame.allocates&&!frame.deallocates&&frame.handle.is_none()&&frame.handle_borrows.is_empty()
        &&frame.registry.is_none()&&frame.queue_drain.is_none()&&frame.reads.is_empty()&&frame.writes.is_empty()
        &&frame.static_reads.is_empty()&&frame.static_writes.is_empty()&&frame.callbacks.is_empty()
        &&frame.started_callbacks.is_empty()&&frame.spawned_callbacks.is_empty()
        &&frame.spawned_partitions.is_empty()&&frame.lent_callbacks.is_empty()
        &&frame.dispatched_callbacks.as_slice()==[1]&&sig.allocation==AllocationEffect::Free
        &&unsigned(&sig.ret,8)&&sig.requires.is_empty()&&sig.ensures.is_empty()
        &&matches!(params,[key,worker,input] if !key.mutable&&!worker.mutable&&!input.mutable
            &&unsigned(&key.ty,64)&&unsigned(&input.ty,64)
            &&matches!(&worker.ty,Type::Function{params,ret,allocation:AllocationEffect::Free}
                if matches!(params.as_slice(),[payload] if unsigned(payload,64))&&unsigned(ret,64)))
}

pub(super) fn drain_clause(clause:&crate::syntax::PermissionClause)->bool {
    clause.entries.iter().any(|e|matches!(&e.kind,crate::syntax::ExprKind::Call(c,_,_)
        if matches!(&c.kind,crate::syntax::ExprKind::Path(n) if n.as_slice()==["QueueDrain"])))
}

fn drain_shape(sig:&Signature,params:&[crate::ir::Local],frame:&PermissionFrame)->bool {
    !frame.allocates&&frame.deallocates&&frame.queue_drain.is_some()&&frame.registry.is_none()
        &&frame.handle.is_none()&&frame.handle_borrows.is_empty()&&frame.reads.is_empty()&&frame.writes.is_empty()
        &&frame.static_reads.is_empty()&&frame.static_writes.is_empty()&&frame.callbacks.is_empty()
        &&frame.started_callbacks.is_empty()&&frame.spawned_callbacks.is_empty()&&frame.spawned_partitions.is_empty()
        &&frame.lent_callbacks.is_empty()&&frame.dispatched_callbacks.is_empty()
        &&sig.allocation==AllocationEffect::Free&&sig.body_allocation==AllocationEffect::Free
        &&sig.ret==Type::USIZE&&sig.requires.is_empty()&&sig.ensures.is_empty()
        &&matches!(params,[limit] if !limit.mutable&&limit.ty==Type::USIZE)
}

fn trusted_direct_c(sig:&Signature)->bool {
    sig.type_params==0
        &&sig.foreign.as_ref().is_some_and(|foreign|matches!(foreign,ForeignSignature{trust:Some(ForeignTrust::Declared{..}),..}))
        &&sig.ffi.as_ref().is_some_and(|ffi|ffi.abi==FfiAbi::C&&!ffi.export&&!ffi.trusted_caller&&ffi.library.is_none())
        &&sig.body_allocation==sig.allocation
}

// This pair accepts only scalar/function types, so independently resolve
// the declaration's types without asking for record layouts. This prevents
// a diagnostics-cleared native plan from treating a mismatched abstract
// signature as if it were the selected concrete signature. Type aliases
// to the required scalar/callback shape still work.
fn exact_queue_signature(project:&Project,module:usize,f:&crate::syntax::Function,sig:&Signature)->bool {
    if f.params.len()!=sig.params.len() || f.allocation!=sig.allocation || sig.type_params!=0
        || !f.generics.is_empty() || !f.value_params.is_empty() || !f.requires.is_empty() || !f.ensures.is_empty() {return false}
    let mut errors=Vec::new();
    let mut ty=|t:&crate::syntax::Type|super::type_of(t,&mut errors,false,project.c_abi,&mut |path,errors|
        super::lookup_type(project,module,path,0,&mut |_,_|Type::Error,errors));
    let equal=f.params.iter().zip(&sig.params).all(|(a,b)|a.mutable==b.mutable&&ty(&a.ty)==b.ty)
        &&f.ret.as_ref().map_or(Type::Unit,&mut ty)==sig.ret;
    equal&&errors.is_empty()
}

// Re-lower exact raw source permission data to guard standalone native
// planning as well as initial semantic verification. The resolved pair is a
// function ID, not a name, and the declared source must establish that ID.
fn exact_raw_frame(project:&Project,id:usize,sig:&Signature)->bool {
    let Some(entry)=project.functions.get(id) else{return false};
    let Some(clause)=entry.function.permissions.as_deref() else{return false};
    let Some(actual)=sig.permission_frame.as_ref() else{return false};
    if !trusted_direct_c(sig)||clause.entries.len()!=1||!exact_queue_signature(project,entry.module,&entry.function,sig){return false}
    let mut errors=Vec::new();
    let mut frame=frames::lower_permissions(project,entry.module,&sig.params,clause,true,&mut errors);
    if frame.allocates && sig.allocation==AllocationEffect::Free {return false}
    frame.allocates=sig.allocation==AllocationEffect::MayAllocate;
    frame.span=actual.span;
    errors.is_empty()&&frame==**actual
}

fn validate_raw_drains(project:&Project,signatures:&[Signature],errors:&mut Vec<Diagnostic>) {
    for (id,entry) in project.functions.iter().enumerate() {
        let clause=entry.function.permissions.as_deref();
        let Some(sig)=signatures.get(id) else{continue};
        if !clause.is_some_and(drain_clause)&&!sig.permission_frame.as_ref().is_some_and(|f|f.queue_drain.is_some()){continue}
        let valid=sig.permission_frame.as_ref().is_some_and(|frame|{
            clause.is_some_and(drain_clause)&&drain_shape(sig,&sig.params,frame)&&exact_raw_frame(project,id,sig)
                &&frame.queue_drain.is_some_and(|dispatch|{
                    dispatch!=id&&project.functions.get(dispatch).is_some_and(|d|d.module==entry.module)
                        &&signatures.get(dispatch).is_some_and(|d|{
                            exact_raw_frame(project,dispatch,d)
                                &&d.permission_frame.as_ref().is_some_and(|f|scalar_dispatch_shape(d,&d.params,f))
                                &&project.functions[dispatch].function.permissions.as_deref().is_some_and(dispatch_clause)
                        })
                })
        });
        if !valid {
            errors.push(Diagnostic::error("HUE-F013","QueueDrain requires exactly trusted allocation-free C fn(usize)->usize, paired to the exact scalar Dispatch declaration in the same native adapter module",clause.map_or(entry.span,|c|c.span)));
        }
    }
}

fn registry_clause(clause:&crate::syntax::PermissionClause)->bool {
    clause.entries.iter().any(|e|matches!(&e.kind,crate::syntax::ExprKind::Call(c,_,_)
        if matches!(&c.kind,crate::syntax::ExprKind::Path(n) if n.as_slice()==["RegistryCreate"]||n.as_slice()==["RegistryStop"])))
}

fn exact_registry_entries(clause:&crate::syntax::PermissionClause,frame:&PermissionFrame)->bool {
    match frame.registry {
        Some(RegistryEffect::Create{..})=>clause.entries.len()==2,
        Some(RegistryEffect::Stop{..})=>clause.entries.len()==1,
        None=>false,
    }
}

/// Raw native lifecycle pairs are validated separately from abstract provider
/// matching. No ordinary body or isolated unpaired native stop gains authority.
fn validate_raw_registry(project:&Project,signatures:&[Signature],errors:&mut Vec<Diagnostic>) {
    let mut valid=BTreeMap::new();
    for (id,entry) in project.functions.iter().enumerate() {
        let Some(clause)=entry.function.permissions.as_deref() else{continue};
        if !registry_clause(clause){continue}
        let Some(sig)=signatures.get(id) else{continue};
        let frame=sig.permission_frame.as_ref();
        let exact=frame.is_some_and(|frame| {
            registry_shape(sig,frame)&&exact_registry_entries(clause,frame)
                &&sig.foreign.as_ref().is_some_and(|foreign|matches!(foreign,ForeignSignature{trust:Some(ForeignTrust::Declared{..}),..}))
                &&sig.ffi.as_ref().is_some_and(|ffi|ffi.abi==FfiAbi::C&&!ffi.export&&ffi.library.is_none())
                && sig.body_allocation==sig.allocation
        });
        if !exact {
            errors.push(Diagnostic::error("HUE-F013","RegistryCreate/RegistryStop require a trusted C pair, exact u64 key/u8 status and scoped Read/copy-only arguments",clause.span));
        } else if let Some(action)=frame.and_then(|f|f.registry) {valid.insert(id,action);}
    }
    let mut used=BTreeSet::new();
    for (&id,action) in &valid {
        if let RegistryEffect::Create{stop}=*action {
            if id==stop||!matches!(valid.get(&stop),Some(RegistryEffect::Stop{parameter:0}))
                ||project.functions.get(stop).is_none_or(|e|e.module!=project.functions[id].module) {
                errors.push(Diagnostic::error("HUE-F013","RegistryCreate must name its exact typed trusted RegistryStop in the same native adapter module",signatures[id].declaration));
            } else {used.insert(stop);}
        }
    }
    for (&id,action) in &valid {
        if matches!(action,RegistryEffect::Stop{..})&&!used.contains(&id) {
            errors.push(Diagnostic::error("HUE-F013","RegistryStop requires a paired RegistryCreate in the same native adapter module",signatures[id].declaration));
        }
    }
}

/// A generated bridge remains an ordinary independently checked typed call
/// until backend ABI erasure. The optional metadata never makes a raw
/// callback callable in Hue.
fn validate_thread_copy(project:&Project,signatures:&[Signature],errors:&mut Vec<Diagnostic>) {
    let adapter=project.thread_copy_adapter();
    let valid_metadata=|id:usize,sig:&Signature|{
        let Some(ast)=project.functions.get(id).and_then(|e|e.function.ffi.as_ref()) else{return false};
        project.valid_thread_copy_metadata(id)
            && exact_raw_frame(project,id,sig)
            && sig.permission_frame.as_ref().is_some_and(|f|scalar_dispatch_shape(sig,&sig.params,f))
            && sig.ffi.as_ref().is_some_and(|f|f.thread_copy==ast.thread_copy
                && f.thread_copy_dispatch.is_none()
                && f.symbol==ast.symbol.as_deref().unwrap_or(&project.functions[id].function.name)
                && f.thread_copy.as_ref().is_some_and(|s|s!=&f.symbol))
    };
    let selected_valid=adapter.is_some_and(|(dispatch,_,_)|signatures.get(dispatch)
        .is_some_and(|sig|valid_metadata(dispatch,sig)));
    let mut reserved=BTreeSet::from(["hue_std_thread_dispatch_copy".to_owned()]);
    for entry in &project.functions {
        if let Some(symbol)=entry.function.ffi.as_ref().and_then(|f|f.thread_copy.as_ref()){
            reserved.insert(symbol.clone());
        }
    }
    if let Some((dispatch,_,_))=adapter {
        if !selected_valid {
            errors.push(Diagnostic::error("HUE-F019","Selected ThreadRegistry copy metadata requires the exact trusted scalar Dispatch native adapter",project.functions[dispatch].span));
        }
    }
    for (id,entry) in project.functions.iter().enumerate() {
        let Some(sig)=signatures.get(id) else{continue};
        let generated=matches!(entry.function.origin,crate::syntax::FunctionOrigin::ThreadCopyBridge(_));
        if !generated&&!sig.generated_thread_copy {
            let metadata=entry.function.ffi.as_ref().and_then(|f|f.thread_copy.as_ref()).is_some()
                ||sig.ffi.as_ref().and_then(|f|f.thread_copy.as_ref()).is_some();
            if metadata&&!valid_metadata(id,sig) {
                errors.push(Diagnostic::error("HUE-F019","thread_copy metadata requires the exact selected canonical ThreadRegistry scalar Dispatch native adapter",sig.declaration));
            }
            if sig.ffi.as_ref().is_some_and(|f|f.thread_copy_dispatch.is_some()||reserved.contains(&f.symbol))
                ||entry.function.ffi.as_ref().is_some_and(|f|reserved.contains(f.symbol.as_deref().unwrap_or(&entry.function.name))) {
                errors.push(Diagnostic::error("HUE-F019","Reserved thread payload bridge",sig.declaration));
            }
            continue;
        }
        // Even unreachable bridges must retain their exact typed provenance.
        // Unavailable ones carry no trusted frame and cannot produce code.
        let typed=matches!(sig.params.as_slice(),[key,cb,input,size]
            if sig.type_params==0&&unsigned(&key.ty,64)&&unsigned(&size.ty,64)
            &&unsigned(&sig.ret,8)
            &&!key.mutable&&!cb.mutable&&!input.mutable&&!size.mutable
            &&ffi::copy_callback(&cb.ty)
            && matches!(&cb.ty,Type::Function{params,..} if params.as_slice()==[input.ty.clone()])
            && matches!(&input.ty,Type::Ptr{mutable:false,inner} if ffi::thread_data(inner)
                && crate::layout::value(inner).is_some_and(|l|
                    sig.allocation==if l.size>128{AllocationEffect::MayAllocate}else{AllocationEffect::Free}))
            && sig.body_allocation==sig.allocation&&sig.requires.is_empty()&&sig.ensures.is_empty());
        let worker=project.thread_copy_worker(id).and_then(|worker|signatures.get(worker));
        let matching_worker=worker.is_some_and(|w|sig.params.get(2).is_some_and(|data|
            w.type_params==0&&w.allocation==AllocationEffect::Free&&w.ret==Type::USIZE
            && w.params.len()==1&&w.params[0].ty==data.ty&&w.foreign.is_none()&&w.ffi.is_none()));
        let valid=generated&&sig.generated_thread_copy&&typed&&matching_worker
            && if project.unavailable_thread_copy.contains(&id) {
                adapter.is_none()&&sig.ffi.is_none()&&sig.foreign.is_none()&&sig.permission_frame.is_none()
            } else {
                selected_valid&&adapter.is_some_and(|(dispatch,module,symbol)|
                    sig.ffi.as_ref().is_some_and(|f|f.symbol==symbol&&f.thread_copy.is_none()
                        && f.thread_copy_dispatch.as_ref()==Some(&(dispatch,project.modules[module].path.clone()))
                        && f.abi==FfiAbi::C&&!f.export&&!f.trusted_caller&&f.library.is_none()))
                && trusted_direct_c(sig)
                && sig.permission_frame.as_ref().is_some_and(|f|{
                    let Some(clause)=entry.function.permissions.as_deref() else{return false};
                    let mut failures=Vec::new();
                    let mut exact=frames::lower_permissions(project,entry.module,&sig.params,clause,true,&mut failures);
                    exact.allocates=sig.allocation==AllocationEffect::MayAllocate;
                    exact.span=f.span;
                    failures.is_empty()&&exact==**f&&clause.entries.len()==2
                        && !f.deallocates && f.handle.is_none()&&f.handle_borrows.is_empty()
                        && f.registry.is_none()&&f.queue_drain.is_none()
                        && f.writes.is_empty()&&f.static_reads.is_empty()&&f.static_writes.is_empty()
                        && f.callbacks.is_empty()&&f.spawned_callbacks.is_empty()
                        && f.spawned_partitions.is_empty()&&f.lent_callbacks.is_empty()
                        && f.started_callbacks.is_empty()
                        &&f.dispatched_callbacks.as_slice()==[1]
                        &&matches!(f.reads.as_slice(),[p] if p.parameter==2&&p.projections.is_empty())
                })
            };
        if !valid {
            errors.push(Diagnostic::error("HUE-F019","Generated thread copy requires exact closed payload, worker, selected ThreadRegistry dispatch and private native ABI/effects",sig.declaration));
        }
    }
}

pub(crate) fn validate_native_provider_protocols(check:&crate::Check)->Result<(),Diagnostic> {
    if !check.project.functions.iter().any(|e|e.function.permissions.as_deref().is_some_and(|c|registry_clause(c)||drain_clause(c))
        ||e.function.ffi.as_ref().is_some_and(|f|f.thread_copy.is_some()))
        && !check.project.providers.iter().any(|p|p.declaration.methods.iter().any(|m|m.function.permissions.as_deref().is_some_and(|clause|registry_clause(clause)||dispatch_clause(clause)||drain_clause(clause))))
        && !check.functions.iter().any(|f|f.signature.generated_thread_copy
            ||f.signature.ffi.as_ref().is_some_and(|i|i.thread_copy_dispatch.is_some()||i.thread_copy.is_some())
            || f.signature.permission_frame.as_ref().is_some_and(|frame|frame.queue_drain.is_some())) {
        return Ok(())
    }
    let signatures:Vec<_>=check.functions.iter().map(|f|f.signature.clone()).collect();
    let mut errors=Vec::new();
    validate(&check.project,&signatures,&mut errors);
    errors.into_iter().next().map_or(Ok(()),Err)
}

pub(super) fn validate(project:&Project,signatures:&[Signature],errors:&mut Vec<Diagnostic>) {
    validate_raw_registry(project,signatures,errors);
    validate_raw_drains(project,signatures,errors);
    validate_thread_copy(project,signatures,errors);
    for provider in &project.providers {
        let mut expected=BTreeMap::<usize,PermissionFrame>::new();
        let mut typed_starts=BTreeSet::new();
        let mut typed_waits=Vec::new();
        let has_drain=provider.declaration.methods.iter().any(|m|m.function.permissions.as_deref().is_some_and(drain_clause));
        for (index,method) in provider.declaration.methods.iter().enumerate() {
            let f=&method.function;
            let Some(clause)=&f.permissions else{continue};
            let Some(&id)=provider.implementations.get(&index).or_else(||provider.unavailable.get(&index)) else{continue};
            let Some(sig)=signatures.get(id) else {
                errors.push(Diagnostic::error("HUE-F013","provider ownership slot lacks a typed signature",method.span));
                continue;
            };
            if has_drain&&(drain_clause(clause)||dispatch_clause(clause))&&!exact_queue_signature(project,provider.module,f,sig) {
                errors.push(Diagnostic::error("HUE-F013","selected QueueDrain/Dispatch must match the exact declared typed signature",clause.span));
            }
            if sig.params.len()!=f.params.len(){continue}
            let mut params=sig.params.clone();
            for (actual,formal) in params.iter_mut().zip(&f.params) {
                actual.name=formal.name.clone();
                actual.mutable=formal.mutable;
            }
            // resolve/providers.rs admits only the provider's own Release
            // method slots. Resolve those selected concrete identities using
            // the ordinary effect type checker, without attaching this
            // frame to any signature or treating the declaration as FFI.
            let mut frame=frames::lower_permissions(project,provider.module,&params,clause,true,errors);
            frame.allocates=f.allocation==AllocationEffect::MayAllocate;
            super::check_c_frame(&params,&frame,errors);
            // Revalidate the precise thread shape against typed parameters,
            // including missing slots. Only a Start callback may be retained;
            // no reference-bearing payload, extra callback or mutable formal
            // is admitted. The actual foreign frame still must match exactly.
            let worker = if let [index]=frame.started_callbacks.as_slice() {Some(*index)}else{None};
            let start_shape=worker.is_some_and(|index| {
                frame.allocates&&frame.deallocates&&matches!(frame.handle,Some(HandleEffect::Acquire{..}))
                    && params.get(index).is_some_and(|p|!p.mutable&&ffi::c_thread_entry(&p.ty))
                    && params.iter().enumerate().all(|(i,p)|i==index||(!p.mutable&&ffi::c_scalar(&p.ty)))
                    && frame.handle_borrows.is_empty()&&frame.reads.is_empty()&&frame.writes.is_empty()
                    && frame.static_reads.is_empty()&&frame.static_writes.is_empty()
                    && frame.callbacks.is_empty()&&frame.spawned_callbacks.is_empty()
                    && frame.spawned_partitions.is_empty()&&frame.lent_callbacks.is_empty()
                    && frame.dispatched_callbacks.is_empty()
            });
            let wait_shape=frame.started_callbacks.is_empty()&&!frame.allocates&&frame.deallocates
                && frame.handle.is_none()&&matches!(frame.handle_borrows.as_slice(),[borrow] if borrow.parameter==0)
                && matches!(params.as_slice(),[p] if !p.mutable&&ffi::c_owned_handle(&p.ty))
                && (sig.ret==Type::Unit||ffi::c_scalar(&sig.ret))
                && frame.reads.is_empty()&&frame.writes.is_empty()&&frame.static_reads.is_empty()&&frame.static_writes.is_empty()
                && frame.callbacks.is_empty()&&frame.spawned_callbacks.is_empty()&&frame.spawned_partitions.is_empty()
                && frame.lent_callbacks.is_empty()&&frame.dispatched_callbacks.is_empty();
            // Native acquisition may need to release intermediate storage
            // or a local resource on failure before returning its one owned
            // result. This is not Start: neither caller borrows nor callbacks
            // may be retained. Exactly one whole shared Read and one distinct
            // whole mutable Write, with copied scalar arguments, are admitted.
            let cleanup_shape=match (frame.reads.as_slice(),frame.writes.as_slice()) {
                ([read],[write]) if read.parameter!=write.parameter
                    && read.projections.is_empty()&&write.projections.is_empty()=> {
                    frame.allocates&&frame.deallocates
                        && matches!(frame.handle,Some(HandleEffect::Acquire{..}))
                        && ffi::c_owned_handle(&sig.ret)
                        && frame.handle_borrows.is_empty()
                        && frame.static_reads.is_empty()&&frame.static_writes.is_empty()
                        && frame.callbacks.is_empty()&&frame.started_callbacks.is_empty()
                        && frame.spawned_callbacks.is_empty()&&frame.spawned_partitions.is_empty()
                        && frame.lent_callbacks.is_empty()&&frame.dispatched_callbacks.is_empty()
                        && params.get(read.parameter).is_some_and(|p|!p.mutable
                            && matches!(p.ty,Type::Ptr{mutable:false,..})&&ffi::c_argument(&p.ty))
                        && params.get(write.parameter).is_some_and(|p|!p.mutable
                            && matches!(p.ty,Type::Ptr{mutable:true,..})&&ffi::c_argument(&p.ty))
                        && params.iter().enumerate().all(|(i,p)| !p.mutable
                            && (i==read.parameter||i==write.parameter||ffi::c_scalar(&p.ty)))
                }
                _=>false,
            };
            // Release intrinsically sets the may-deallocate frame bit. Do
            // not mistake that existing ownership protocol for an explicit
            // additional Dealloc directive.
            let explicit_dealloc=clause.entries.iter().any(|e|matches!(&e.kind,crate::syntax::ExprKind::Path(path) if path.as_slice()==["Dealloc"]));
            if (!frame.started_callbacks.is_empty()||explicit_dealloc)&&!start_shape&&!wait_shape&&!cleanup_shape {
                errors.push(Diagnostic::error("HUE-F013","provider Dealloc requires one independent scalar Start callback, one concrete handle BorrowHandle/Dealloc wait, or a cleanup-on-acquire method with distinct whole scoped Read/Write regions and copied scalar arguments",clause.span));
            }
            let dispatch_shape=scalar_dispatch_shape(sig,&params,&frame)&&clause.entries.len()==1;
            if dispatch_clause(clause)&&!dispatch_shape {
                errors.push(Diagnostic::error("HUE-F013","provider scalar Dispatch requires exact allocation-free fn(key:u64, callback:fn(u64)->u64, input:u64)->u8, with only Dispatch(callback) and copied scalar inputs",clause.span));
            }
            if drain_clause(clause)&&(!drain_shape(sig,&params,&frame)||clause.entries.len()!=1) {
                errors.push(Diagnostic::error("HUE-F013","provider QueueDrain requires exact allocation-free fn(usize)->usize with only its paired scalar Dispatch slot",clause.span));
            }
            let valid_types=params.iter().enumerate().all(|(i,p)|ffi::c_argument(&p.ty)
                && (!ffi::c_callback_type(&p.ty)||(start_shape&&worker==Some(i))||(dispatch_shape&&i==1)))
                && (sig.ret==Type::Unit || ffi::c_copy_value(&sig.ret) || ffi::c_owned_handle(&sig.ret));
            if !valid_types {
                errors.push(Diagnostic::error("HUE-F013","provider ownership effect signatures require supported C argument and return types",clause.span));
            }
            if start_shape && valid_types {typed_starts.insert(id);}
            if explicit_dealloc && wait_shape && valid_types {
                // The shape check guarantees exactly one borrow. Store the
                // typed selected/placeholder closer identity, not its name.
                if let [borrow]=frame.handle_borrows.as_slice(){typed_waits.push((borrow.closer,frame.span));}
            }
            if registry_clause(clause)&&(!registry_shape(sig,&frame)||!exact_registry_entries(clause,&frame)) {
                errors.push(Diagnostic::error("HUE-F013","provider registry lifecycle requires exact u64 key/u8 status, scoped Read/copy-only create arguments and one paired stop",clause.span));
            }
            if let Some(&span)=provider.native_bindings.get(&index) {
                if let Some(dispatch)=frame.queue_drain {
                    if project.unavailable_provider_slots.contains_key(&dispatch) {
                        errors.push(Diagnostic::error("HUE-F013","bound QueueDrain requires an available concrete scalar Dispatch method",span));
                    }
                }
                if let Some(RegistryEffect::Create{stop})=frame.registry {
                    if project.unavailable_provider_slots.contains_key(&stop) {
                        errors.push(Diagnostic::error("HUE-F013","bound RegistryCreate requires an available concrete RegistryStop",span));
                    }
                }
                let acquired_closer=match frame.handle {Some(HandleEffect::Acquire{closer})=>Some(closer),_=>None};
                let missing_closer=acquired_closer.into_iter().chain(frame.handle_borrows.iter().map(|borrow|borrow.closer))
                    .find(|closer|project.unavailable_provider_slots.contains_key(closer));
                let actual_matches=sig.foreign.as_ref().is_some_and(|foreign| matches!(foreign,ForeignSignature{trust:Some(ForeignTrust::Declared{..}),..}))
                    && sig.ffi.as_ref().is_some_and(|ffi|ffi.abi==FfiAbi::C&&!ffi.export&&ffi.library.is_none())
                    && sig.params.iter().zip(&params).all(|(a,b)|a.mutable==b.mutable)
                    && sig.allocation==f.allocation && sig.body_allocation==f.allocation
                    && sig.permission_frame.as_ref().is_some_and(|actual| {
                        let mut expected=frame.clone();
                        expected.span=actual.span;
                        expected==**actual
                    });
                if let Some(closer)=missing_closer {
                    let mut error=Diagnostic::error("HUE-F013","bound native provider Acquire or BorrowHandle requires an available concrete Release method; its closing method is explicitly unavailable",span);
                    if let Some(declaration)=project.unavailable_provider_explicit_span(closer) {
                        error.related.push(Related{span:declaration,message:"closing method explicitly unavailable on selected target".into()});
                    }
                    errors.push(error);
                } else if !actual_matches {
                    let mut error=Diagnostic::error("HUE-F013","native provider binding must exactly match its declared typed ownership and memory effects",span);
                    error.related.extend([
                        Related{span:clause.span,message:"abstract provider effects declared here".into()},
                        Related{span:sig.declaration,message:"existing native declaration here".into()},
                    ]);
                    errors.push(error);
                }
            }
            expected.insert(id,frame);
        }
        // Check the protocol shape even when no target implementation exists.
        // Here IDs refer to typed missing slots; they cannot reach verification.
        let closes=|id:usize,ty:&Type|{
            let Some(close)=expected.get(&id) else{return false};
            let Some(s)=signatures.get(id) else{return false};
            !close.allocates && s.ret==Type::Unit && s.requires.is_empty()&&s.ensures.is_empty()
                && matches!(s.params.as_slice(),[p] if ffi::c_owned_handle(&p.ty)&&ffi::c_handle_pointee(&p.ty)==ffi::c_handle_pointee(ty))
                && close.handle==Some(HandleEffect::Release{parameter:0}) && close.handle_borrows.is_empty()
        };
        let mut start_closers=BTreeSet::new();
        for (&id,frame) in &expected {
            let Some(sig)=signatures.get(id) else{continue};
            let valid=(match frame.handle {
                Some(HandleEffect::Acquire{closer})=>frame.allocates && sig.ensures.is_empty()
                    && ffi::c_owned_handle(&sig.ret)&&closer!=id&&closes(closer,&sig.ret),
                Some(HandleEffect::Release{parameter:0})=>matches!(sig.params.as_slice(),[p] if closes(id,&p.ty)),
                None=>!ffi::c_handle_type(&sig.ret),
                _=>false,
            })&&frame.handle_borrows.iter().all(|borrow|borrow.closer!=id&&sig.params.get(borrow.parameter).is_some_and(|param|closes(borrow.closer,&param.ty)));
            if !valid {
                errors.push(Diagnostic::error("HUE-F013","invalid provider ownership protocol: Acquire, BorrowHandle and Release must share the provider's exact typed closing slot",frame.span));
            } else if typed_starts.contains(&id) {
                if let Some(HandleEffect::Acquire{closer})=frame.handle {start_closers.insert(closer);}
            }
        }
        // An unavailable slot can describe a paired shape, but supplies no
        // frame and no authority. Concrete drains require the selected
        // Dispatch binding from this same provider, validated raw above.
        for (&id,frame) in &expected {
            if let Some(dispatch)=frame.queue_drain {
                let paired=dispatch!=id&&expected.get(&dispatch).is_some_and(|f|
                    signatures.get(dispatch).is_some_and(|s|scalar_dispatch_shape(s,&s.params,f)));
                let selected_drain=provider.implementations.iter().any(|(index,actual)|*actual==id&&provider.native_bindings.contains_key(index));
                let selected_dispatch=provider.implementations.iter().any(|(index,actual)|*actual==dispatch&&provider.native_bindings.contains_key(index));
                if !paired||(selected_drain&&!selected_dispatch) {
                    errors.push(Diagnostic::error("HUE-F013","QueueDrain must name the exact typed scalar Dispatch slot or available selected native binding in this provider",frame.span));
                }
            }
        }
        // A registry pair never creates an opaque ownership frame. Both
        // methods must still match the exact selected typed native IDs.
        let mut registry_stops=BTreeSet::new();
        for (&id,frame) in &expected {
            if let Some(RegistryEffect::Create{stop})=frame.registry {
                if stop==id||!expected.get(&stop).is_some_and(|f|matches!(f.registry,Some(RegistryEffect::Stop{parameter:0}))
                    &&signatures.get(stop).is_some_and(|s|registry_shape(s,f))) {
                    errors.push(Diagnostic::error("HUE-F013","RegistryCreate must name its exact typed RegistryStop slot in the same provider",frame.span));
                } else {registry_stops.insert(stop);}
            }
        }
        for (&id,frame) in &expected {
            if matches!(frame.registry,Some(RegistryEffect::Stop{..}))&&!registry_stops.contains(&id) {
                errors.push(Diagnostic::error("HUE-F013","RegistryStop requires a paired RegistryCreate slot in the same provider",frame.span));
            }
        }
        // BorrowHandle+Dealloc is reserved for a declared thread family.
        // Even an unavailable Start slot may establish the abstract shape,
        // but it supplies no frame or authority. Concrete wait binding must
        // still use a real available Release and all ordinary call checks.
        for (closer,span) in typed_waits {
            if !start_closers.contains(&closer) {
                errors.push(Diagnostic::error("HUE-F013","provider BorrowHandle/Dealloc wait must share the exact typed Release slot of a valid Start method in the same provider",span));
            }
        }
    }
}
