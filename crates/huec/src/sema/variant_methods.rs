use super::*;

#[derive(Clone, Copy)]
pub(super) enum ReceiverAdaptation {
    Same,
    Borrow(bool),
    ReadOnly,
}

pub(super) struct InherentCandidate {
    pub id: usize,
    pub adaptation: ReceiverAdaptation,
}

pub(super) fn inherent_target(
    project: &Project,
    signatures: &[Signature],
    module: usize,
    caller: usize,
    receiver: &Type,
    method: &str,
) -> Result<Option<InherentCandidate>, String> {
    let named = if let Type::Ptr { inner, .. } = receiver {
        inner.as_ref()
    } else {
        receiver
    };
    let Type::Record(record) = named else {
        return Ok(None);
    };
    let mut visible = None;
    let mut bounded = Vec::new();
    let mut denied = None;
    project.request_capacity_method(module,&record.name,&record.type_args,method,false);
    for id in project.inherent_methods(&record.name, method) {
        let signature = &signatures[id];
        let Some(parameter) = signature.params.first() else {
            continue;
        };
        let mut types = vec![None; signature.type_params];
        let (pattern, actual, adaptation) = match (&parameter.ty, receiver) {
            (Type::Ptr { mutable, inner }, Type::Record(_)) => (
                inner.as_ref(),
                receiver,
                ReceiverAdaptation::Borrow(*mutable),
            ),
            (
                Type::Ptr {
                    mutable: false,
                    inner,
                },
                Type::Ptr {
                    mutable: true,
                    inner: actual,
                },
            ) => (
                inner.as_ref(),
                actual.as_ref(),
                ReceiverAdaptation::ReadOnly,
            ),
            _ => (&parameter.ty, receiver, ReceiverAdaptation::Same),
        };
        if !generics::infer_parameter(pattern, actual, &mut types) {
            continue;
        }
        if let Some(reason) = project.method_denial(module, id) {
            denied = Some(reason);
            continue;
        }
        if project.functions[id].bound_instance.is_some() {
            bounded.push(InherentCandidate{id,adaptation});
            continue;
        }
        if visible.is_some() {
            return Err(format!(
                "ambiguous inherent method '{method}' on {receiver}"
            ));
        }
        visible = Some(InherentCandidate { id, adaptation });
    }
    if !bounded.is_empty() {
        if visible.is_some(){return Err(format!("ambiguous inherent method '{method}' on {receiver}"));}
        let forwarded=project.functions[caller].bound_instance.as_ref().filter(|instance|instance.secondary.is_none()).map(|instance|instance.implementation);
        let selected=project.choose_bound_instance(module,bounded.iter().map(|c|c.id),forwarded)
            .map_err(|_|format!("ambiguous trait implementation for inherent method '{method}' on {receiver}"))?;
        if let Some(id)=selected{return Ok(bounded.into_iter().find(|c|c.id==id));}
    }
    if visible.is_none()
        && let Some(reason) = denied
    {
        return Err(format!("method '{method}' {reason}"));
    }
    if visible.is_none() && project.has_bound_inherent(&record.name,&record.type_args,method) {
        return Err(format!("no visible matching trait implementation for inherent method '{method}' on {receiver}"));
    }
    Ok(visible)
}

impl Lower<'_> {
    pub(super) fn try_parent_method(
        &mut self,
        value: &Expr,
        name: &str,
        args: &[ast::Expr],
        marker: AllocationEffect,
        span: Span,
        allow_temporary: bool,
    ) -> Option<Expr> {
        let parent = self.variant_parent(&value.ty)?;
        match inherent_target(
            self.project,
            self.signatures,
            self.proof_scope_module(),
            self.id,
            &parent,
            name,
        ) {
            Ok(Some(candidate)) => {
                self.used_variant_dispatch = true;
                if value.ty.needs_drop() && matches!(&value.ty,Type::Record(r) if r.enum_subset().is_some())
                    && !matches!(candidate.adaptation,ReceiverAdaptation::Same){
                    self.error("HUE-T005","Owning enum subsets support consuming by-value parent methods only; widen explicitly before borrowing",span);
                    return Some(error_expr(span));
                }
                if matches!(candidate.adaptation, ReceiverAdaptation::Borrow(true)) {
                    self.error(
                        "HUE-T005",
                        "a variant cannot be mutably borrowed as its parent enum",
                        span,
                    );
                    return Some(error_expr(span));
                }
                let widened = self.coerce(value.clone(), &parent);
                let receiver =
                    self.adapt_inherent_receiver(widened, candidate.adaptation, allow_temporary);
                Some(self.direct_call_with_first(candidate.id, Some(receiver), args, marker, span))
            }
            Err(reason) => {
                self.error("HUE-T002", reason, span);
                Some(error_expr(span))
            }
            Ok(None) => {
                match dot_call_target(self.project, self.signatures, self.id, &parent, name) {
                    Ok(Some(id)) => {
                        self.used_variant_dispatch = true;
                        let receiver = self.coerce(value.clone(), &parent);
                        Some(self.direct_call_with_first(id, Some(receiver), args, marker, span))
                    }
                    Ok(None) => None,
                    Err(error) => {
                        self.errors.push(self.project.trait_error(error, span));
                        Some(error_expr(span))
                    }
                }
            }
        }
    }

    pub(super) fn adapt_inherent_receiver(
        &mut self,
        value: Expr,
        adaptation: ReceiverAdaptation,
        allow_temporary: bool,
    ) -> Expr {
        match adaptation {
            ReceiverAdaptation::Same => value,
            ReceiverAdaptation::Borrow(mutable) => {
                let span = value.span;
                let value = if addressable(&value) {
                    value
                } else if !mutable && allow_temporary {
                    let id = self.reserve("<method receiver>", value.ty.clone(), false, span, true);
                    self.emit(I::Live(id, Some(value)), span);
                    self.local(id, span)
                } else {
                    self.error(
                        "HUE-T005",
                        "bind this receiver before calling a borrowed method",
                        span,
                    );
                    return error_expr(span);
                };
                if mutable && !self.writable(&value) {
                    self.error(
                        "HUE-T005",
                        "mutable method receiver requires a writable place",
                        span,
                    );
                    return error_expr(span);
                }
                let ty = Type::Ptr {
                    mutable,
                    inner: Box::new(value.ty.clone()),
                };
                ex(
                    K::Borrow {
                        mutable,
                        raw: false,
                        place: Box::new(value),
                    },
                    ty,
                    span,
                )
            }
            ReceiverAdaptation::ReadOnly => {
                let Type::Ptr { inner, .. } = &value.ty else {
                    unreachable!()
                };
                let span = value.span;
                let inner = inner.clone();
                let place = ex(K::Deref(Box::new(value)), inner.as_ref().clone(), span);
                ex(
                    K::Borrow {
                        mutable: false,
                        raw: false,
                        place: Box::new(place),
                    },
                    Type::Ptr {
                        mutable: false,
                        inner,
                    },
                    span,
                )
            }
        }
    }
}
