use crate::{
    diag::Span,
    ir::{Expr, ExprKind as E, Function, InstrKind, ScalarUpdate, Terminator, Type},
    syntax::{AssignOp, BinOp},
};

/// A derived postcondition. A written postcondition remains the API when present.
#[derive(Clone, Debug)]
pub(crate) struct InferredContract {
    pub expression: Expr,
    pub description: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ScalarFacts {
    Int { min: i128, max: i128 },
    Bool(bool),
    Unknown,
}

// A single direct integer update provides a summary without replaying the
// callee. All other bodies continue to use the ordinary effect analysis.
pub(crate) fn scalar_update(function: &Function) -> Option<ScalarUpdate> {
    if function.signature.ret != Type::Unit
        || function.signature.type_params != 0
        || function.trait_contract.is_some()
    {
        return None;
    }
    let [block] = function.blocks.as_slice() else {
        return None;
    };
    let Terminator::Return(ret) = &block.end else {
        return None;
    };
    let E::Local(output) = ret.kind else {
        return None;
    };
    let mut update = None;
    for instruction in &block.instructions {
        match &instruction.kind {
            InstrKind::Live(id, Some(value)) if *id == output && value.kind == E::Unit => {}
            InstrKind::End(id) if *id < function.signature.params.len() => {}
            InstrKind::Store { place, value, op } if update.is_none() => {
                let op = match op {
                    AssignOp::Add => BinOp::Add,
                    AssignOp::Sub => BinOp::Sub,
                    _ => return None,
                };
                let E::Deref(base) = &place.kind else {
                    return None;
                };
                let (E::Local(pointer), E::Local(operand)) = (&base.kind, &value.kind) else {
                    return None;
                };
                if !matches!(place.ty, Type::Int(_))
                    || place.ty != value.ty
                    || !matches!(&function.signature.params.get(*pointer)?.ty, Type::Ptr { mutable: true, inner } if **inner == place.ty)
                    || function.signature.params.get(*operand)?.ty != value.ty
                {
                    return None;
                }
                update = Some(ScalarUpdate {
                    pointer: *pointer,
                    operand: *operand,
                    op,
                    origin: instruction.span,
                });
            }
            _ => return None,
        }
    }
    update
}

pub(crate) fn update_requirement(function: &Function, update: ScalarUpdate) -> (Expr, String) {
    let pointer = &function.signature.params[update.pointer];
    let operand = &function.signature.params[update.operand];
    let at = update.origin;
    let base = expression(E::Local(update.pointer), pointer.ty.clone(), at);
    let left = expression(E::Deref(Box::new(base)), operand.ty.clone(), at);
    let right = expression(E::Local(update.operand), operand.ty.clone(), at);
    let operator = if update.op == BinOp::Add { '+' } else { '-' };
    let description = format!(
        "*{} {operator} {} fits {}",
        pointer.name, operand.name, operand.ty
    );
    (
        expression(
            E::ArithmeticFits(update.op, Box::new(left), Box::new(right)),
            Type::Bool,
            at,
        ),
        description,
    )
}

impl ScalarFacts {
    fn join(self, next: Self) -> Self {
        match (self, next) {
            (Self::Int { min, max }, Self::Int { min: lo, max: hi }) => Self::Int {
                min: min.min(lo),
                max: max.max(hi),
            },
            (Self::Bool(left), Self::Bool(right)) if left == right => Self::Bool(left),
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ReturnFacts {
    Scalar(ScalarFacts),
    Owned(ScalarFacts),
    /// All successful returns of an owner-bearing parent enum agree on an
    /// active nonowning Copy payload; None is absorbing unknown/disagreement.
    /// The tag and field are relative to this function's verified return type.
    OwnerEnum { tag_field: Option<(usize, usize)> },
    Option {
        may_be_absent: bool,
        present: Option<ScalarFacts>,
    },
}

impl ReturnFacts {
    pub fn join(self, next: Self) -> Self {
        match (self, next) {
            (Self::Scalar(left), Self::Scalar(right)) => Self::Scalar(left.join(right)),
            (Self::Owned(left), Self::Owned(right)) => Self::Owned(left.join(right)),
            (Self::OwnerEnum { tag_field: left }, Self::OwnerEnum { tag_field: right }) =>
                Self::OwnerEnum { tag_field: if left == right { left } else { None } },
            (
                Self::Option {
                    may_be_absent: absent_left,
                    present: left,
                },
                Self::Option {
                    may_be_absent: absent_right,
                    present: right,
                },
            ) => Self::Option {
                may_be_absent: absent_left || absent_right,
                present: match (left, right) {
                    (Some(left), Some(right)) => Some(left.join(right)),
                    (left, right) => left.or(right),
                },
            },
            _ => Self::Scalar(ScalarFacts::Unknown),
        }
    }
}

pub(crate) fn infer(function: &Function, facts: Option<ReturnFacts>) -> Option<InferredContract> {
    let ty = &function.signature.ret;
    if !function.signature.ensures.is_empty() {
        return None;
    }
    let facts = facts?;
    // Keep generated contracts independent of the body end offset.
    let origin = function.signature.span;
    let at = Span::new(origin.file, origin.start, origin.start);
    let result = expression(E::Local(usize::MAX), ty.clone(), at);
    match facts {
        ReturnFacts::Scalar(facts) => scalar_predicate(facts, result, "result", at),
        ReturnFacts::Owned(_) | ReturnFacts::OwnerEnum { .. } => None,
        ReturnFacts::Option {
            may_be_absent,
            present,
        } => {
            let Type::Option(inner) = ty else { return None };
            let none = expression(E::None, ty.clone(), at);
            let Some(present) = present else {
                return may_be_absent.then(|| InferredContract {
                    expression: binary(BinOp::Eq, result, none, at),
                    description: "result == None".into(),
                });
            };
            let payload = expression(
                E::Inner(Box::new(result.clone())),
                inner.as_ref().clone(),
                at,
            );
            let fact = if let ScalarFacts::Int { min, max } = present
                && min == max
                && min >= 0
                && **inner == Type::USIZE
                && let Some(index) = guarded_return_parameter(function, min as u128)
            {
                let param = &function.signature.params[index];
                let base = expression(E::Local(index), param.ty.clone(), at);
                let length = expression(E::Len(Box::new(base)), Type::USIZE, at);
                Some(InferredContract {
                    expression: binary(BinOp::Lt, payload, length, at),
                    description: format!("result.inner() < {}.len()", param.name),
                })
            } else {
                scalar_predicate(present, payload, "result.inner()", at)
            };
            let (comparison, join, prefix) = if may_be_absent {
                (BinOp::Eq, BinOp::Or, "result == None")
            } else {
                (BinOp::Ne, BinOp::And, "result != None")
            };
            let tag = binary(comparison, result, none, at);
            match fact {
                Some(fact) => Some(InferredContract {
                    expression: binary(join, tag, fact.expression, at),
                    description: format!(
                        "{prefix} {} {}",
                        if may_be_absent { "||" } else { "&&" },
                        fact.description
                    ),
                }),
                None if !may_be_absent => Some(InferredContract {
                    expression: tag,
                    description: prefix.into(),
                }),
                None => None,
            }
        }
    }
}

fn scalar_predicate(
    facts: ScalarFacts,
    target: Expr,
    name: &str,
    at: Span,
) -> Option<InferredContract> {
    let equality = |value: Scalar| InferredContract {
        expression: binary(BinOp::Eq, target.clone(), value.as_expr(at), at),
        description: format!("{name} == {}", value.display()),
    };
    match facts {
        ScalarFacts::Bool(value) => Some(equality(Scalar::Bool(value))),
        ScalarFacts::Int { min, max } => {
            let Type::Int(int) = &target.ty else {
                return None;
            };
            let literal = |value: i128| Scalar::Int {
                magnitude: value.unsigned_abs(),
                negative: value < 0,
                ty: target.ty.clone(),
            };
            if min == max {
                return Some(equality(literal(min)));
            }
            let (floor, ceiling) = int.limits();
            let lower = (min > floor).then(|| InferredContract {
                expression: binary(BinOp::Le, literal(min).as_expr(at), target.clone(), at),
                description: format!("{min} <= {name}"),
            });
            let upper = (max < ceiling).then(|| InferredContract {
                expression: binary(BinOp::Le, target.clone(), literal(max).as_expr(at), at),
                description: format!("{name} <= {max}"),
            });
            match (lower, upper) {
                (Some(lower), Some(upper)) => Some(InferredContract {
                    expression: binary(BinOp::And, lower.expression, upper.expression, at),
                    description: format!("{} && {}", lower.description, upper.description),
                }),
                (lower, upper) => lower.or(upper),
            }
        }
        ScalarFacts::Unknown => None,
    }
}

fn guarded_return_parameter(function: &Function, magnitude: u128) -> Option<usize> {
    let constant = Scalar::Int {
        magnitude,
        ty: Type::USIZE,
        negative: false,
    };
    let mut present_blocks = Vec::new();
    for (block, data) in function.blocks.iter().enumerate() {
        let Terminator::Return(value) = &data.end else {
            continue;
        };
        match literal(function, block, value, 0)? {
            Constant::None => {}
            Constant::Some(value) if value == constant && present_blocks.len() < 16 => {
                present_blocks.push(block);
            }
            _ => return None,
        }
    }
    common_guard(function, &present_blocks, &constant)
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

/// A verifier observation at an operation whose operands could require an
/// entry-state proof. Recording a gap does not establish its condition.
#[derive(Clone, Debug)]
pub(crate) struct RequirementGap {
    pub condition: Expr,
    pub origins: Vec<Span>,
}

pub(crate) fn bounds_condition(base: &Expr, index: &Expr, span: Span) -> Option<Expr> {
    let array = match &base.ty {
        Type::Ptr { inner, .. } => inner.as_ref(),
        ty => ty,
    };
    if index.ty != Type::USIZE
        || !matches!(base.kind, E::Local(_))
        || !matches!(index.kind, E::Local(_) | E::Int(_))
        || !matches!(
            array,
            Type::Slice(_) | Type::HeapArray(_) | Type::Inline(_, _)
        )
    {
        return None;
    }
    let len = expression(E::Len(Box::new(base.clone())), Type::USIZE, base.span);
    Some(binary(BinOp::Lt, index.clone(), len, span))
}

pub(crate) fn presence_condition(option: &Expr, span: Span) -> Option<Expr> {
    if !matches!(option.ty, Type::Option(_)) || !matches!(option.kind, E::Local(_)) {
        return None;
    }
    let none = expression(E::None, option.ty.clone(), span);
    Some(binary(BinOp::Ne, option.clone(), none, span))
}

pub(crate) enum Requirement<'a> {
    Bounds { base: &'a Expr, index: &'a Expr },
    Present(&'a Expr),
}

pub(crate) fn requirement(expr: &Expr) -> Option<Requirement<'_>> {
    match &expr.kind {
        E::Binary(BinOp::Lt, index, len) | E::Binary(BinOp::Gt, len, index)
            if let E::Len(base) = &len.kind =>
        {
            Some(Requirement::Bounds { base, index })
        }
        E::Binary(BinOp::Ne, left, right) if matches!(left.kind, E::None) => {
            Some(Requirement::Present(right))
        }
        E::Binary(BinOp::Ne, left, right) if matches!(right.kind, E::None) => {
            Some(Requirement::Present(left))
        }
        _ => None,
    }
}

/// Map a callee condition back through direct parameter forwarding. Complex
/// arguments are intentionally excluded: a caller precondition cannot replay
/// an expression that was evaluated at the call.
pub(crate) fn substitute_requirement(
    condition: &Expr,
    args: &[Expr],
    span: Span,
    exact_index: impl Fn(usize, &Expr) -> Option<u128>,
) -> Option<Expr> {
    match requirement(condition)? {
        Requirement::Bounds { base, index } => {
            let exact = if let E::Local(id) = index.kind {
                let actual = args.get(id)?;
                exact_index(id, actual).map(|value| constant_index(actual, value))
            } else {
                None
            };
            bounds_condition(
                forwarded_argument(base, args)?,
                exact.as_ref().or_else(|| forwarded_argument(index, args))?,
                span,
            )
        }
        Requirement::Present(option) => presence_condition(forwarded_argument(option, args)?, span),
    }
}

pub(crate) fn constant_index(source: &Expr, value: u128) -> Expr {
    expression(E::Int(value), Type::USIZE, source.span)
}

fn forwarded_argument<'a>(formal: &'a Expr, args: &'a [Expr]) -> Option<&'a Expr> {
    match formal.kind {
        E::Local(id) => args.get(id).filter(|actual| {
            actual.ty == formal.ty && matches!(actual.kind, E::Local(_) | E::Int(_))
        }),
        E::Int(_) => Some(formal),
        _ => None,
    }
}

fn immutable_entry<'a>(function: &'a Function, expr: &Expr) -> Option<&'a crate::ir::Local> {
    let E::Local(id) = expr.kind else {
        return None;
    };
    function
        .signature
        .params
        .get(id)
        .filter(|param| !param.mutable && param.ty == expr.ty)
}

/// Express a gap as a condition over unchanged entry bindings. Slice writes
/// can change elements, but the admitted views cannot change their length.
/// The verifier still checks the body again under this condition.
pub(crate) fn lift_requirement(
    function: &Function,
    gap: &RequirementGap,
) -> Option<(Expr, String)> {
    let span = gap.condition.span;
    match requirement(&gap.condition)? {
        Requirement::Bounds { base, index } => {
            let base_param = immutable_entry(function, base)?;
            if !matches!(
                &base_param.ty,
                Type::Ptr { inner, .. } if matches!(inner.as_ref(), Type::Slice(_))
            ) || index.ty != Type::USIZE
            {
                return None;
            }
            let index_name = match index.kind {
                // No slice length represented by usize can exceed its maximum.
                E::Int(value) if value < u64::MAX as u128 => value.to_string(),
                _ => immutable_entry(function, index)?.name.clone(),
            };
            Some((
                bounds_condition(base, index, span)?,
                format!("{index_name} < {}.len()", base_param.name),
            ))
        }
        Requirement::Present(option) => {
            let param = immutable_entry(function, option)?;
            Some((
                presence_condition(option, span)?,
                format!("{} != None", param.name),
            ))
        }
    }
}

/// Compare admitted requirement forms without conflating their proof origins.
pub(crate) fn same_requirement(left: &Expr, right: &Expr) -> bool {
    let same_operand = |left: &Expr, right: &Expr| {
        left.ty == right.ty
            && match (&left.kind, &right.kind) {
                (E::Local(a), E::Local(b)) => a == b,
                (E::Int(a), E::Int(b)) => a == b,
                _ => false,
            }
    };
    match (requirement(left), requirement(right)) {
        (
            Some(Requirement::Bounds { base: a, index: i }),
            Some(Requirement::Bounds { base: b, index: j }),
        ) => same_operand(a, b) && same_operand(i, j),
        (Some(Requirement::Present(a)), Some(Requirement::Present(b))) => same_operand(a, b),
        _ => false,
    }
}

#[cfg(test)]
mod requirement_tests {
    use super::*;
    use crate::ir::{Effects, Local, Signature};

    const AT: Span = Span::new(0, 10, 15);

    #[test]
    fn owner_enum_return_disagreement_is_absorbing() {
        let a=ReturnFacts::OwnerEnum {tag_field:Some((0,1))};
        let b=ReturnFacts::OwnerEnum {tag_field:Some((1,2))};
        let unknown=ReturnFacts::OwnerEnum {tag_field:None};
        assert!(matches!(a.join(a),ReturnFacts::OwnerEnum {tag_field:Some((0,1))}));
        for fact in [a.join(b).join(a),b.join(a).join(b),a.join(unknown).join(a),unknown.join(a)] {
            assert!(matches!(fact,ReturnFacts::OwnerEnum {tag_field:None}));
        }
    }

    fn frame(params: &[(&str, Type, bool)]) -> Function {
        let params = params
            .iter()
            .map(|(name, ty, mutable)| Local {
                name: (*name).into(),
                ty: ty.clone(),
                mutable: *mutable,
                span: AT,
            })
            .collect();
        Function {
            id: 0,
            signature: Signature {
                generated_thread_copy: false,
                provider_allocation:crate::ir::ProviderAllocation::None,
                trait_handle_contract: crate::ir::TraitHandleContract::None,
            trait_memory_contract: crate::ir::TraitMemoryContract::None,
                unavailable_effect_closers: Vec::new(),
                type_params: 0,
                foreign: None,
                ffi: None,
                name: "frame".into(),
                allocation: Default::default(),
                body_allocation: Default::default(),
                declaration: AT,
                params,
                ret: Type::Unit,
                span: AT,
                requires: Vec::new(),
                inferred_requirement: false,
                inferred_origins: Vec::new(),
                call_write_footprint: None,
                permission_frame: None,
                call_permissions: None,
                call_memory: None,
                dispatch_ready: false,
                static_effects: None,
                starts_program: false,
                mutable_statics: false,
                ensures: Vec::new(),
                declared_ensures: None,
            },
            locals: Vec::new(),
            blocks: Vec::new(),
            trait_contract: None,
            effects: Effects::default(),
            callees: Vec::new(),
            address_taken: Vec::new(),
            has_staging: false,
            iteration_bound: None,
        }
    }

    fn slice() -> Type {
        Type::Ptr {
            mutable: true,
            inner: Box::new(Type::Slice(Box::new(Type::I32))),
        }
    }

    #[test]
    fn forwarded_bounds_use_caller_parameters_and_keep_shape_across_spans() {
        let base = expression(E::Local(0), slice(), AT);
        let index = expression(E::Local(1), Type::USIZE, AT);
        let original = bounds_condition(&base, &index, AT).unwrap();
        let caller_base = expression(E::Local(1), slice(), AT);
        let caller_index = expression(E::Local(0), Type::USIZE, AT);
        let mapped = substitute_requirement(
            &original,
            &[caller_base.clone(), caller_index.clone()],
            AT,
            |_, _| None,
        )
        .unwrap();
        let caller = frame(&[("at", Type::USIZE, false), ("items", slice(), false)]);
        let (lifted, text) = lift_requirement(
            &caller,
            &RequirementGap {
                condition: mapped,
                origins: vec![AT],
            },
        )
        .unwrap();
        assert_eq!(text, "at < items.len()");
        let elsewhere =
            bounds_condition(&caller_base, &caller_index, Span::new(0, 20, 25)).unwrap();
        assert!(same_requirement(&lifted, &elsewhere));
        assert!(!same_requirement(&lifted, &original));
    }

    #[test]
    fn mutable_pointer_binding_or_option_cannot_be_lifted() {
        let slice = slice();
        let option = Type::Option(Box::new(Type::I32));
        let f = frame(&[
            ("items", slice.clone(), true),
            ("maybe", option.clone(), true),
        ]);
        let base = expression(E::Local(0), slice, AT);
        let index = expression(E::Int(0), Type::USIZE, AT);
        let maybe = expression(E::Local(1), option, AT);
        for condition in [
            bounds_condition(&base, &index, AT).unwrap(),
            presence_condition(&maybe, AT).unwrap(),
        ] {
            assert!(
                lift_requirement(
                    &f,
                    &RequirementGap {
                        condition,
                        origins: vec![AT]
                    }
                )
                .is_none()
            );
        }
    }

    #[test]
    fn non_entry_indexes_and_effectful_arguments_cannot_be_lifted() {
        let f = frame(&[("items", slice(), false)]);
        let base = expression(E::Local(0), slice(), AT);
        let local_index = expression(E::Local(1), Type::USIZE, AT);
        let condition = bounds_condition(&base, &local_index, AT).unwrap();
        assert!(
            lift_requirement(
                &f,
                &RequirementGap {
                    condition: condition.clone(),
                    origins: vec![AT],
                }
            )
            .is_none()
        );
        let call = expression(
            E::Call(0, Vec::new(), Default::default(), Vec::new()),
            Type::USIZE,
            AT,
        );
        assert!(substitute_requirement(&condition, &[base, call], AT, |_, _| None).is_none());
    }

    #[test]
    fn maximum_usize_cannot_be_less_than_a_slice_length() {
        let f = frame(&[("items", slice(), false)]);
        let base = expression(E::Local(0), slice(), AT);
        let index = expression(E::Int(u64::MAX as u128), Type::USIZE, AT);
        assert!(
            lift_requirement(
                &f,
                &RequirementGap {
                    condition: bounds_condition(&base, &index, AT).unwrap(),
                    origins: vec![AT],
                }
            )
            .is_none()
        );
    }
}
