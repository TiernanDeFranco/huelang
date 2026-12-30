//! Narrow integer division/remainder only from exact conservative path ranges.
//! Every inferred interval over-approximates all reachable runtime values.
use super::{Value, assignment_operation, plan, value};
use crate::{
    Check,
    inference::{ReturnFacts, ScalarFacts},
    ir::{Expr, ExprKind as E, Function, Instr, InstrKind as I, Int, IntBitsOp, Terminator, Type},
    syntax::{AssignOp, BinOp},
};
use std::collections::VecDeque;
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
struct Range {
    lo: i128,
    hi: i128,
}
fn limits(t: &Type) -> Option<Range> {
    let Type::Int(i) = t else { return None };
    let (lo, hi) = i.limits();
    Some(Range { lo, hi })
}
fn exact(n: i128) -> Range {
    Range { lo: n, hi: n }
}
fn within(r: Range, t: &Type) -> Option<Range> {
    let lim = limits(t)?;
    (r.lo >= lim.lo && r.hi <= lim.hi && r.lo <= r.hi).then_some(r)
}
fn arithmetic(op: BinOp, a: Range, b: Range, t: &Type) -> Option<Range> {
    let r = match op {
        BinOp::Add => Range {
            lo: a.lo.checked_add(b.lo)?,
            hi: a.hi.checked_add(b.hi)?,
        },
        BinOp::Sub => Range {
            lo: a.lo.checked_sub(b.hi)?,
            hi: a.hi.checked_sub(b.lo)?,
        },
        BinOp::Mul => {
            let x = [
                a.lo.checked_mul(b.lo)?,
                a.lo.checked_mul(b.hi)?,
                a.hi.checked_mul(b.lo)?,
                a.hi.checked_mul(b.hi)?,
            ];
            Range {
                lo: *x.iter().min()?,
                hi: *x.iter().max()?,
            }
        }
        BinOp::Div if a.lo >= 0 && b.lo > 0 => Range {
            lo: a.lo / b.hi,
            hi: a.hi / b.lo,
        },
        BinOp::Rem if a.lo >= 0 && b.lo > 0 => Range {
            lo: 0,
            hi: a.hi.min(b.hi - 1),
        },
        _ => return None,
    };
    within(r, t)
}
// Read the verifier's already cached and independently verified callee summary.
// This is a fact about the return value, never permission to remove/reorder a call.
fn verified_return_range(check: &Check, id: usize, ty: &Type) -> Option<Range> {
    let f = check.functions.get(id)?;
    if f.signature.type_params != 0
        || f.signature.foreign.is_some()
        || f.signature.ret != *ty
        || !check.summaries.get(id)?.independently_verified()
    {
        return None;
    }
    let ReturnFacts::Scalar(ScalarFacts::Int { min, max }) = check.reports.get(id)?.return_facts?
    else {
        return None;
    };
    within(Range { lo: min, hi: max }, ty)
}
fn unsigned_bits_range(op: IntBitsOp, a: Range, b: Range, ty: &Type) -> Option<Range> {
    let Type::Int(i) = ty else { return None };
    if i.signed || a.lo < 0 || b.lo < 0 {
        return None;
    }
    if a.lo == a.hi && b.lo == b.hi {
        let n = match op {
            IntBitsOp::WrapAdd | IntBitsOp::WrapSub | IntBitsOp::WrapMul => op.wrapped(a.lo,b.lo,i.bits)?,
            IntBitsOp::And => a.lo & b.lo,
            IntBitsOp::Or => a.lo | b.lo,
            IntBitsOp::Xor => a.lo ^ b.lo,
            IntBitsOp::Shr if b.lo < i128::from(i.bits) => a.lo >> u32::try_from(b.lo).ok()?,
            IntBitsOp::Shl if b.lo < i128::from(i.bits) => {
                a.lo.checked_mul(1i128.checked_shl(u32::try_from(b.lo).ok()?)?)?
            }
            _ => return None,
        };
        return within(exact(n), ty);
    }
    let mask = || {
        let m = u128::try_from(a.hi.max(b.hi)).ok()?;
        let width = 128 - m.leading_zeros();
        i128::try_from(if width == 0 {
            0
        } else {
            (1u128.checked_shl(width)?) - 1
        })
        .ok()
    };
    let result = match op {
        IntBitsOp::WrapAdd | IntBitsOp::WrapSub | IntBitsOp::WrapMul => return limits(ty),
        IntBitsOp::And => Range {
            lo: 0,
            hi: a.hi.min(b.hi),
        },
        IntBitsOp::Or => Range {
            lo: a.lo.max(b.lo),
            hi: mask()?,
        },
        IntBitsOp::Xor => Range { lo: 0, hi: mask()? },
        IntBitsOp::Shr if b.hi < i128::from(i.bits) => Range {
            lo: a.lo >> u32::try_from(b.hi).ok()?,
            hi: a.hi >> u32::try_from(b.lo).ok()?,
        },
        IntBitsOp::Shl if b.hi < i128::from(i.bits) => Range {
            lo: a
                .lo
                .checked_mul(1i128.checked_shl(u32::try_from(b.lo).ok()?)?)?,
            hi: a
                .hi
                .checked_mul(1i128.checked_shl(u32::try_from(b.hi).ok()?)?)?,
        },
        _ => return None,
    };
    within(result, ty)
}
fn evaluate(e: &Expr, env: &[Option<Range>], check: &Check) -> Option<Range> {
    let full = limits(&e.ty)?;
    if let Some(Value::Int(n)) = value(e) {
        return within(exact(n), &e.ty).or(Some(full));
    }
    let bounded = match &e.kind {
        E::Call(id, _, _, types) if types.is_empty() => verified_return_range(check, *id, &e.ty),
        E::Local(id) => env[*id],
        E::IntCast(inner) => evaluate(inner, env, check).and_then(|r| within(r, &e.ty)),
        E::Neg(inner) => evaluate(inner, env, check).and_then(|r| {
            within(
                Range {
                    lo: r.hi.checked_neg()?,
                    hi: r.lo.checked_neg()?,
                },
                &e.ty,
            )
        }),
        E::IntBits(op, a, b) => match (evaluate(a, env, check), evaluate(b, env, check)) {
            (Some(a), Some(b)) => unsigned_bits_range(*op, a, b, &e.ty),
            _ => None,
        },
        E::Binary(op, a, b) => {
            if let (Some(a), Some(b)) = (evaluate(a, env, check), evaluate(b, env, check)) {
                arithmetic(*op, a, b, &e.ty)
            } else {
                None
            }
        }
        _ => None,
    };
    bounded.or(Some(full))
}
fn transfer(i: &Instr, env: &mut [Option<Range>], eligible: &[bool], check: &Check) {
    match &i.kind {
        I::Live(id, initializer) => {
            env[*id] = if eligible[*id] {
                initializer.as_ref().and_then(|e| evaluate(e, env, check))
            } else {
                None
            }
        }
        I::Store { place, value, op } if matches!(place.kind, E::Local(_)) => {
            let E::Local(id) = place.kind else {
                unreachable!()
            };
            env[id] = if eligible[id] {
                if *op == AssignOp::Set {
                    evaluate(value, env, check)
                } else {
                    assignment_operation(*op)
                        .and_then(|op| {
                            arithmetic(
                                op,
                                evaluate(place, env, check)?,
                                evaluate(value, env, check)?,
                                &place.ty,
                            )
                        })
                        .or_else(|| limits(&place.ty))
                }
            } else {
                None
            }
        }
        I::End(id) => env[*id] = None,
        _ => {}
    }
}
fn complement(op: BinOp) -> BinOp {
    match op {
        BinOp::Eq => BinOp::Ne,
        BinOp::Ne => BinOp::Eq,
        BinOp::Lt => BinOp::Ge,
        BinOp::Le => BinOp::Gt,
        BinOp::Gt => BinOp::Le,
        BinOp::Ge => BinOp::Lt,
        _ => op,
    }
}
fn reverse(op: BinOp) -> BinOp {
    match op {
        BinOp::Lt => BinOp::Gt,
        BinOp::Le => BinOp::Ge,
        BinOp::Gt => BinOp::Lt,
        BinOp::Ge => BinOp::Le,
        _ => op,
    }
}
fn refine_local(
    a: &Expr,
    b: Range,
    op: BinOp,
    env: &mut [Option<Range>],
    eligible: &[bool],
    check: &Check,
) -> bool {
    let E::Local(id) = a.kind else { return true };
    if !eligible[id] {
        return true;
    }
    let Some(mut r) = evaluate(a, env, check) else {
        return true;
    };
    match op {
        BinOp::Eq => {
            r.lo = r.lo.max(b.lo);
            r.hi = r.hi.min(b.hi)
        }
        BinOp::Lt => r.hi = r.hi.min(b.hi.saturating_sub(1)),
        BinOp::Le => r.hi = r.hi.min(b.hi),
        BinOp::Gt => r.lo = r.lo.max(b.lo.saturating_add(1)),
        BinOp::Ge => r.lo = r.lo.max(b.lo),
        BinOp::Ne if b.lo == b.hi => {
            if r.lo == b.lo {
                r.lo = r.lo.saturating_add(1)
            } else if r.hi == b.hi {
                r.hi = r.hi.saturating_sub(1)
            }
        }
        _ => {}
    }
    if r.lo > r.hi {
        return false;
    }
    env[id] = Some(r);
    true
}
fn refine(
    e: &Expr,
    taken: bool,
    env: &mut [Option<Range>],
    eligible: &[bool],
    check: &Check,
) -> bool {
    match &e.kind {
        E::Not(v) => refine(v, !taken, env, eligible, check),
        E::Binary(BinOp::And, a, b) if taken => {
            refine(a, true, env, eligible, check) && refine(b, true, env, eligible, check)
        }
        E::Binary(BinOp::Or, a, b) if !taken => {
            refine(a, false, env, eligible, check) && refine(b, false, env, eligible, check)
        }
        E::Binary(op, a, b)
            if a.ty == b.ty
                && matches!(
                    op,
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                ) =>
        {
            let op = if taken { *op } else { complement(*op) };
            if let (Some(a_range), Some(b_range)) =
                (evaluate(a, env, check), evaluate(b, env, check))
            {
                refine_local(a, b_range, op, env, eligible, check)
                    && refine_local(b, a_range, reverse(op), env, eligible, check)
            } else {
                true
            }
        }
        _ => true,
    }
}
fn entries(
    f: &Function,
    eligible: &[bool],
    check: &Check,
    independent: bool,
    proof_edges: &[(usize, Expr, bool)],
) -> Option<Vec<Option<Vec<Option<Range>>>>> {
    let n = f.blocks.len();
    let locals = eligible.len();
    if n == 0 || n > 128 || n.checked_mul(locals)? > 32768 {
        return None;
    }
    let mut start = vec![None; locals];
    for (i, l) in f.signature.params.iter().enumerate() {
        if eligible[i] {
            start[i] = limits(&l.ty);
        }
    }
    // Verified internal function requirements are entry facts; do not derive them
    // from unverified foreign/export entry contracts or runtime trust statements.
    if independent && f.signature.ffi.is_none() && f.signature.foreign.is_none() {
        for req in &f.signature.requires {
            if !refine(req, true, &mut start, eligible, check) {
                return None;
            }
        }
    }
    let mut state = vec![None; n];
    state[0] = Some(start);
    let mut updates = vec![0usize; n];
    let mut queued = vec![false; n];
    queued[0] = true;
    let mut queue = VecDeque::from([0]);
    let mut visits = 0;
    while let Some(id) = queue.pop_front() {
        visits += 1;
        if visits > n.saturating_mul(20) {
            return None;
        }
        queued[id] = false;
        let mut env = state[id].as_ref()?.clone();
        let b = &f.blocks[id];
        for i in &b.instructions {
            transfer(i, &mut env, eligible, check)
        }
        let mut put = |target: usize, env: Vec<Option<Range>>| {
            let changed = if let Some(prior) = &mut state[target] {
                let mut changed = false;
                let widen = updates[target] >= 4;
                for (i, (before, after)) in prior.iter_mut().zip(env).enumerate() {
                    let merged = match (*before, after) {
                        (Some(old), Some(new)) => {
                            let mut r = Range {
                                lo: old.lo.min(new.lo),
                                hi: old.hi.max(new.hi),
                            };
                            if widen {
                                if let Some(full) = limits(&f.locals[i].ty) {
                                    if r.lo < old.lo {
                                        r.lo = full.lo
                                    }
                                    if r.hi > old.hi {
                                        r.hi = full.hi
                                    }
                                }
                            }
                            Some(r)
                        }
                        _ => None,
                    };
                    if *before != merged {
                        *before = merged;
                        changed = true;
                    }
                }
                changed
            } else {
                state[target] = Some(env);
                true
            };
            if changed {
                updates[target] += 1;
                if !queued[target] {
                    queued[target] = true;
                    queue.push_back(target)
                }
            }
        };
        match &b.end {
            Terminator::Goto(t) => {
                if let Ok(at) = proof_edges.binary_search_by_key(&id, |p| p.0) {
                    let (_, condition, taken) = &proof_edges[at];
                    if refine(condition, *taken, &mut env, eligible, check) {
                        put(*t, env)
                    }
                } else {
                    put(*t, env)
                }
            }
            Terminator::Branch { condition, yes, no } => {
                let mut y = env.clone();
                if refine(condition, true, &mut y, eligible, check) {
                    put(*yes, y)
                }
                if refine(condition, false, &mut env, eligible, check) {
                    put(*no, env)
                }
            }
            _ => {}
        }
    }
    Some(state)
}
fn cast(e: Expr, ty: Type) -> Expr {
    if e.ty == ty {
        return e;
    }
    let span = e.span;
    Expr {
        kind: E::IntCast(Box::new(e)),
        ty,
        span,
    }
}
fn transform(e: &mut Expr, env: &[Option<Range>], check: &Check) -> usize {
    let mut changes = 0;
    plan::children_mut(e, |child| {
        changes += transform(child, env, check);
        Ok::<_, std::convert::Infallible>(())
    })
    .unwrap();
    let E::Binary(op, a, b) = &e.kind else {
        return changes;
    };
    if !matches!(op, BinOp::Div | BinOp::Rem | BinOp::Mul) {
        return changes;
    }
    let Type::Int(original) = e.ty else {
        return changes;
    };
    if a.ty != e.ty || b.ty != e.ty {
        return changes;
    }
    let (Some(x), Some(y)) = (evaluate(a, env, check), evaluate(b, env, check)) else {
        return changes;
    };
    if x.lo < 0 || y.lo <= 0 {
        return changes;
    }
    // Proven exact runtime divisor/multiplier powers of two, not just literal
    // folding. Do not discard the evaluation of a direct call or memory read.
    // The cast to unsigned is value-preserving on the established range.
    if y.lo == y.hi
        && u128::try_from(y.lo).is_ok_and(|n| n.is_power_of_two())
        && matches!(b.kind, E::Local(_) | E::Int(_))
        && (original.signed || !matches!(b.kind, E::Int(_)))
        && (*op != BinOp::Mul || arithmetic(BinOp::Mul, x, y, &e.ty).is_some())
    {
        let width = Type::Int(Int {
            signed: false,
            bits: original.bits,
        });
        let left = cast((**a).clone(), width.clone());
        let k = (y.lo as u128).trailing_zeros();
        let (operator, rhs, ty) = if *op == BinOp::Rem {
            (IntBitsOp::And, (y.lo - 1) as u128, width.clone())
        } else {
            (
                if *op == BinOp::Div {
                    IntBitsOp::Shr
                } else {
                    IntBitsOp::Shl
                },
                u128::from(k),
                Type::USIZE,
            )
        };
        let right = Expr {
            kind: E::Int(rhs),
            ty,
            span: b.span,
        };
        let inner = Expr {
            kind: E::IntBits(operator, Box::new(left), Box::new(right)),
            ty: width,
            span: e.span,
        };
        *e = cast(inner, e.ty.clone());
        return changes + 1;
    }
    if *op == BinOp::Mul {
        return changes;
    }
    // An exact runtime value can become a literal at an unaliased local read;
    // the original defining call still runs, including all observable effects.
    if y.lo == y.hi && matches!(b.kind, E::Local(_)) {
        let literal = Expr {
            kind: E::Int(y.lo as u128),
            ty: b.ty.clone(),
            span: b.span,
        };
        if let E::Binary(_, _, right) = &mut e.kind {
            **right = literal;
        }
        return changes + 1;
    }
    let target =
        if original.bits == 64 && x.hi <= i128::from(u32::MAX) && y.hi <= i128::from(u32::MAX) {
            Int {
                signed: false,
                bits: 32,
            }
        } else if original.signed
            && y.lo == y.hi
            && u128::try_from(y.lo).is_ok_and(|n| n.is_power_of_two())
        {
            Int {
                signed: false,
                bits: original.bits,
            }
        } else {
            return changes;
        };
    let ty = Type::Int(target);
    let inner = Expr {
        kind: E::Binary(
            *op,
            Box::new(cast((**a).clone(), ty.clone())),
            Box::new(cast((**b).clone(), ty.clone())),
        ),
        ty,
        span: e.span,
    };
    *e = cast(inner, e.ty.clone());
    changes + 1
}
pub(super) fn narrow(
    f: &mut Function,
    eligible: &[bool],
    check: &Check,
    independent: bool,
    proof_edges: &[(usize, Expr, bool)],
) -> usize {
    // Don't pay for dataflow in functions without a candidate division operation.
    let mut any = false;
    plan::visit_roots(f, &mut |root| {
        super::visit(root, &mut |e| {
            if matches!(&e.kind, E::Binary(op @ (BinOp::Div | BinOp::Rem | BinOp::Mul), _, b)
                if matches!(e.ty, Type::Int(i) if (*op != BinOp::Mul && (i.signed || i.bits == 64)) || !matches!(b.kind, E::Int(_))))
            {
                any = true
            }
        });
        Ok::<_, std::convert::Infallible>(())
    })
    .unwrap();
    if !any {
        return 0;
    }
    let Some(entries) = entries(f, eligible, check, independent, proof_edges) else {
        return 0;
    };
    let mut changes = 0;
    for (id, block) in f.blocks.iter_mut().enumerate() {
        let Some(mut env) = entries[id].clone() else {
            continue;
        };
        for ins in &mut block.instructions {
            match &mut ins.kind {
                I::Live(_, Some(e)) | I::Eval(e) | I::Destroy(e) | I::Trust(e, _) => {
                    changes += transform(e, &env, check)
                }
                I::Store { place, value, .. } => {
                    changes += transform(place, &env, check);
                    changes += transform(value, &env, check)
                }
                _ => {}
            }
            transfer(ins, &mut env, eligible, check);
        }
        match &mut block.end {
            Terminator::Return(e) | Terminator::Branch { condition: e, .. } => {
                changes += transform(e, &env, check)
            }
            _ => {}
        }
    }
    changes
}


// Consume ranges only on the exact original nongeneric runtime sites observed by
// the independent verifier. Both evaluated operands and their order survive.
pub(in crate::native) fn apply_verified_arithmetic(
    f: &mut Function,
    facts: &[crate::verify::arithmetic_ranges::ArithmeticRangeFact],
) {
    use crate::verify::arithmetic_ranges::{self as ar, ArithmeticRangeFact};
    if facts.is_empty() || !ar::Observer::validate_for(f, facts) { return; }
    fn apply(e: &mut Expr, facts: &[ArithmeticRangeFact]) {
        plan::children_mut(e, |child| {
            apply(child, facts);
            Ok::<_, std::convert::Infallible>(())
        }).unwrap();
        let E::Binary(op, a, b) = &e.kind else { return };
        let Type::Int(int) = e.ty else { return };
        let Some(key) = ar::key(e.span, *op, int) else { return };
        let Ok(index) = facts.binary_search_by_key(&key, |f| f.key()) else { return };
        let fact = facts[index];
        if a.ty != e.ty || b.ty != e.ty { return; }
        if let Some(divisor) = fact.exact_positive_divisor() {
            // Use a constant while evaluating non-discardable RHS expressions
            // exactly once. Normal optimizer/lowering can eliminate the zero
            // mask but cannot erase an effectful call. The original positive
            // divisor is representable in the unsigned 64-bit calculation.
            fn known_after_evaluation(right: &Expr, value: u128, ty: Type) -> Expr {
                let literal = |v, ty| Expr { kind: E::Int(v), ty, span: right.span };
                if matches!(right.kind, E::Local(_) | E::Int(_)) {
                    return literal(value, ty);
                }
                let unsigned = Type::Int(Int { signed: false, bits: 64 });
                let zero = Expr {
                    kind: E::IntBits(IntBitsOp::And,
                        Box::new(cast(right.clone(), unsigned.clone())),
                        Box::new(literal(0, unsigned.clone()))),
                    ty: unsigned.clone(), span: right.span,
                };
                let known = Expr {
                    kind: E::IntBits(IntBitsOp::Or, Box::new(zero),
                        Box::new(literal(value, unsigned.clone()))),
                    ty: unsigned, span: right.span,
                };
                cast(known, ty)
            }
            let width = Type::Int(fact.narrow_type().unwrap_or(Int {
                signed: int.signed && fact.left_min < 0, bits: int.bits,
            }));
            let left = cast((**a).clone(), width.clone());
            let inner = if fact.left_min >= 0 && divisor.is_power_of_two() {
                let (opcode, value, rhs_type) = if *op == BinOp::Div {
                    (IntBitsOp::Shr, u128::from(divisor.trailing_zeros()), Type::USIZE)
                } else {
                    (IntBitsOp::And, u128::from(divisor - 1), width.clone())
                };
                Expr {
                    kind: E::IntBits(opcode, Box::new(left),
                        Box::new(known_after_evaluation(b, value, rhs_type))),
                    ty: width, span: e.span,
                }
            } else {
                Expr {
                    kind: E::Binary(*op, Box::new(left),
                        Box::new(known_after_evaluation(b, u128::from(divisor), width.clone()))),
                    ty: width, span: e.span,
                }
            };
            *e = cast(inner, e.ty.clone());
            return;
        }
        let Some(narrow) = fact.narrow_type() else { return };
        let target = Type::Int(narrow);
        let inner = Expr {
            kind: E::Binary(*op, Box::new(cast((**a).clone(), target.clone())),
                Box::new(cast((**b).clone(), target.clone()))),
            ty: target, span: e.span,
        };
        *e = cast(inner, e.ty.clone());
    }
    for block in &mut f.blocks {
        for ins in &mut block.instructions {
            match &mut ins.kind {
                I::Live(_, Some(e)) | I::Eval(e) | I::Destroy(e) => apply(e, facts),
                I::Store { place, value, .. } => { apply(place, facts); apply(value, facts); }
                _ => {}
            }
        }
        match &mut block.end {
            Terminator::Return(e) | Terminator::Branch { condition: e, .. } => apply(e, facts),
            _ => {}
        }
    }
}
