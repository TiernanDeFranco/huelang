//! Validate a provider's abstract ownership protocol against existing native
//! declarations. An expected frame is comparison data only; it never grants
//! trust, reaches the verifier as a native frame, or changes an imported ID.
use super::{Diagnostic, ForeignSignature, ForeignTrust, Project, Related, Signature, Type, ffi, frames};
use crate::{ir::{HandleEffect,PermissionFrame},syntax::{AllocationEffect,FfiAbi}};
use std::collections::BTreeMap;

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

pub(super) fn validate(project:&Project,signatures:&[Signature],errors:&mut Vec<Diagnostic>) {
    for provider in &project.providers {
        let mut expected=BTreeMap::<usize,PermissionFrame>::new();
        for (index,method) in provider.declaration.methods.iter().enumerate() {
            let f=&method.function;
            let Some(clause)=&f.permissions else{continue};
            let Some(&id)=provider.implementations.get(&index).or_else(||provider.unavailable.get(&index)) else{continue};
            let Some(sig)=signatures.get(id) else {
                errors.push(Diagnostic::error("HUE-F013","provider ownership slot lacks a typed signature",method.span));
                continue;
            };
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
            let valid_types=params.iter().all(|p|ffi::c_argument(&p.ty)&&!ffi::c_callback_type(&p.ty))
                && (sig.ret==Type::Unit || ffi::c_copy_value(&sig.ret) || ffi::c_owned_handle(&sig.ret));
            if !valid_types {
                errors.push(Diagnostic::error("HUE-F013","provider ownership effect signatures require supported C argument and return types",clause.span));
            }
            if let Some(&span)=provider.native_bindings.get(&index) {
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
            }
        }
    }
}
