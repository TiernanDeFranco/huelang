use crate::{
    diag::Span,
    ir::{Expr, ExprKind as E, Function, InstrKind, Terminator, Type},
    syntax::BinOp,
};

/// Structural facts that follow from every syntactic return. A written
/// postcondition remains the stable API when present.
#[derive(Clone, Debug)]
pub(crate) struct InferredContract {
    pub expression: Expr,
    pub description: String,
}

pub(crate) fn infer(function: &Function) -> Option<InferredContract> {
    let ty = &function.signature.ret;
    if !function.signature.ensures.is_empty()
        || !matches!(ty, Type::Int(_) | Type::Bool | Type::Option(_))
    {
        return None;
    }
    let mut present_value = None;
    let mut absent = false;
    let mut present_blocks = Vec::new();
    let mut scalar = None;
    for (block, data) in function.blocks.iter().enumerate() {
        let Terminator::Return(value) = &data.end else {
            continue;
        };
        match (ty, literal(function, block, value, 0)?) {
            (Type::Option(_), Constant::None) => absent = true,
            (Type::Option(_), Constant::Some(value)) => {
                update_constant(&mut present_value, value)?;
                if present_blocks.len() == 16 {
                    return None;
                }
                present_blocks.push(block);
            }
            (Type::Int(_) | Type::Bool, Constant::Scalar(value)) => {
                update_constant(&mut scalar, value)?;
            }
            _ => return None,
        }
    }

    // Keep generated contracts independent of the body end offset.
    let origin = function.signature.span;
    let at = Span::new(origin.file, origin.start, origin.start);
    let result = expression(E::Local(usize::MAX), ty.clone(), at);
    if let Some(value) = scalar {
        return Some(InferredContract {
            expression: binary(BinOp::Eq, result, value.as_expr(at), at),
            description: format!("result == {}", value.display()),
        });
    }
    let Type::Option(inner) = ty else { return None };
    let none = || expression(E::None, ty.clone(), at);
    let is_absent = || binary(BinOp::Eq, result.clone(), none(), at);
    let value = match present_value {
        None if absent => {
            return Some(InferredContract {
                expression: is_absent(),
                description: "result == None".into(),
            });
        }
        Some(value) => value,
        None => return None,
    };

    let payload = expression(
        E::Inner(Box::new(result.clone())),
        inner.as_ref().clone(),
        at,
    );
    let bound = if matches!(
        value,
        Scalar::Int {
            ty: Type::USIZE,
            negative: false,
            ..
        }
    ) {
        common_guard(function, &present_blocks, &value)
    } else {
        None
    };
    let (payload_check, payload_text) = if let Some(id) = bound {
        let param = &function.signature.params[id];
        let base = expression(E::Local(id), param.ty.clone(), at);
        let len = expression(E::Len(Box::new(base)), Type::USIZE, at);
        (
            binary(BinOp::Lt, payload, len, at),
            format!("result.inner() < {}.len()", param.name),
        )
    } else {
        (
            binary(BinOp::Eq, payload, value.as_expr(at), at),
            format!("result.inner() == {}", value.display()),
        )
    };
    let expression = if absent {
        binary(BinOp::Or, is_absent(), payload_check, at)
    } else {
        binary(
            BinOp::And,
            binary(BinOp::Ne, result, none(), at),
            payload_check,
            at,
        )
    };
    let prefix = if absent {
        "result == None ||"
    } else {
        "result != None &&"
    };
    Some(InferredContract {
        expression,
        description: format!("{prefix} {payload_text}"),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Scalar {
    Int {
        magnitude: u128,
        negative: bool,
        ty: Type,
    },
    Bool(bool),
}

impl Scalar {
    fn as_expr(&self, span: Span) -> Expr {
        match self {
            Self::Bool(value) => expression(E::Bool(*value), Type::Bool, span),
            Self::Int {
                magnitude,
                negative,
                ty,
            } => {
                let int = expression(E::Int(*magnitude), ty.clone(), span);
                if *negative {
                    expression(E::Neg(Box::new(int)), ty.clone(), span)
                } else {
                    int
                }
            }
        }
    }

    fn display(&self) -> String {
        match self {
            Self::Bool(value) => value.to_string(),
            Self::Int {
                magnitude,
                negative,
                ..
            } => {
                if *negative {
                    format!("-{magnitude}")
                } else {
                    magnitude.to_string()
                }
            }
        }
    }
}

enum Constant {
    Scalar(Scalar),
    Some(Scalar),
    None,
}

fn literal(function: &Function, block: usize, value: &Expr, depth: u8) -> Option<Constant> {
    if depth >= 8 {
        return None;
    }
    match &value.kind {
        E::Local(id) if !function.locals.get(*id)?.mutable => function.blocks[block]
            .instructions
            .iter()
            .rev()
            .find_map(|instruction| {
                if let InstrKind::Live(local, initializer) = &instruction.kind
                    && local == id
                {
                    return initializer
                        .as_ref()
                        .map(|value| literal(function, block, value, depth + 1));
                }
                None
            })?,
        E::Some(value) => match literal(function, block, value, depth + 1)? {
            Constant::Scalar(value) => Some(Constant::Some(value)),
            _ => None,
        },
        E::Comptime(inner) => literal(function, block, inner, depth + 1),
        E::None => Some(Constant::None),
        _ => atom(value).map(Constant::Scalar),
    }
}

fn atom(expr: &Expr) -> Option<Scalar> {
    match &expr.kind {
        E::Int(magnitude) => Some(Scalar::Int {
            magnitude: *magnitude,
            negative: false,
            ty: expr.ty.clone(),
        }),
        E::Bool(value) => Some(Scalar::Bool(*value)),
        E::Neg(value) if let E::Int(magnitude) = value.kind => Some(Scalar::Int {
            magnitude,
            negative: magnitude != 0,
            ty: expr.ty.clone(),
        }),
        _ => None,
    }
}

fn update_constant(slot: &mut Option<Scalar>, value: Scalar) -> Option<()> {
    if let Some(previous) = slot {
        return (*previous == value).then_some(());
    }
    *slot = Some(value);
    Some(())
}

/// Each predecessor of a present return must establish the same bound.
/// This narrow pattern needs no dominator analysis.
fn common_guard(function: &Function, returns: &[usize], constant: &Scalar) -> Option<usize> {
    if returns.contains(&0) {
        return None;
    }
    let mut found_parameter = None;
    let mut seen = 0_u16;
    for block in &function.blocks {
        match &block.end {
            Terminator::Goto(target) if returns.contains(target) => return None,
            Terminator::Branch { condition, yes, no } => {
                for (truth, target) in [(true, yes), (false, no)] {
                    let Some(index) = returns.iter().position(|id| id == target) else {
                        continue;
                    };
                    seen |= 1 << index;
                    let parameter = guarded_parameter(function, condition, truth, constant)?;
                    if found_parameter.is_some_and(|previous| previous != parameter) {
                        return None;
                    }
                    found_parameter = Some(parameter);
                }
            }
            _ => {}
        }
    }
    if seen.count_ones() as usize == returns.len() {
        found_parameter
    } else {
        None
    }
}

fn guarded_parameter(
    function: &Function,
    condition: &Expr,
    truth: bool,
    constant: &Scalar,
) -> Option<usize> {
    let E::Binary(op, left, right) = &condition.kind else {
        return None;
    };
    let (index, len) = match (op, truth) {
        (BinOp::Lt, true) | (BinOp::Ge, false) => (left, right),
        (BinOp::Gt, true) | (BinOp::Le, false) => (right, left),
        _ => return None,
    };
    if atom(index).as_ref() != Some(constant) {
        return None;
    }
    let E::Len(array) = &len.kind else {
        return None;
    };
    let E::Local(id) = array.kind else {
        return None;
    };
    let param = function.signature.params.get(id)?;
    (!param.mutable && matches!(&param.ty, Type::Ptr { mutable: false, inner } if matches!(inner.as_ref(), Type::Slice(_)))).then_some(id)
}

fn expression(kind: E, ty: Type, span: Span) -> Expr {
    Expr { kind, ty, span }
}

fn binary(op: BinOp, left: Expr, right: Expr, span: Span) -> Expr {
    expression(
        E::Binary(op, Box::new(left), Box::new(right)),
        Type::Bool,
        span,
    )
}
