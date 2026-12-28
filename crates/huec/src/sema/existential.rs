use super::{CallPath, Lower, error_expr, ex, integer_type, named_receiver_key};
use crate::{
    diag::{Diagnostic, Related, Span},
    ir::{Expr, ExprKind as K, TraitObject, TraitObjectMethod, Type},
    resolve::Project,
    syntax::{self as ast, AllocationEffect, BinOp, ExprKind as E, TypeKind as T},
};
use std::sync::Arc;

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Interface {
    object: Result<Arc<TraitObject>, String>,
    name: String,
    declaration: Span,
}

impl Interface {
    pub(super) fn new(project: &Project, id: usize) -> Self {
        let entry = &project.traits[id];
        let name = format!(
            "{}::{}",
            project.qualified_module(entry.module),
            entry.declaration.name
        );
        let object = object_methods(&entry.declaration, entry.visibility).map(|methods| {
            Arc::new(TraitObject {
                id,
                name: name.clone(),
                methods,
            })
        });
        Self {
            object,
            name,
            declaration: entry.span,
        }
    }

    pub(super) fn resolve(
        self,
        read_only_reference: bool,
        span: Span,
        errors: &mut Vec<Diagnostic>,
    ) -> Type {
        match &self.object {
            Ok(object) if read_only_reference => Type::TraitRef(Arc::clone(object)),
            Ok(object) => Type::TraitInline(Arc::clone(object)),
            Err(reason) => self.report_unsupported(reason.clone(), span, errors),
        }
    }

    pub(super) fn resolve_owner(self, span: Span, errors: &mut Vec<Diagnostic>) -> Type {
        match self.object.clone() {
            Ok(object) => Type::TraitOwner(object),
            Err(reason) => self.report_unsupported(reason, span, errors),
        }
    }

    fn report_unsupported(&self, reason: String, span: Span, errors: &mut Vec<Diagnostic>) -> Type {
        let mut diagnostic = Diagnostic::error(
            "HUE-T047",
            format!("Unsupported existential use of '{}'", self.name),
            span,
        );
        diagnostic.reason.push(reason);
        diagnostic.related.push(Related {
            span: self.declaration,
            message: "Trait declared here".into(),
        });
        errors.push(diagnostic);
        Type::Error
    }
}

fn object_methods(
    decl: &ast::TraitDecl,
    visibility: ast::Visibility,
) -> Result<Vec<TraitObjectMethod>, String> {
    if !decl.generics.is_empty() {
        return Err("Existential references currently require a nongeneric trait.".into());
    }
    let mut methods = Vec::new();
    for method in &decl.methods {
        let function = &method.function;
        if function.kind != ast::FunctionKind::Runtime {
            continue;
        }
        let unsupported = |reason| Err(format!("Method '{}': {reason}", function.name));
        if function.allocation != AllocationEffect::Free || function.foreign.is_some() {
            return unsupported(
                "existential dispatch requires a safe, allocation-free Hue method.",
            );
        }
        if !function.generics.is_empty() || function.trait_bound.is_some() {
            return unsupported("existential methods cannot declare type parameters.");
        }
        let Some((receiver, parameters)) = function.params.split_first() else {
            return unsupported("expected a read-only `self: &Self` receiver.");
        };
        if receiver.name != "self"
            || receiver.mutable
            || !matches!(&receiver.ty.kind, T::Pointer { mutable: false, inner }
                if matches!(&inner.kind, T::Named(path) if path.as_slice() == ["Self"]))
        {
            return unsupported("expected a read-only `self: &Self` receiver.");
        }
        let Some(params) = parameters
            .iter()
            .map(|p| scalar(&p.ty))
            .collect::<Option<Vec<_>>>()
        else {
            return unsupported(
                "existential parameters after the receiver must be built-in scalar types.",
            );
        };
        let Some(ret) = function.ret.as_ref().map_or(Some(Type::Unit), scalar) else {
            return unsupported("existential method results must be built-in scalars or unit.");
        };
        let Some((requires, ensures)) = scalar_contracts(function, &params, &ret) else {
            return unsupported(
                "existential caller requirements must be Boolean combinations of scalar arguments and literals. Receiver-dependent requirements need a statically resolved call.",
            );
        };
        let argument_names = if requires.is_empty() {
            Vec::new()
        } else {
            parameters.iter().map(|p| p.name.clone()).collect()
        };
        methods.push(TraitObjectMethod {
            visibility: visibility.min(method.visibility.unwrap_or_default()),
            name: function.name.clone(),
            params,
            ret,
            argument_names,
            requires,
            ensures,
        });
    }
    if methods.is_empty() {
        return Err("The trait has no executable methods to dispatch.".into());
    }
    Ok(methods)
}

fn scalar_contracts(
    function: &ast::Function,
    params: &[Type],
    ret: &Type,
) -> Option<(Vec<Expr>, Vec<Expr>)> {
    if function.requires.is_empty() && function.ensures.is_empty() {
        return Some((Vec::new(), Vec::new()));
    }
    let mut inputs = function.params[1..]
        .iter()
        .zip(params)
        .map(|(parameter, ty)| (parameter.name.as_str(), ty))
        .collect::<Vec<_>>();
    let requires = function
        .requires
        .iter()
        .map(|condition| scalar_condition(condition, &inputs))
        .collect::<Option<_>>()?;
    inputs.push(("result", ret));
    let ensures = function
        .ensures
        .iter()
        .filter_map(|condition| scalar_condition(condition, &inputs))
        .collect();
    Some((requires, ensures))
}

/// Lower only total scalar expressions. The same expression is also lowered
/// normally in the witness, with its inherited trait clauses intact.
fn scalar_condition(expr: &ast::Expr, bindings: &[(&str, &Type)]) -> Option<Expr> {
    let condition = |expr| scalar_condition(expr, bindings).map(Box::new);
    let kind = match &expr.kind {
        E::Unary(ast::UnOp::Not, inner) => K::Not(condition(inner)?),
        E::Binary(op @ (BinOp::And | BinOp::Or), left, right) => {
            K::Binary(*op, condition(left)?, condition(right)?)
        }
        E::Binary(
            op @ (BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge),
            left,
            right,
        ) => {
            let inferred = scalar_hint(left, bindings).or_else(|| scalar_hint(right, bindings));
            let ty = inferred.unwrap_or(&Type::I32);
            if !matches!(ty, Type::Int(_))
                && !(matches!(ty, Type::Bool | Type::Char) && matches!(op, BinOp::Eq | BinOp::Ne))
            {
                return None;
            }
            K::Binary(
                *op,
                Box::new(scalar_atom(left, bindings, ty)?),
                Box::new(scalar_atom(right, bindings, ty)?),
            )
        }
        _ => return scalar_atom(expr, bindings, &Type::Bool),
    };
    Some(ex(kind, Type::Bool, expr.span))
}

fn scalar_local(expr: &ast::Expr, bindings: &[(&str, &Type)]) -> Option<usize> {
    let E::Path(path) = &expr.kind else {
        return None;
    };
    let [name] = path.as_slice() else {
        return None;
    };
    bindings.iter().position(|(binding, _)| *binding == name)
}

fn scalar_hint<'a>(expr: &ast::Expr, bindings: &[(&str, &'a Type)]) -> Option<&'a Type> {
    match expr.kind {
        E::Bool(_) => Some(&Type::Bool),
        E::Char(_) => Some(&Type::Char),
        _ => scalar_local(expr, bindings).map(|index| bindings[index].1),
    }
}

fn scalar_atom(expr: &ast::Expr, bindings: &[(&str, &Type)], expected: &Type) -> Option<Expr> {
    let kind = match (&expr.kind, expected) {
        (E::Bool(value), Type::Bool) => K::Bool(*value),
        (E::Char(value), Type::Char) => K::Char(*value),
        (E::Int(value), Type::Int(ty)) if *value <= ty.limits().1 as u128 => K::Int(*value),
        (E::Unary(ast::UnOp::Neg, inner), Type::Int(ty)) if ty.signed => {
            let E::Int(value) = inner.kind else {
                return None;
            };
            if value > ty.limits().0.unsigned_abs() {
                return None;
            }
            K::Neg(Box::new(ex(K::Int(value), expected.clone(), inner.span)))
        }
        (E::Path(_), _) => {
            let index = scalar_local(expr, bindings)?;
            if bindings[index].1 != expected {
                return None;
            }
            K::Local(index + 1)
        }
        _ => return None,
    };
    Some(ex(kind, expected.clone(), expr.span))
}

fn scalar(ty: &ast::Type) -> Option<Type> {
    match &ty.kind {
        T::Unit => Some(Type::Unit),
        T::Named(path) => match path.as_slice() {
            [name] => match name.as_str() {
                "bool" => Some(Type::Bool),
                "char" => Some(Type::Char),
                _ => integer_type(name).map(Type::Int),
            },
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn descriptor_collection(ty: &Type) -> bool {
    matches!(ty, Type::Inline(item, _) | Type::Slice(item) if matches!(item.as_ref(), Type::TraitRef(_)))
}

pub(super) fn unsupported_position(
    ty: &Type,
    position: &str,
    span: Span,
    errors: &mut Vec<Diagnostic>,
) -> bool {
    if !ty.contains_trait_handle() {
        return false;
    }
    errors.push(Diagnostic::error(
        "HUE-T047",
        format!("Trait values cannot be used {position} yet"),
        span,
    ));
    true
}

impl Lower<'_> {
    pub(super) fn pack_trait_reference(
        &mut self,
        reference: Expr,
        object: &Arc<TraitObject>,
    ) -> Expr {
        let span = reference.span;
        let Type::Ptr {
            mutable: false,
            inner,
        } = &reference.ty
        else {
            self.error(
                "HUE-T047",
                "Borrow a concrete value with `&` before forming a trait reference",
                span,
            );
            return error_expr(span);
        };
        if !inner.is_copy()
            || !matches!(
                inner.as_ref(),
                Type::Record(_) | Type::Int(_) | Type::Bool | Type::Char
            )
        {
            self.error(
                "HUE-T047",
                "Trait references require a sized, Copy concrete receiver",
                span,
            );
            return error_expr(span);
        }
        if self.proof_depth != 0 || self.staged_block {
            self.error(
                "HUE-T047",
                "Trait references require a runtime expression",
                span,
            );
            return error_expr(span);
        }
        let Some(methods) = self.capture_trait_methods(&reference.ty, inner, object, span) else {
            return error_expr(span);
        };
        ex(
            K::PackTraitRef {
                reference: Box::new(reference),
                methods,
            },
            Type::TraitRef(Arc::clone(object)),
            span,
        )
    }

    pub(super) fn pack_trait_owner(&mut self, owner: Expr, object: &Arc<TraitObject>) -> Expr {
        let span = owner.span;
        let Type::Owner(payload) = &owner.ty else {
            self.error(
                "HUE-T047",
                "Trait ownership requires a concrete heap owner",
                span,
            );
            return error_expr(span);
        };
        if !payload.heap_payload()
            || !matches!(
                payload.as_ref(),
                Type::Record(_) | Type::Int(_) | Type::Bool | Type::Char
            )
            || self.proof_depth != 0
            || self.staged_block
        {
            self.error(
                "HUE-T047",
                "Trait ownership requires a runtime heap owner with a supported, self-contained payload",
                span,
            );
            return error_expr(span);
        }
        let reference_ty = Type::Ptr {
            mutable: false,
            inner: payload.clone(),
        };
        let Some(methods) = self.capture_trait_methods(&reference_ty, payload, object, span) else {
            return error_expr(span);
        };
        ex(
            K::PackTraitOwner {
                owner: Box::new(owner),
                methods,
            },
            Type::TraitOwner(Arc::clone(object)),
            span,
        )
    }

    pub(super) fn pack_trait_inline(&mut self, value: Expr, object: &Arc<TraitObject>) -> Expr {
        let span = value.span;
        if self.proof_depth != 0 || self.staged_block || !value.ty.inline_trait_payload() {
            self.error(
                "HUE-T047",
                "Inline trait values require a runtime Copy payload of at most 16 bytes and 16-byte alignment; use a heap owner for larger payloads",
                span,
            );
            return error_expr(span);
        }
        let reference_ty = Type::Ptr {
            mutable: false,
            inner: Box::new(value.ty.clone()),
        };
        let Some(methods) = self.capture_trait_methods(&reference_ty, &value.ty, object, span)
        else {
            return error_expr(span);
        };
        ex(
            K::PackTraitInline {
                value: Box::new(value),
                methods,
            },
            Type::TraitInline(Arc::clone(object)),
            span,
        )
    }

    pub(super) fn borrow_trait_inline(&mut self, value: Expr, span: Span) -> Expr {
        let Type::TraitInline(object) = &value.ty else {
            unreachable!("borrow of a typed inline trait value");
        };
        if !super::addressable(&value) || self.proof_depth != 0 || self.staged_block {
            self.error(
                "HUE-T047",
                "Borrow a stored inline trait value in runtime code",
                span,
            );
            return error_expr(span);
        }
        let ty = Type::TraitRef(Arc::clone(object));
        ex(K::BorrowTraitInline(Box::new(value)), ty, span)
    }

    fn capture_trait_methods(
        &mut self,
        reference_ty: &Type,
        payload: &Type,
        object: &TraitObject,
        span: Span,
    ) -> Option<Vec<usize>> {
        let receiver = named_receiver_key(payload)
            .expect("checked concrete receiver")
            .into_owned();
        let module = self.project.functions[self.id].module;
        let mut methods = Vec::with_capacity(object.methods.len());
        for method in &object.methods {
            let id = match self.project.lookup_existential_method(
                module,
                object.id,
                &receiver,
                &method.name,
            ) {
                Ok(id) => id,
                Err(error) => {
                    self.errors.push(self.project.trait_error(error, span));
                    return None;
                }
            };
            let signature = &self.signatures[id];
            let exact = signature.params.split_first().is_some_and(|(first, args)| {
                first.ty == *reference_ty && args.iter().map(|p| &p.ty).eq(&method.params)
            });
            if !exact
                || signature.ret != method.ret
                || signature.foreign.is_some()
                || signature.allocation != AllocationEffect::Free
            {
                self.error(
                    "HUE-T047",
                    "Implementation does not have the required trait reference calling convention",
                    span,
                );
                return None;
            }
            self.scoped_callees.push((
                CallPath::Existential {
                    trait_id: object.id,
                    receiver: receiver.clone(),
                    method: method.name.clone(),
                },
                id,
            ));
            methods.push(id);
        }
        Some(methods)
    }

    pub(super) fn call_trait_reference(
        &mut self,
        receiver: Expr,
        name: &str,
        args: &[ast::Expr],
        marker: AllocationEffect,
        span: Span,
    ) -> Expr {
        let Type::TraitRef(object) = &receiver.ty else {
            unreachable!("trait reference call")
        };
        if self.proof_depth != 0 || self.staged_block {
            self.error(
                "HUE-T047",
                "Existential dispatch requires a runtime expression",
                span,
            );
            return error_expr(span);
        }
        let Some((slot, method)) = object
            .methods
            .iter()
            .enumerate()
            .find(|(_, method)| method.name == name)
        else {
            self.error(
                "HUE-T047",
                format!("Trait '{}' has no executable method '{name}'", object.name),
                span,
            );
            return error_expr(span);
        };
        if let Some(reason) =
            self.project
                .trait_method_denial(self.proof_scope_module(), object.id, name)
        {
            self.error("HUE-T002", format!("method '{name}' {reason}"), span);
            return error_expr(span);
        }
        self.check_call_marker(marker, AllocationEffect::Free, span, None);
        if args.len() != method.params.len() {
            self.error(
                "HUE-T008",
                format!("{name} needs {} argument(s)", method.params.len()),
                span,
            );
            return error_expr(span);
        }
        let args = args
            .iter()
            .zip(&method.params)
            .map(|(expr, expected)| self.expression(expr, Some(expected)))
            .collect();
        let result = method.ret.clone();
        ex(
            K::CallTrait {
                receiver: Box::new(receiver),
                slot,
                args,
            },
            result,
            span,
        )
    }
}
