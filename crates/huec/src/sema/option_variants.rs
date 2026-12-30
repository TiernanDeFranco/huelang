use super::*;
use crate::syntax::Visibility;

const OPTION_PARENT: &str = "<builtin Option>";

fn variant_tag(path: &[String]) -> Option<bool> {
    match path {
        [option, variant] if option == "Option" && variant == "Some" => Some(true),
        [option, variant] if option == "Option" && variant == "None" => Some(false),
        _ => None,
    }
}

fn exact_variant(ty: &Type) -> Option<(&Type, bool)> {
    let Type::Record(record) = ty else {
        return None;
    };
    let (parent, tag) = record.enum_variant.as_ref()?;
    let [payload] = record.type_args.as_slice() else {
        return None;
    };
    (parent == OPTION_PARENT).then_some((payload, *tag != 0))
}

pub(super) fn option_option_type(ty: &Type) -> Option<Type> {
    let (payload, _) = exact_variant(ty)?;
    Some(Type::Option(Box::new(payload.clone())))
}

pub(super) fn exact_option_tag(ty: &Type) -> Option<usize> {
    exact_variant(ty).map(|(_, present)| usize::from(present))
}

pub(super) fn is_option_none_syntax(expr: &ast::Expr) -> bool {
    matches!(&expr.kind, E::None)
        || matches!(&expr.kind, E::Path(path) if variant_tag(path) == Some(false))
}

pub(super) fn option_variant_type(
    path: &[String],
    payload: Type,
    span: Span,
    errors: &mut Vec<Diagnostic>,
) -> Option<Type> {
    let present = variant_tag(path)?;
    if payload == Type::Error {
        return Some(Type::Error);
    }
    if !enum_copy_payload(&payload) || adts::uninhabited_product(&payload) {
        errors.push(Diagnostic::error(
            "HUE-T016",
            "An exact Option variant currently requires an inhabitable, self-contained Copy payload",
            span,
        ));
        return Some(Type::Error);
    }
    let fields = if present {
        vec![ir::RecordField {
            forward: false,
            name: "0".into(),
            visibility: Visibility::Export,
            ty: payload.clone(),
        }]
    } else {
        // Keeping the absent option in an inaccessible field makes narrowing
        // and widening evaluate their operand once, including effectful calls.
        vec![ir::RecordField {
            forward: false,
            name: "<absent option>".into(),
            visibility: Visibility::Private,
            ty: Type::Option(Box::new(payload.clone())),
        }]
    };
    Some(Type::Record(Arc::new(ir::Record::new(
        ir::RecordDefinition {
            module: usize::MAX,
            name: path.join("::"),
            invariants: Vec::new(),
            prefix: None,
            private_layout: crate::layout::record(&fields, 1),
            c_layout: None,
            minimum_align: None,
            unit_enum: false,
            enum_payloads: None,
            enum_variant: Some((OPTION_PARENT.into(), usize::from(present))),
            type_args: vec![payload],
            tuple: false,
            scheduled_task: false,
            cost: record_cost(&fields[0].ty),
            fields,
        },
    ))))
}

pub(super) fn coerce_option_variant(value: &Expr, expected: &Type) -> Option<Expr> {
    let span = value.span;
    if let Type::Option(payload) = expected
        && let Some((actual, present)) = exact_variant(&value.ty)
        && actual == payload.as_ref()
    {
        let value = ex(
            K::Field(Box::new(value.clone()), 0),
            if present {
                actual.clone()
            } else {
                expected.clone()
            },
            span,
        );
        return Some(if present {
            ex(K::Some(Box::new(value)), expected.clone(), span)
        } else {
            value
        });
    }
    if let Type::Option(payload) = &value.ty
        && let Some((target, present)) = exact_variant(expected)
        && target == payload.as_ref()
    {
        let field = if present {
            ex(K::Inner(Box::new(value.clone())), target.clone(), span)
        } else {
            value.clone()
        };
        return Some(ex(K::Record(vec![(0, field)]), expected.clone(), span));
    }
    None
}

pub(super) fn normalize_option_patterns(arms: &[ast::MatchArm]) -> Option<Vec<ast::MatchArm>> {
    let qualified = |pattern: &ast::MatchPattern| match pattern {
        ast::MatchPattern::Variant { path, .. } => variant_tag(path),
        _ => None,
    };
    arms.iter()
        .any(|arm| qualified(&arm.pattern).is_some())
        .then(|| {
            arms.iter()
                .cloned()
                .map(|mut arm| {
                    use ast::{MatchPattern, PayloadPattern, VariantPattern};
                    arm.pattern = match &arm.pattern {
                        MatchPattern::Variant {
                            path,
                            payload: VariantPattern::Unit,
                        } if variant_tag(path) == Some(false) => MatchPattern::None,
                        MatchPattern::Variant {
                            path,
                            payload: VariantPattern::Tuple(payloads),
                        } if variant_tag(path) == Some(true) => match payloads.as_slice() {
                            [PayloadPattern::Bind(name)] => MatchPattern::Some(name.clone()),
                            [PayloadPattern::Wildcard] => MatchPattern::Some("_".into()),
                            _ => arm.pattern,
                        },
                        _ => arm.pattern,
                    };
                    arm
                })
                .collect()
        })
}

impl Lower<'_> {
    pub(super) fn option_none(&mut self, expected: Option<&Type>, span: Span) -> Expr {
        match expected {
            Some(Type::Error) => error_expr(span),
            Some(ty @ Type::Option(_)) => ex(K::None, ty.clone(), span),
            Some(ty) if let Some(parent) = option_option_type(ty) => {
                let none = ex(K::None, parent, span);
                if exact_variant(ty).is_some_and(|(_, present)| !present) {
                    ex(K::Record(vec![(0, none)]), ty.clone(), span)
                } else {
                    none
                }
            }
            _ => {
                self.error("HUE-T003", "None needs an expected Option<T> type", span);
                error_expr(span)
            }
        }
    }

    pub(super) fn option_some(
        &mut self,
        args: &[ast::Expr],
        marker: AllocationEffect,
        expected: Option<&Type>,
        span: Span,
    ) -> Expr {
        self.check_call_marker(marker, AllocationEffect::Free, span, None);
        let [argument] = args else {
            self.error("HUE-T008", "Option::Some takes one argument", span);
            return error_expr(span);
        };
        let payload = match expected {
            Some(Type::Option(payload)) => Some(payload.as_ref()),
            Some(ty) => exact_variant(ty).map(|(payload, _)| payload),
            None => None,
        };
        let value = self.expression(argument, payload);
        if value.ty == Type::Error {
            return value;
        }
        if let Some(ty) = expected
            && exact_variant(ty).is_some_and(|(payload, present)| present && *payload == value.ty)
        {
            return ex(K::Record(vec![(0, value)]), ty.clone(), span);
        }
        let parent = Type::Option(Box::new(value.ty.clone()));
        ex(K::Some(Box::new(value)), parent, span)
    }

    pub(super) fn option_variant_test(
        &mut self,
        subject: &ast::Expr,
        path: &[String],
        span: Span,
    ) -> Option<Expr> {
        let present = variant_tag(path)?;
        let value = self.expression(subject, None);
        let value = match &value.ty {
            Type::Error => return Some(value),
            Type::Option(_) => value,
            _ => {
                let Some(parent) = option_option_type(&value.ty) else {
                    self.error(
                        "HUE-T016",
                        "An Option variant test needs an Option value",
                        span,
                    );
                    return Some(error_expr(span));
                };
                self.coerce(value, &parent)
            }
        };
        let absent = ex(K::None, value.ty.clone(), span);
        Some(ex(
            K::Binary(
                if present { BinOp::Ne } else { BinOp::Eq },
                Box::new(value),
                Box::new(absent),
            ),
            Type::Bool,
            span,
        ))
    }

    pub(super) fn exact_option_inner(
        &mut self,
        value: &Expr,
        name: &str,
        args: &[ast::Expr],
        marker: AllocationEffect,
        span: Span,
    ) -> Option<Expr> {
        if name != "inner" {
            return None;
        }
        let value = match &value.ty {
            Type::Ptr { inner, .. } if exact_variant(inner).is_some() => ex(
                K::Deref(Box::new(value.clone())),
                inner.as_ref().clone(),
                value.span,
            ),
            _ => value.clone(),
        };
        let (payload, present) = exact_variant(&value.ty)?;
        if !present {
            self.error(
                "HUE-T007",
                "Option<T>::None has no payload to extract",
                span,
            );
            return Some(error_expr(span));
        }
        self.check_call_marker(marker, AllocationEffect::Free, span, None);
        if !args.is_empty() {
            self.error("HUE-T008", "inner takes no arguments", span);
            return Some(error_expr(span));
        }
        let result = payload.clone();
        Some(ex(K::Field(Box::new(value), 0), result, span))
    }
}
