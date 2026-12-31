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

    /// Nested runtime expression selection must not create a new scope,
    /// hoisted evaluation, or CFG edge. A selected statement-free tail is
    /// lowered by the ordinary expression checker in the original context.
    pub(super) fn selected_expression_tail<'a>(
        &mut self, e: &'a ast::Expr,
    ) -> Option<&'a ast::Expr> {
        let E::If { staged: true, condition, then_block, else_expr } = &e.kind else {
            unreachable!("selected_expression_tail requires staged if");
        };
        let Some(other) = else_expr else {
            self.error("HUE-T004", "#if expressions used as values need a #else branch", e.span);
            return None;
        };
        let block = if self.staged_condition(condition)? {
            then_block
        } else {
            match &other.kind {
                E::Block(block) => block,
                E::If { staged: true, .. } => return self.selected_expression_tail(other),
                _ => {
                    self.error("HUE-T013", "expected a block or #if after #else", other.span);
                    return None;
                }
            }
        };
        if !block.stmts.is_empty() {
            self.error("HUE-T013", "a nested #if value needs a statement-free selected branch; use a binding initializer or return value for statements", block.span);
            return None;
        }
        let Some(tail) = block.tail.as_deref() else {
            self.error("HUE-T004", "a nested #if value needs a tail expression in its selected branch", block.span);
            return None;
        };
        Some(tail)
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
            if !self.spend_stage_iteration(body.span) {
                return;
            }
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
            if scope.names.find(&self.locals, name).is_some()
                || scope.stage_fields.contains_key(name)
            {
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
                K::Bool(value) => Some(Bool(value)),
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
                if matches!(name.as_str(), "index" | "is_copy" | "needs_drop") && args.is_empty() =>
            {
                let E::Path(path) = &receiver.kind else { return None };
                let field = self.stage_field(path)?;
                match name.as_str() {
                    "index" => Some(Int(field.index as i128)),
                    "is_copy" => Some(Bool(field.ty.is_copy())),
                    "needs_drop" => Some(Bool(field.ty.needs_drop())),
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
                if matches!(op, BinOp::Eq | BinOp::Ne)
                    && let Some(equal) = self.stage_type_comparison(a, b)
                {
                    return Some(Bool(if *op == BinOp::Eq { equal } else { !equal }));
                }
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

#[derive(Clone)]
pub(super) struct Field {
    owner: Type,
    name: String,
    index: usize,
    ty: Type,
}

impl Lower<'_> {
    pub(super) fn staged_fields(&mut self, binder: &str, source: &ast::Expr, body: &ast::Block) {
        let E::FieldsOf(ty) = &source.kind else {
            unreachable!("reflected loop source")
        };
        let owner = self.type_in_body(ty, self.proof_scope_module());
        let Some(record) = self.reflected_record(&owner, source.span) else {
            return;
        };
        for (index, field) in record.fields.iter().enumerate() {
            if !self.spend_stage_iteration(body.span) {
                return;
            }
            let field = Field {
                owner: owner.clone(),
                name: field.name.clone(),
                index,
                ty: field.ty.clone(),
            };
            self.enter();
            self.scopes
                .last_mut()
                .unwrap()
                .stage_fields
                .insert(binder.into(), field);
            if self.current.is_some() {
                self.body(body);
            } else {
                self.in_unreachable(|cx| cx.body(body));
            }
            self.leave(body.span);
        }
    }

    pub(super) fn reflected_record(
        &mut self,
        owner: &Type,
        span: super::Span,
    ) -> Option<Arc<ir::Record>> {
        let Type::Record(record) = owner else {
            if *owner != Type::Error {
                self.error("HUE-C002", "fields_of needs a concrete record type", span);
            }
            return None;
        };
        if record.tuple || record.enum_variant.is_some() || record.enum_payloads.is_some() {
            self.error(
                "HUE-C002",
                "fields_of currently supports named structs",
                span,
            );
            return None;
        }
        let scope = self.proof_scope_module();
        for field in &record.fields {
            let allowed = self.project.visible(scope, record.module, field.visibility);
            if !field.visibility.is_exported() {
                self.restricted_fields.insert((scope, record.module, field.visibility, allowed));
            }
            if !allowed {
                self.error(
                    "HUE-C002",
                    format!(
                        "fields_of cannot enumerate inaccessible field '{}'",
                        field.name
                    ),
                    span,
                );
                return None;
            }
        }
        Some(Arc::clone(record))
    }

    pub(super) fn stage_field(&self, path: &[String]) -> Option<&Field> {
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
            if scope.names.find(&self.locals, name).is_some()
                || scope.stage_indices.contains_key(name)
            {
                return None;
            }
            if let Some(field) = scope.stage_fields.get(name) {
                return Some(field);
            }
        }
        None
    }

    /// A field's type is a stage-only type operand, never a runtime value.
    /// Expose the reflected field's concrete type in type positions, e.g.
    /// Marker<field::Type>. This is scoped to the staged loop, including
    /// ordinary lexical shadowing; no runtime type descriptor is emitted.
    pub(super) fn staged_type_paths(&self)->std::collections::BTreeMap<String,Type>{
        self.scopes.iter().flat_map(|scope|scope.stage_fields.keys())
            .filter_map(|name|self.stage_field(std::slice::from_ref(name))
                .map(|field|(name.clone(),field.ty.clone())))
            .collect()
    }
    pub(super) fn staged_field_type(&self, expr: &ast::Expr) -> Option<Type> {
        let E::Method(receiver, name, args, ast::AllocationEffect::Free) = &expr.kind else {
            return None;
        };
        if name != "type_of" || !args.is_empty() {
            return None;
        }
        let E::Path(path) = &receiver.kind else {
            return None;
        };
        self.stage_field(path).map(|field| field.ty.clone())
    }

    pub(super) fn staged_projection(
        &mut self,
        field: Field,
        name: &str,
        args: &[ast::Expr],
        marker: ast::AllocationEffect,
        span: super::Span,
    ) -> super::Expr {
        if marker == ast::AllocationEffect::Free && args.is_empty() {
            if name == "type_of" {
                self.error("HUE-C002", "field.type_of() is a compile-time type operand; use #if field.type_of() == Type", span);
                return super::error_expr(span);
            }
            let value = match name {
                "name" => Some((K::Text(field.name.clone()), Type::String)),
                "index" => Some((K::Int(field.index as u128), Type::USIZE)),
                "is_copy" => Some((K::Bool(field.ty.is_copy()), Type::Bool)),
                "needs_drop" => Some((K::Bool(field.ty.needs_drop()), Type::Bool)),
                _ => None,
            };
            if let Some((kind, ty)) = value {
                return super::ex(kind, ty, span);
            }
        }
        let [base] = args else {
            self.error(
                "HUE-C002",
                "use field.get(record), field.name(), field.index(), field.is_copy(), or field.needs_drop()",
                span,
            );
            return super::error_expr(span);
        };
        if name != "get" || marker != ast::AllocationEffect::Free {
            self.error(
                "HUE-C002",
                "use field.get(record) to project a reflected field",
                span,
            );
            return super::error_expr(span);
        }
        let projection = self.field(base, &field.name, span, span);
        if let K::Field(base, _) = &projection.kind
            && base.ty != field.owner
        {
            self.error(
                "HUE-C002",
                format!(
                    "reflected field belongs to {}, not {}",
                    field.owner, base.ty
                ),
                span,
            );
            return super::error_expr(span);
        }
        projection
    }

    fn spend_stage_iteration(&mut self, span: super::Span) -> bool {
        if self.expansion_budget == 0 {
            self.error(
                "HUE-C002",
                "compile-time expansion exceeds 1024 iterations in this function",
                span,
            );
            return false;
        }
        self.expansion_budget -= 1;
        true
    }
}
