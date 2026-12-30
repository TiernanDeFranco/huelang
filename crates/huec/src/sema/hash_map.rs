use super::{CAbi, Lower, StandardItem, TypeDependency, ast, error_expr, ex, type_of};
use crate::{
    diag::{Diagnostic, Span},
    ir::{Expr, ExprKind as E, HashMapOp, Type},
    syntax::AllocationEffect,
};

pub(super) fn value_type(
    args: &[ast::Type],
    span: Span,
    abi: CAbi,
    lookup: &mut impl FnMut(&[String], &mut Vec<Diagnostic>) -> Option<TypeDependency>,
    errors: &mut Vec<Diagnostic>,
) -> Type {
    let [item] = args else {
        errors.push(Diagnostic::error(
            "HUE-T015",
            "HashMap takes one value type",
            span,
        ));
        return Type::Error;
    };
    let item = type_of(item, errors, false, abi, lookup);
    let scalar = matches!(
        item,
        Type::Bool | Type::Char | Type::Int(_) | Type::CFloat(_)
    ) || matches!(&item, Type::Record(record) if record.unit_enum && record.type_args.is_empty());
    let compact_copy = scalar && crate::layout::value(&item).is_some_and(|layout| layout.size <= 8);
    let owner = item == Type::OwnedString || item.boxed_payload().is_some_and(Type::is_copy);
    if !compact_copy && !owner {
        if item != Type::Error {
            errors.push(Diagnostic::error(
                "HUE-T015",
                "HashMap requires a compact scalar or unit enum, @String, or a boxed Copy value",
                span,
            ));
        }
        return Type::Error;
    }
    Type::HashMap(Box::new(item))
}

impl Lower<'_> {
    pub(super) fn hash_map_new(
        &mut self,
        family: &[String],
        args: &[ast::Expr],
        marker: AllocationEffect,
        expected: Option<&Type>,
        span: Span,
        set: bool,
    ) -> Expr {
        self.type_refs.insert(
            family.to_vec(),
            TypeDependency::Standard(if set { StandardItem::HashSet } else { StandardItem::HashMap }),
        );
        self.check_call_marker(marker, AllocationEffect::Free, span, None);
        if !args.is_empty() {
            self.error("HUE-T008", "HashMap::new takes no arguments", span);
            return error_expr(span);
        }
        if set {
            return ex(E::HashMap(HashMapOp::New, Vec::new()), Type::HashMap(Box::new(Type::Unit)), span);
        }
        if let Some(ty @ Type::HashMap(item)) = expected
            && **item != Type::Unit
        {
            return ex(E::HashMap(HashMapOp::New, Vec::new()), ty.clone(), span);
        }
        if expected != Some(&Type::Error) {
            self.error(
                "HUE-T015",
                "give HashMap::new a type such as HashMap<i32>",
                span,
            );
        }
        error_expr(span)
    }

    pub(super) fn hash_map_method(
        &mut self,
        receiver: Expr,
        name: &str,
        args: &[ast::Expr],
        marker: AllocationEffect,
        span: Span,
    ) -> Expr {
        let Type::HashMap(item) = &receiver.ty else {
            unreachable!()
        };
        let set = **item == Type::Unit;
        let (operation, result, effect) = match (name, args) {
            ("len", []) => (HashMapOp::Len, Type::USIZE, AllocationEffect::Free),
            ("contains_key" | "contains", [_]) if set => (HashMapOp::ContainsKey, Type::Bool, AllocationEffect::Free),
            ("contains_key", [_]) => (HashMapOp::ContainsKey, Type::Bool, AllocationEffect::Free),
            ("get", [_]) if !set => {
                let value = match item.as_ref() {
                    Type::OwnedString => Type::String,
                    Type::Owner(payload) => payload.as_ref().clone(),
                    copy => copy.clone(),
                };
                (
                    HashMapOp::Get,
                    Type::Option(Box::new(value)),
                    AllocationEffect::Free,
                )
            }
            ("remove", [_]) => (
                HashMapOp::Remove,
                Type::Option(if set {Box::new(Type::Bool)}else{item.clone()}),
                AllocationEffect::Free,
            ),
            ("try_insert", [_]) if set => (HashMapOp::Insert, Type::Bool, AllocationEffect::MayAllocate),
            ("try_insert", [_, _]) if !set => {
                (HashMapOp::Insert, Type::Bool, AllocationEffect::MayAllocate)
            }
            _ => {
                self.error(
                    "HUE-T007",
                    format!("no HashMap method '{name}' with {} argument(s)", args.len()),
                    span,
                );
                return error_expr(span);
            }
        };
        self.check_call_marker(marker, effect, span, None);
        let mutable = matches!(operation, HashMapOp::Remove | HashMapOp::Insert);
        if self.staged_block
            || self.proof_depth != 0
            || !receiver.local_field_path()
            || (mutable && !self.writable(&receiver))
        {
            self.error(
                "HUE-T005",
                "HashMap methods require a local place (mutable for writes) in executable code",
                span,
            );
            return error_expr(span);
        }
        let mut operands = Vec::with_capacity(args.len() + 1);
        if let Some(key) = args.first() {
            operands.push(self.expression(key, Some(&Type::String)));
        }
        if let Some(value) = args.get(1) {
            operands.push(self.expression(value, Some(item)));
        } else if set && operation == HashMapOp::Insert {
            // The opaque set marker has no exposed mapped value. Internally
            // the existing verified table stores one true Boolean payload.
            operands.push(ex(E::Bool(true),Type::Bool,span));
        }
        operands.insert(0, receiver);
        let value=ex(E::HashMap(operation, operands), result.clone(), span);
        if set && operation==HashMapOp::Remove {
            return ex(E::Binary(crate::syntax::BinOp::Ne,Box::new(value),Box::new(ex(E::None,result,span))),Type::Bool,span);
        }
        value
    }
}
