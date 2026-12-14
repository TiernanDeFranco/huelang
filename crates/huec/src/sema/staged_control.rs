use super::{BinOp, E, K, Lower, Type, UnOp, ast, ir};
use std::sync::Arc;

pub(super) const MAX_EXPANSION: usize = 1024;

#[derive(Clone, Copy)]
enum Scalar {
    Int(i128),
    Bool(bool),
}

impl Lower<'_> {
    pub(super) fn staged_condition(&mut self, condition: &ast::Expr) -> Option<bool> {
        match self.stage_scalar(condition) {
            Some(Scalar::Bool(value)) => Some(value),
            _ => {
                self.error(
                    "HUE-C002",
                    "#if needs a Boolean known at compile time; use ordinary if for runtime values",
                    condition.span,
                );
                None
            }
        }
    }

    pub(super) fn staged_range(
        &mut self,
        name: &str,
        start: &ast::Expr,
        end: &ast::Expr,
        body: &ast::Block,
    ) {
        let (Some(start), Some(end)) = (self.stage_range_bound(start), self.stage_range_bound(end))
        else {
            return;
        };
        for index in start..end {
            if self.expansion_budget == 0 {
                self.error(
                    "HUE-C002",
                    "compile-time range expansion exceeds 1024 iterations in this function",
                    body.span,
                );
                return;
            }
            self.expansion_budget -= 1;
            self.enter();
            self.scopes
                .last_mut()
                .unwrap()
                .stage_indices
                .insert(name.into(), index);
            if self.current.is_some() {
                self.body(body);
            } else {
                self.in_unreachable(|cx| cx.body(body));
            }
            self.leave(body.span);
        }
    }

    fn stage_range_bound(&mut self, expr: &ast::Expr) -> Option<u64> {
        if let Some(Scalar::Int(value)) = self.stage_scalar(expr)
            && let Ok(value) = u64::try_from(value)
        {
            return Some(value);
        }
        self.error("HUE-C002", "#for needs nonnegative integer bounds known at compile time; use ordinary for for runtime ranges", expr.span);
        None
    }

    pub(super) fn stage_index(&self, path: &[String]) -> Option<u64> {
        let [name] = path else { return None };
        if !self.proof_frames.is_empty()
            || self
                .proof_binders
                .iter()
                .any(|(binder, _, _)| binder == name)
        {
            return None;
        }
        for scope in self.scopes.iter().rev() {
            if scope.names.contains_key(name) {
                return None;
            }
            if let Some(index) = scope.stage_indices.get(name) {
                return Some(*index);
            }
        }
        None
    }

    fn stage_scalar(&mut self, expr: &ast::Expr) -> Option<Scalar> {
        use Scalar::{Bool, Int};
        match &expr.kind {
            E::Int(value) => Some(Int(i128::try_from(*value).ok()?)),
            E::Bool(value) => Some(Bool(*value)),
            E::Layout(query, ty) => match self.layout_query(query, ty, expr.span).kind {
                K::Int(value) => Some(Int(i128::try_from(value).ok()?)),
                K::Error => None,
                _ => unreachable!("layout query returns a constant"),
            },
            E::Path(path) => {
                if let Some(value) = self.stage_index(path) {
                    return Some(Int(i128::from(value)));
                }
                if self.path_local(path).is_some() {
                    return None;
                }
                let id = self.static_id(path)?;
                let definition = self.project.typed_statics.get()?.get(id)?.as_ref()?;
                if !definition.constant {
                    return None;
                }
                self.static_refs.insert(
                    (self.proof_scope_module(), path.clone()),
                    Arc::clone(definition),
                );
                match definition.initial {
                    ir::ScalarStatic::Int(value) => Some(Int(value)),
                    ir::ScalarStatic::Bool(value) => Some(Bool(value)),
                    _ => None,
                }
            }
            E::Method(receiver, name, args, ast::AllocationEffect::Free)
                if name == "len" && args.is_empty() =>
            {
                let E::Path(path) = &receiver.kind else {
                    return None;
                };
                if self.stage_index(path).is_some() {
                    return None;
                }
                let ty = &self.locals.get(self.path_local(path)?)?.ty;
                let ty = match ty {
                    Type::Ptr { inner, .. } => inner.as_ref(),
                    ty => ty,
                };
                match ty {
                    Type::Inline(_, len) => Some(Int(i128::try_from(*len).ok()?)),
                    _ => None,
                }
            }
            E::Unary(UnOp::Neg, inner) => match self.stage_scalar(inner)? {
                Int(n) => Some(Int(n.checked_neg()?)),
                Bool(_) => None,
            },
            E::Unary(UnOp::Not, inner) => match self.stage_scalar(inner)? {
                Bool(b) => Some(Bool(!b)),
                Int(_) => None,
            },
            E::Binary(op, a, b) => {
                let a = self.stage_scalar(a)?;
                match (op, a) {
                    (BinOp::And, Bool(false)) => return Some(Bool(false)),
                    (BinOp::Or, Bool(true)) => return Some(Bool(true)),
                    _ => {}
                }
                match (op, a, self.stage_scalar(b)?) {
                    (BinOp::And | BinOp::Or, Bool(_), Bool(b)) => Some(Bool(b)),
                    (BinOp::Eq, Bool(a), Bool(b)) => Some(Bool(a == b)),
                    (BinOp::Ne, Bool(a), Bool(b)) => Some(Bool(a != b)),
                    (BinOp::Eq, Int(a), Int(b)) => Some(Bool(a == b)),
                    (BinOp::Ne, Int(a), Int(b)) => Some(Bool(a != b)),
                    (BinOp::Lt, Int(a), Int(b)) => Some(Bool(a < b)),
                    (BinOp::Le, Int(a), Int(b)) => Some(Bool(a <= b)),
                    (BinOp::Gt, Int(a), Int(b)) => Some(Bool(a > b)),
                    (BinOp::Ge, Int(a), Int(b)) => Some(Bool(a >= b)),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}
