use super::{
    AllocationEffect, BinOp, CallPath, I, K, LoopScope, Lower, Project, Signature, T,
    TraitLookupError, Type, ast, element, ex, named_receiver_key,
    variant_methods::ReceiverAdaptation,
};
use crate::ir::Expr;

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(super) enum Step {
    IntoIter,
    Next,
}

impl Step {
    fn interface(self) -> (&'static str, &'static str) {
        match self {
            Self::IntoIter => ("IntoIterator", "into_iter"),
            Self::Next => ("Iterator", "next"),
        }
    }
}

pub(super) fn call_target(
    project: &Project,
    signatures: &[Signature],
    caller: usize,
    receiver: &Type,
    step: Step,
) -> Result<Option<usize>, TraitLookupError> {
    let (interface, method) = step.interface();
    let entry = &project.functions[caller];
    let trait_path = ["std".into(), "iter".into(), interface.into()];
    let Some(trait_id) = project.lookup_existential_trait(entry.module, &trait_path) else {
        return Ok(None);
    };
    let matches_receiver = |id: usize| {
        let signature = &signatures[id];
        matches!(signature.params.as_slice(), [param] if &param.ty == receiver)
    };
    if let Some(witness) = &entry.bound_instance
        && witness.secondary.is_none()
        && project.implementation_trait(witness.implementation) == trait_id
        && let Some(&id) = witness.methods.get(method)
        && matches_receiver(id)
    {
        if let Some(reason) = project.method_denial(entry.module, id) {
            return Err(format!("method '{method}' {reason}").into());
        }
        return Ok(Some(id));
    }
    let Some(key) = named_receiver_key(receiver) else {
        return Ok(None);
    };
    project.lookup_dot_method(entry.module, &key, Some(trait_id), method, matches_receiver)
}

impl Lower<'_> {
    pub(super) fn for_loop(
        &mut self,
        binding: &ast::ForBinding,
        iterable: &ast::Expr,
        invariants: &[ast::Expr],
        body: &ast::Block,
    ) {
        self.enter();
        let value = self.value(iterable, None);
        if self.current.is_some() && value.ty != Type::Error {
            if let Some(item) = element(&value.ty).cloned() {
                self.for_indexed(binding, value, item, invariants, body);
            } else {
                self.for_iterator(binding, value, invariants, body);
            }
        }
        self.leave(body.span);
    }

    pub(super) fn bind_for_item(&mut self, binding: &ast::ForBinding, value: Expr) {
        let span = value.span;
        match binding {
            ast::ForBinding::Name(name) => {
                self.bind(name, value.ty.clone(), false, Some(value), span);
            }
            ast::ForBinding::Product(pattern) => self.let_product(pattern, value, span),
        }
    }

    fn iteration_call(&mut self, step: Step, receiver: Expr) -> Option<Expr> {
        let span = receiver.span;
        let id = match call_target(self.project, self.signatures, self.id, &receiver.ty, step) {
            Ok(Some(id)) => id,
            Ok(None) => {
                let (interface, _) = step.interface();
                self.error(
                    "HUE-T010",
                    format!(
                        "for requires a visible std::iter::{interface} implementation for {}",
                        receiver.ty
                    ),
                    span,
                );
                return None;
            }
            Err(error) => {
                self.errors.push(self.project.trait_error(error, span));
                return None;
            }
        };
        self.scoped_callees.push((
            CallPath::Iteration {
                step,
                receiver: Box::new(receiver.ty.clone()),
            },
            id,
        ));
        Some(self.direct_call_with_first(id, Some(receiver), &[], AllocationEffect::Free, span))
    }

    fn for_iterator(
        &mut self,
        binding: &ast::ForBinding,
        iterable: Expr,
        invariants: &[ast::Expr],
        body: &ast::Block,
    ) {
        let span = iterable.span;
        let Some(iterator) = self.iteration_call(Step::IntoIter, iterable) else {
            return;
        };
        let cursor = self.reserve("<for iterator>", iterator.ty.clone(), true, span, true);
        let receiver = self.adapt_inherent_receiver(
            self.local(cursor, span),
            ReceiverAdaptation::Borrow(true),
            false,
        );
        let Some(next) = self.iteration_call(Step::Next, receiver) else {
            return;
        };
        let Type::Option(item) = &next.ty else {
            self.error("HUE-T010", "Iterator::next must return Option", span);
            return;
        };
        let item = item.as_ref().clone();
        self.record_iterations(span, || None);
        self.emit(I::Live(cursor, Some(iterator)), span);
        let head = self.block();
        let entry = self.block();
        let done = self.block();
        let exit = self.block();
        self.end(T::Goto(head));
        self.current = Some(head);
        for invariant in invariants {
            let condition = self.predicate(invariant);
            self.emit(I::Assert(condition), invariant.span);
        }
        self.loops.push(LoopScope {
            next: head,
            exit,
            depth: self.scopes.len(),
            has_break: false,
        });
        self.enter();
        let result = self.reserve("<next item>", next.ty.clone(), false, span, true);
        self.emit(I::Live(result, Some(next)), span);
        let value = self.local(result, span);
        let none = ex(K::None, value.ty.clone(), span);
        let condition = ex(
            K::Binary(BinOp::Ne, Box::new(value), Box::new(none)),
            Type::Bool,
            span,
        );
        self.end(T::Branch {
            condition,
            yes: entry,
            no: done,
        });

        self.current = Some(entry);
        let payload = ex(K::Inner(Box::new(self.local(result, span))), item, span);
        self.bind_for_item(binding, payload);
        self.body(body);
        self.leave(body.span);
        self.end(T::Goto(head));
        self.loops.pop();

        self.current = Some(done);
        self.emit(I::End(result), span);
        self.end(T::Goto(exit));
        self.current = Some(exit);
    }
}
