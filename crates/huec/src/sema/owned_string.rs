use super::{AllocationEffect, Expr, K, Lower, Span, Type, ast, error_expr, ex};
use crate::ir::{Int, OwnedStringOp as Op};

/// A string inside a typed, live owning record or checked reference is a
/// stable place just like a local field. This is only a shape restriction:
/// the verifier still proves backing identity, bounds and access lifetime.
fn stable_string_place(expr: &Expr) -> bool {
    match &expr.kind {
        K::Local(_) => true,
        K::Field(base, _) => stable_string_place(base),
        K::Deref(base) => {
            (base.ty.boxed_payload().is_some() || matches!(base.ty, Type::Ptr { .. }))
                && stable_string_place(base)
        }
        _ => false,
    }
}
impl Lower<'_> {
    pub(super) fn owned_string_constructor(
        &mut self,
        name: &str,
        args: &[ast::Expr],
        marker: AllocationEffect,
        span: Span,
    ) -> Expr {
        let (op, input) = match name {
            "new" => (Op::New, None),
            "with_capacity" => (Op::WithCapacity, Some(Type::USIZE)),
            "from" => (Op::FromString, Some(Type::String)),
            "from_bytes" => (
                Op::FromBytes,
                Some(Type::Ptr {
                    mutable: false,
                    inner: Box::new(Type::Slice(Box::new(Type::Int(Int {
                        signed: false,
                        bits: 8,
                    })))),
                }),
            ),
            _ => {
                self.error(
                    "HUE-T002",
                    format!("unknown String constructor '{name}'"),
                    span,
                );
                return error_expr(span);
            }
        };
        let (operands, result, effect) = match (input, args) {
            (None, []) => (Vec::new(), Type::OwnedString, AllocationEffect::Free),
            (Some(input), [argument]) => (
                vec![self.expression(argument, Some(&input))],
                Type::Option(Box::new(Type::OwnedString)),
                AllocationEffect::MayAllocate,
            ),
            (_, _) => {
                self.error(
                    "HUE-T008",
                    format!("incorrect argument count for String::{name}"),
                    span,
                );
                return error_expr(span);
            }
        };
        self.check_call_marker(marker, effect, span, None);
        if self.staged_block || self.proof_depth != 0 {
            self.error(
                "HUE-T012",
                "String construction is a runtime operation",
                span,
            );
            return error_expr(span);
        }
        ex(K::OwnedString(op, operands), result, span)
    }

    pub(super) fn owned_string_method(
        &mut self,
        receiver: Expr,
        name: &str,
        args: &[ast::Expr],
        marker: AllocationEffect,
        span: Span,
    ) -> Expr {
        let (op, result) = match (name, args) {
            ("len", []) => (Op::Len, Type::USIZE),
            ("capacity", []) => (Op::Capacity, Type::USIZE),
            ("as_string", []) => (Op::View, Type::String),
            ("try_append", _) => {
                self.error(
                    "HUE-T005",
                    "use try_append@ directly as a condition or bind its result before branching",
                    span,
                );
                return error_expr(span);
            }
            _ => {
                self.error("HUE-T016", format!("unknown @String method '{name}'"), span);
                return error_expr(span);
            }
        };
        let shared_variant_field = matches!(&receiver.kind, K::Field(base, _) if matches!(&base.kind, K::Deref(pointer) if matches!(&pointer.ty, Type::Ptr { mutable: false, inner } if matches!(inner.as_ref(), Type::Record(record) if record.enum_variant.is_some()))));
        if !stable_string_place(&receiver) && !shared_variant_field {
            self.error(
                "HUE-T005",
                "bind the @String owner before borrowing it",
                receiver.span,
            );
            return error_expr(span);
        }
        self.check_call_marker(marker, AllocationEffect::Free, span, None);
        ex(K::OwnedString(op, vec![receiver]), result, span)
    }

    pub(super) fn owned_string_append(
        &mut self,
        receiver: Expr,
        args: &[ast::Expr],
        marker: AllocationEffect,
        span: Span,
    ) -> Expr {
        self.check_call_marker(marker, AllocationEffect::MayAllocate, span, None);
        if self.staged_block || self.proof_depth != 0 {
            self.error("HUE-T012", "try_append@ is a runtime operation", span);
            return error_expr(span);
        }
        if !stable_string_place(&receiver) || !self.writable(&receiver) {
            self.error(
                "HUE-T005",
                "try_append requires a mutable @String local or field",
                receiver.span,
            );
            return error_expr(span);
        }
        let [suffix] = args else {
            self.error("HUE-T008", "try_append takes one UTF-8 string", span);
            return error_expr(span);
        };
        let suffix = self.expression(suffix, Some(&Type::String));
        ex(
            K::OwnedString(Op::Append, vec![receiver, suffix]),
            Type::Bool,
            span,
        )
    }
}
