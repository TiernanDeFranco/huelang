//! Bounded native-only scalar inlining and fresh Copy construction eligibility.
//! These optimizations consume the verified runtime closure, not source guesses.
use super::{Function, Program, Type};
use crate::ir::{Expr, ExprKind as E, InstrKind as I, Terminator};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy)]
pub(super) struct Leaf<'a> {
    pub(super) expr: &'a Expr,
    pub(super) cost: usize,
    pub(super) body: Option<&'a Function>,
}
fn plain_scalar(ty: &Type) -> bool {
    matches!(ty, Type::Int(_) | Type::Bool | Type::Char | Type::CFloat(_))
}
fn expression_cost(expr: &Expr, params: usize, left: &mut usize) -> bool {
    let Some(rest) = left.checked_sub(1) else {
        return false;
    };
    *left = rest;
    if !plain_scalar(&expr.ty) {
        return false;
    }
    match &expr.kind {
        E::Int(_) | E::Bool(_) | E::Char(_) => true,
        E::Local(id) => *id < params,
        E::Neg(value) | E::Not(value) | E::IntCast(value) => expression_cost(value, params, left),
        E::Binary(_, a, b) | E::IntBits(_, a, b) => {
            expression_cost(a, params, left) && expression_cost(b, params, left)
        }
        // No loads, calls, foreign work, mutable state or ownership.
        _ => false,
    }
}
fn independent(program: &Program<'_>, f: &Function) -> bool {
    !program.instrument_trust
        && program
            .check
            .summaries
            .get(program.origin(f.id))
            .is_some_and(|summary| summary.independently_verified())
        && f.signature.ffi.is_none()
        && f.signature.foreign.is_none()
}
pub(super) fn collect<'a>(program: &'a Program<'_>, release: bool) -> HashMap<usize, Leaf<'a>> {
    if !release {
        return HashMap::new();
    }
    program
        .functions
        .iter()
        .filter_map(|f| {
            if !independent(program, f)
                || !f.callees.is_empty()
                || f.signature.params.len() > 8
                || !f.signature.params.iter().all(|p| plain_scalar(&p.ty))
                || !plain_scalar(&f.signature.ret)
            {
                return None;
            }
            let [block] = f.blocks.as_slice() else {
                return None;
            };
            let Terminator::Return(returned) = &block.end else {
                return None;
            };
            let params = f.signature.params.len();
            let expression = match block.instructions.as_slice() {
                [] if f.locals.len() == params => Some(returned),
                [init] if f.locals.len() == params + 1 => match &init.kind {
                    I::Live(id, Some(value)) if *id == params && matches!(returned.kind, E::Local(found) if found == *id) => Some(value),
                    _ => None,
                },
                _ => None,
            };
            if let Some(expr) = expression {
                let mut budget = 24;
                if expression_cost(expr, params, &mut budget) {
                    return Some((f.id, Leaf { expr, cost: 24-budget, body: None }));
                }
            }
            // Straight-line scalar bodies can reduce to ordinary caller SSA.
            // Allow only local writes and verified scalar computations, never
            // address observation, calls, statics, checks or memory operations.
            if f.locals.len() > 16 || !f.locals.iter().all(|l| plain_scalar(&l.ty))
                || block.instructions.len() > 12 { return None; }
            let mut budget = 48usize;
            for instr in &block.instructions {
                budget = budget.checked_sub(1)?;
                match &instr.kind {
                    I::Live(id, Some(value)) if *id >= params && *id < f.locals.len()
                        && f.locals[*id].ty == value.ty && expression_cost(value, f.locals.len(), &mut budget) => {},
                    I::Store { place, value, .. } if matches!(place.kind, E::Local(id) if id < f.locals.len() && f.locals[id].ty == place.ty)
                        && plain_scalar(&place.ty) && expression_cost(value, f.locals.len(), &mut budget) => {},
                    I::End(id) if *id < f.locals.len() => {},
                    _ => return None,
                }
            }
            expression_cost(returned, f.locals.len(), &mut budget).then_some((
                f.id, Leaf {expr: returned, cost: 48-budget, body: Some(f)}))
        })
        .collect()
}
/// A scalar selected from a fully initialized by-value argument. Offset zero
/// also represents scalar parameters. No caller storage is passed to the leaf.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Input {
    pub(super) argument: usize,
    pub(super) offset: i32,
    pub(super) ty: Type,
}

pub(super) struct ProjectedLeaf {
    pub(super) expr: Expr,
    pub(super) inputs: Vec<Input>,
    pub(super) cost: usize,
}

fn projection(expr: &Expr, depth: usize) -> Option<(usize, u32)> {
    if depth == 0 {
        return None;
    }
    match &expr.kind {
        E::Local(id) => Some((*id, 0)),
        E::Field(base, field) => {
            let (id, offset) = projection(base, depth - 1)?;
            let field = super::layout::field_offset(&base.ty, *field, expr.span).ok()?;
            Some((id, offset.checked_add(field)?))
        }
        E::Index(base, index) => {
            let Type::Inline(item, count) = &base.ty else {
                return None;
            };
            let E::Int(index) = index.kind else {
                return None;
            };
            if index >= *count as u128 {
                return None;
            }
            let stride = super::layout::layout(item, expr.span).ok()?.size;
            let (id, offset) = projection(base, depth - 1)?;
            Some((
                id,
                offset.checked_add(stride.checked_mul(u32::try_from(index).ok()?)?)?,
            ))
        }
        _ => None,
    }
}

fn rewrite_projection(
    expr: &Expr,
    parameters: usize,
    inputs: &mut Vec<Input>,
    budget: &mut usize,
) -> Option<Expr> {
    *budget = budget.checked_sub(1)?;
    if !plain_scalar(&expr.ty) {
        return None;
    }
    let kind = match &expr.kind {
        E::Local(_) | E::Field(..) | E::Index(..) => {
            let (argument, offset) = projection(expr, 8)?;
            if argument >= parameters {
                return None;
            }
            let input = Input {
                argument,
                offset: i32::try_from(offset).ok()?,
                ty: expr.ty.clone(),
            };
            let slot = if let Some(slot) = inputs.iter().position(|i| i == &input) {
                slot
            } else {
                if inputs.len() == 8 {
                    return None;
                }
                inputs.push(input);
                inputs.len() - 1
            };
            E::Local(slot)
        }
        E::Int(_) | E::Bool(_) | E::Char(_) => expr.kind.clone(),
        E::Neg(a) => E::Neg(Box::new(rewrite_projection(a, parameters, inputs, budget)?)),
        E::Not(a) => E::Not(Box::new(rewrite_projection(a, parameters, inputs, budget)?)),
        E::IntCast(a) => E::IntCast(Box::new(rewrite_projection(a, parameters, inputs, budget)?)),
        E::Binary(op, a, b) => E::Binary(
            *op,
            Box::new(rewrite_projection(a, parameters, inputs, budget)?),
            Box::new(rewrite_projection(b, parameters, inputs, budget)?),
        ),
        E::IntBits(op, a, b) => E::IntBits(
            *op,
            Box::new(rewrite_projection(a, parameters, inputs, budget)?),
            Box::new(rewrite_projection(b, parameters, inputs, budget)?),
        ),
        _ => return None,
    };
    Some(Expr {
        kind,
        ty: expr.ty.clone(),
        span: expr.span,
    })
}

pub(super) fn collect_projected(
    program: &Program<'_>,
    release: bool,
) -> HashMap<usize, ProjectedLeaf> {
    if !release {
        return HashMap::new();
    }
    program
        .functions
        .iter()
        .filter_map(|f| {
            let params = &f.signature.params;
            if !independent(program, f)
                || !f.callees.is_empty()
                || params.len() > 8
                || !plain_scalar(&f.signature.ret)
                || !params.iter().any(|p| plain_aggregate(&p.ty))
                || !params.iter().all(|p| {
                    plain_scalar(&p.ty)
                        || (plain_aggregate(&p.ty) && !p.ty.contains_inline_prefix())
                })
            {
                return None;
            }
            let [block] = f.blocks.as_slice() else {
                return None;
            };
            let Terminator::Return(returned) = &block.end else {
                return None;
            };
            let expr = match block.instructions.as_slice() {
                [] if f.locals.len() == params.len() => returned,
                [init] if f.locals.len() == params.len() + 1 => {
                    let I::Live(id, Some(value)) = &init.kind else {
                        return None;
                    };
                    if *id != params.len()
                        || !matches!(returned.kind, E::Local(found) if found == *id)
                    {
                        return None;
                    }
                    value
                }
                _ => return None,
            };
            let mut budget = 24;
            let mut inputs = Vec::new();
            let expr = rewrite_projection(expr, params.len(), &mut inputs, &mut budget)?;
            // Require at least one genuine aggregate projection, and validate the
            // computed scalar locations against the concrete native layout.
            if !inputs
                .iter()
                .any(|i| plain_aggregate(&params[i.argument].ty))
            {
                return None;
            }
            for i in &inputs {
                let param = &params[i.argument].ty;
                let width = super::layout::scalar(&i.ty)?.bytes();
                let size = super::layout::layout(param, expr.span).ok()?.size;
                if (i.offset as u32).checked_add(width)? > size {
                    return None;
                }
                if plain_scalar(param) && (i.offset != 0 || *param != i.ty) {
                    return None;
                }
            }
            Some((
                f.id,
                ProjectedLeaf {
                    expr,
                    inputs,
                    cost: 24 - budget,
                },
            ))
        })
        .collect()
}

fn pointer_free(ty: &Type, depth: usize) -> bool {
    if depth == 0 {
        return false;
    }
    match ty {
        Type::Record(record) => record.fields.iter().all(|f| pointer_free(&f.ty, depth - 1)),
        Type::Inline(item, _) => pointer_free(item, depth - 1),
        _ => plain_scalar(ty),
    }
}
pub(super) fn plain_aggregate(ty: &Type) -> bool {
    matches!(ty, Type::Record(_) | Type::Inline(..)) && ty.is_copy() && pointer_free(ty, 32)
}
pub(super) fn fresh_returns(program: &Program<'_>) -> HashSet<usize> {
    program
        .functions
        .iter()
        .filter(|f| independent(program, f) && plain_aggregate(&f.signature.ret))
        .map(|f| f.id)
        .collect()
}

/// The ordinary frontend often materializes the return expression as a
/// synthetic local. Recognize precisely one lexical construction followed by
/// returning that same local. It cannot be observed elsewhere in this body.
pub(super) fn fresh_literal_return(f: &Function) -> Option<(usize, &Expr)> {
    let params = f.signature.params.len();
    if f.locals.len() != params + 1 || f.locals.iter().any(|l| l.ty.needs_drop()) {
        return None;
    }
    let [block] = f.blocks.as_slice() else {
        return None;
    };
    let [init] = block.instructions.as_slice() else {
        return None;
    };
    let I::Live(id, Some(value)) = &init.kind else {
        return None;
    };
    let Terminator::Return(ret) = &block.end else {
        return None;
    };
    if *id == params
        && matches!(ret.kind, E::Local(found) if found == *id)
        && matches!(value.kind, E::Record(_) | E::Array(_))
        && plain_aggregate(&value.ty)
    {
        Some((*id, value))
    } else {
        None
    }
}

/// One private wide-vector construction returned directly. The ABI caller
/// always allocates a new result slot for SIMD (unlike record/array forwarding).
/// The synthetic return local has no other uses and owns no drop effects.
pub(super) fn fresh_simd_return(f: &Function) -> Option<(usize, &Expr)> {
    let params = f.signature.params.len();
    if f.signature.foreign.is_some() || f.signature.ffi.is_some()
        || f.locals.len() != params + 1 || f.locals.iter().any(|l| l.ty.needs_drop()) {
        return None;
    }
    let [block] = f.blocks.as_slice() else { return None; };
    let [init] = block.instructions.as_slice() else { return None; };
    let I::Live(id, Some(value)) = &init.kind else { return None; };
    let Terminator::Return(ret) = &block.end else { return None; };
    if *id == params && matches!(ret.kind, E::Local(found) if found == *id)
        && matches!(value.kind, E::Simd(crate::ir::SimdOp::FromSlice | crate::ir::SimdOp::Splat, _))
        && matches!(value.ty, Type::Simd(..)) {
        Some((*id, value))
    } else {
        None
    }
}

/// A pure constructor's concrete scalar leaves. Skipping unobserved fields
/// is limited to total, side-effect-free scalar bitwise/literal expressions.
/// No arithmetic division, loads, calls, explicit checks or ownership work.
pub(super) struct ConstructedField<'a> {
    pub(super) offset: i32,
    pub(super) expr: &'a Expr,
    pub(super) cost: usize,
}

pub(super) struct Constructor<'a> {
    pub(super) fields: Vec<ConstructedField<'a>>,
    pub(super) params: usize,
}

fn total_field(expr: &Expr, params: usize, budget: &mut usize) -> bool {
    let Some(left) = budget.checked_sub(1) else {
        return false;
    };
    *budget = left;
    if !plain_scalar(&expr.ty) {
        return false;
    }
    match &expr.kind {
        E::Int(_) | E::Bool(_) | E::Char(_) => true,
        E::Local(id) => *id < params,
        E::Not(a) => total_field(a, params, budget),
        E::IntBits(_, a, b) => total_field(a, params, budget) && total_field(b, params, budget),
        _ => false,
    }
}

fn constructor_fields<'a>(
    expr: &'a Expr,
    offset: u32,
    params: usize,
    depth: usize,
    budget: &mut usize,
    fields: &mut Vec<ConstructedField<'a>>,
) -> Option<()> {
    if depth == 0 || fields.len() >= 256 {
        return None;
    }
    *budget = budget.checked_sub(1)?;
    match &expr.kind {
        E::Record(children) => {
            if !plain_aggregate(&expr.ty) || expr.ty.contains_inline_prefix() {
                return None;
            }
            let Type::Record(record) = &expr.ty else {
                return None;
            };
            // Every scalar must be initialized exactly once. Do not fuse union
            // overlays, variants with omitted fields or incomplete records.
            if children.len() != record.fields.len() {
                return None;
            }
            for (field, child) in children {
                let relative = super::layout::field_offset(&expr.ty, *field, child.span).ok()?;
                constructor_fields(
                    child,
                    offset.checked_add(relative)?,
                    params,
                    depth - 1,
                    budget,
                    fields,
                )?;
            }
        }
        E::Array(children) => {
            let Type::Inline(item, count) = &expr.ty else {
                return None;
            };
            if children.len() != *count || !plain_aggregate(&expr.ty) {
                return None;
            }
            let stride = super::layout::layout(item, expr.span).ok()?.size;
            for (index, child) in children.iter().enumerate() {
                let relative = stride.checked_mul(u32::try_from(index).ok()?)?;
                constructor_fields(
                    child,
                    offset.checked_add(relative)?,
                    params,
                    depth - 1,
                    budget,
                    fields,
                )?;
            }
        }
        _ => {
            let before = *budget;
            if !total_field(expr, params, budget) {
                return None;
            }
            fields.push(ConstructedField {
                offset: i32::try_from(offset).ok()?,
                expr,
                cost: before - *budget,
            });
        }
    }
    Some(())
}

pub(super) fn collect_constructors<'a>(
    program: &'a Program<'_>,
    release: bool,
) -> HashMap<usize, Constructor<'a>> {
    if !release {
        return HashMap::new();
    }
    program
        .functions
        .iter()
        .filter_map(|f| {
            if !independent(program, f)
                || !f.callees.is_empty()
                || f.signature.params.len() > 8
                || !f.signature.params.iter().all(|p| plain_scalar(&p.ty))
            {
                return None;
            }
            let (_, expr) = fresh_literal_return(f)?;
            let mut fields = Vec::new();
            let params = f.signature.params.len();
            constructor_fields(expr, 0, params, 8, &mut 1024, &mut fields)?;
            fields.sort_unstable_by_key(|field| field.offset);
            // Reject any overlapping storage; field selection is exact, not a
            // type-punning interpretation of bytes.
            for pair in fields.windows(2) {
                let end = pair[0]
                    .offset
                    .checked_add(super::layout::scalar(&pair[0].expr.ty)?.bytes() as i32)?;
                if end > pair[1].offset {
                    return None;
                }
            }
            Some((f.id, Constructor { fields, params }))
        })
        .collect()
}
