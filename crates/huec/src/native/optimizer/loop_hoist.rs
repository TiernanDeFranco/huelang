//! Bounded natural-loop hoisting of total, pure scalar expressions.
//! Work may move across a zero-iteration loop only when it is total.
//! Model direct fields of nonescaping initialized by-value record parameters
//! using their independently maintained type invariants; never dereference a
//! pointer, move a call, or speculate a divisor that could trap.
use super::{Value, assigned_local, plan, value};
use crate::ir::{
    Expr, ExprKind as E, Function, Instr, InstrKind as I, IntBitsOp, InvariantOperand, Local, SimdOp, Terminator, Type,
};
use crate::syntax::BinOp;

fn edges(end: &Terminator) -> [Option<usize>; 2] {
    match end {
        Terminator::Goto(to) => [Some(*to), None],
        Terminator::Branch { yes, no, .. } => [Some(*yes), Some(*no)],
        _ => [None, None],
    }
}
fn bit(i: usize) -> u128 {
    1u128 << i
}
fn members(mut m: u128) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        if m == 0 {
            return None;
        }
        let i = m.trailing_zeros() as usize;
        m &= m - 1;
        Some(i)
    })
}
fn ancestors(seed: u128, preds: &[u128], stop: u128) -> u128 {
    let mut seen = seed;
    let mut active = seed & !stop;
    while active != 0 {
        let mut next = 0;
        for b in members(active) {
            next |= preds[b];
        }
        active = next & !seen & !stop;
        seen |= next;
    }
    seen
}
#[derive(Clone, Copy)]
struct Bounds {
    low: i128,
    high: i128,
    cost: u8,
}
fn type_bounds(ty: &Type) -> Option<(i128, i128)> {
    match ty {
        Type::Int(i) => Some(i.limits()),
        Type::Bool => Some((0, 1)),
        Type::Char => Some((0, 0x10ffff)),
        _ => None,
    }
}
fn range(lo: i128, hi: i128, cost: u8, ty: &Type) -> Option<Bounds> {
    let (min, max) = type_bounds(ty)?;
    if lo < min || hi > max || lo > hi {
        return None;
    }
    Some(Bounds {
        low: lo,
        high: hi,
        cost,
    })
}
fn pure_scalar_op(op: &SimdOp) -> bool {
    matches!(
        op,
        SimdOp::WrappingAdd
            | SimdOp::WrappingSub
            | SimdOp::WrappingMul
            | SimdOp::BitAnd
            | SimdOp::BitOr
            | SimdOp::BitXor
            | SimdOp::BitNot
            | SimdOp::WrappingNeg
            | SimdOp::WrappingAbs
    )
}
fn total(expr: &Expr, invariant: &[bool]) -> Option<Bounds> {
    let (min, max) = type_bounds(&expr.ty)?;
    if let Some(v) = value(expr) {
        let n = match v {
            Value::Int(n) => n,
            Value::Bool(b) => i128::from(b),
            Value::Char(c) => i128::from(u32::from(c)),
            _ => return None,
        };
        return range(n, n, 0, &expr.ty);
    }
    let full = |cost| Bounds {
        low: min,
        high: max,
        cost,
    };
    match &expr.kind {
        E::Local(id) if invariant.get(*id) == Some(&true) => Some(full(0)),
        E::Field(base, index) if matches!(base.kind, E::Local(id) if invariant.get(id) == Some(&true)) => {
            let Type::Record(record) = &base.ty else { return None };
            // These aggregates can only be marked invariant by the planner's
            // independent, nonescaping, by-value parameter condition.
            let (mut lo, mut hi) = (min, max);
            for clause in &record.invariants {
                let (bound, op) = match (&clause.left, &clause.right) {
                    (InvariantOperand::Field(path), InvariantOperand::Literal(v)) if path.as_slice() == [*index] =>
                        (*v, clause.op),
                    (InvariantOperand::Literal(v), InvariantOperand::Field(path)) if path.as_slice() == [*index] =>
                        (*v, match clause.op { BinOp::Lt => BinOp::Gt, BinOp::Le => BinOp::Ge, BinOp::Gt => BinOp::Lt, BinOp::Ge => BinOp::Le, other => other }),
                    _ => continue,
                };
                match op {
                    BinOp::Lt => hi = hi.min(bound.checked_sub(1)?),
                    BinOp::Le => hi = hi.min(bound),
                    BinOp::Gt => lo = lo.max(bound.checked_add(1)?),
                    BinOp::Ge => lo = lo.max(bound),
                    BinOp::Eq => { lo = lo.max(bound); hi = hi.min(bound); }
                    _ => {}
                }
            }
            range(lo, hi, 1, &expr.ty)
        }
        E::IntBits(op, a, b) => {
            let a = total(a, invariant)?;
            let b = total(b, invariant)?;
            let Type::Int(int) = expr.ty else { return None };
            if int.signed || a.low < 0 || b.low < 0 { return None; }
            let cost = a.cost.saturating_add(b.cost).saturating_add(1);
            let (lo, hi) = match op {
                IntBitsOp::WrapAdd | IntBitsOp::WrapSub | IntBitsOp::WrapMul => {
                    if a.low == a.high && b.low == b.high {
                        let value = op.wrapped(a.low,b.low,int.bits)?;
                        (value,value)
                    } else { (0,max) }
                }
                IntBitsOp::Shl | IntBitsOp::Shr if b.high >= i128::from(int.bits) => return None,
                IntBitsOp::Shl => (a.low.checked_mul(1i128.checked_shl(u32::try_from(b.low).ok()?)?)?,
                    a.high.checked_mul(1i128.checked_shl(u32::try_from(b.high).ok()?)?)?),
                IntBitsOp::Shr => (a.low >> b.high, a.high >> b.low),
                _ if a.low == a.high && b.low == b.high => {
                    let v = match op { IntBitsOp::And => a.low & b.low, IntBitsOp::Or => a.low | b.low, IntBitsOp::Xor => a.low ^ b.low, _ => unreachable!() };
                    (v,v)
                }
                IntBitsOp::And => (0,a.high.min(b.high)),
                IntBitsOp::Or if a.high == 0 => (b.low,b.high),
                IntBitsOp::Or if b.high == 0 => (a.low,a.high),
                IntBitsOp::Or | IntBitsOp::Xor => (0,max),
            };
            range(lo, hi, cost, &expr.ty)
        }
        E::Not(v) if v.ty == Type::Bool => Some(full(total(v, invariant)?.cost.saturating_add(1))),
        E::IntCast(v) => {
            let v = total(v, invariant)?;
            range(v.low, v.high, v.cost.saturating_add(1), &expr.ty)
        }
        E::Neg(v) => {
            let v = total(v, invariant)?;
            range(
                v.high.checked_neg()?,
                v.low.checked_neg()?,
                v.cost.saturating_add(1),
                &expr.ty,
            )
        }
        E::Binary(op, a, b) => {
            let a = total(a, invariant)?;
            let b = total(b, invariant)?;
            let cost = a.cost.saturating_add(b.cost).saturating_add(1);
            match op {
                BinOp::Add => range(
                    a.low.checked_add(b.low)?,
                    a.high.checked_add(b.high)?,
                    cost,
                    &expr.ty,
                ),
                BinOp::Sub => range(
                    a.low.checked_sub(b.high)?,
                    a.high.checked_sub(b.low)?,
                    cost,
                    &expr.ty,
                ),
                BinOp::Mul => {
                    let xs = [
                        a.low.checked_mul(b.low)?,
                        a.low.checked_mul(b.high)?,
                        a.high.checked_mul(b.low)?,
                        a.high.checked_mul(b.high)?,
                    ];
                    range(
                        *xs.iter().min()?,
                        *xs.iter().max()?,
                        cost.saturating_add(1),
                        &expr.ty,
                    )
                }
                BinOp::Div | BinOp::Rem => {
                    let Type::Int(int) = expr.ty else { return None };
                    if b.low <= 0 && b.high >= 0
                        || int.signed && a.low <= min && b.low <= -1 && b.high >= -1
                    { return None; }
                    let cost = cost.saturating_add(5);
                    if a.low >= 0 && b.low > 0 {
                        if *op == BinOp::Div {
                            range(a.low / b.high, a.high / b.low, cost, &expr.ty)
                        } else {
                            range(0, a.high.min(b.high - 1), cost, &expr.ty)
                        }
                    } else {
                        Some(full(cost))
                    }
                }
                BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::And
                | BinOp::Or
                    if expr.ty == Type::Bool =>
                {
                    Some(full(cost))
                }
                _ => None,
            }
        }
        E::Simd(op, args) if matches!(expr.ty, Type::Int(_)) && pure_scalar_op(op) => {
            let mut cost = if matches!(op, SimdOp::WrappingMul) {
                2u8
            } else {
                1u8
            };
            for a in args {
                cost = cost.saturating_add(total(a, invariant)?.cost);
            }
            Some(full(cost))
        }
        _ => None,
    }
}
fn normalized(expr: &Expr, span: crate::diag::Span) -> Expr {
    let mut result = expr.clone();
    fn fix(e: &mut Expr, span: crate::diag::Span) {
        e.span = span;
        plan::children_mut(e, |child| {
            fix(child, span);
            Ok::<_, std::convert::Infallible>(())
        })
        .unwrap();
    }
    fix(&mut result, span);
    result
}
fn extract(
    expr: &mut Expr,
    invariant: &[bool],
    locals: &mut Vec<Local>,
    bindings: &mut Vec<Instr>,
    keys: &mut Vec<(Expr, usize)>,
    span: crate::diag::Span,
) {
    if bindings.len() >= 16 {
        return;
    }
    // At least two simple operations (or a multiply) must disappear from the
    // repeated loop path; don't make isolated comparisons or copies live longer.
    if total(expr, invariant).is_some_and(|r| r.cost >= 2) {
        let key = normalized(expr, span);
        let id = if let Some((_, id)) = keys.iter().find(|(k, _)| *k == key) {
            *id
        } else {
            let id = locals.len();
            locals.push(Local {
                name: format!("$hoisted{id}"),
                ty: expr.ty.clone(),
                mutable: false,
                span: expr.span,
            });
            bindings.push(Instr {
                span: expr.span,
                kind: I::Live(id, Some(expr.clone())),
            });
            keys.push((key, id));
            id
        };
        expr.kind = E::Local(id);
        return;
    }
    // Restrict recursion to value expressions. Never rewrite lvalues, address
    // construction, destructors, contracts, or special record/vector operations.
    match &mut expr.kind {
        E::Not(v) | E::Neg(v) | E::IntCast(v) => {
            extract(v, invariant, locals, bindings, keys, span)
        }
        E::Binary(_, a, b) | E::IntBits(_, a, b) => {
            extract(a, invariant, locals, bindings, keys, span);
            extract(b, invariant, locals, bindings, keys, span);
        }
        E::Simd(op, args) if matches!(expr.ty, Type::Int(_)) && pure_scalar_op(op) => {
            for arg in args {
                extract(arg, invariant, locals, bindings, keys, span);
            }
        }
        _ => {}
    }
}

pub(super) fn hoist(function: &mut Function, stable: &[bool]) -> usize {
    let n = function.blocks.len();
    if n < 3
        || n > 128
        || n.saturating_mul(stable.len()) > 32768
        || !function
            .blocks
            .iter()
            .enumerate()
            .any(|(i, b)| edges(&b.end).into_iter().flatten().any(|t| t <= i))
    {
        return 0;
    }
    let live = plan::reach(&function.blocks);
    let reachable = live
        .iter()
        .enumerate()
        .fold(0, |m, (i, &r)| if r { m | bit(i) } else { m });
    let mut preds = vec![0; n];
    for (i, b) in function.blocks.iter().enumerate() {
        if live[i] {
            for t in edges(&b.end).into_iter().flatten() {
                preds[t] |= bit(i);
            }
        }
    }
    let mut dom = vec![reachable; n];
    dom[0] = 1;
    let mut converged = false;
    for _ in 0..n {
        let mut changed = false;
        for i in 1..n {
            if !live[i] {
                continue;
            }
            let mut d = reachable;
            for p in members(preds[i]) {
                d &= dom[p];
            }
            d |= bit(i);
            if d != dom[i] {
                dom[i] = d;
                changed = true;
            }
        }
        if !changed {
            converged = true;
            break;
        }
    }
    if !converged {
        return 0;
    }
    let mut tails = vec![0; n];
    for (i, b) in function.blocks.iter().enumerate() {
        if live[i] {
            for t in edges(&b.end).into_iter().flatten() {
                if dom[i] & bit(t) != 0 {
                    tails[t] |= bit(i);
                }
            }
        }
    }
    let mut loops = Vec::new();
    for (header, &back) in tails.iter().enumerate() {
        if back == 0 {
            continue;
        }
        let region = ancestors(back | bit(header), &preds, bit(header));
        if members(region).any(|i| dom[i] & bit(header) == 0) {
            continue;
        }
        let outside = preds[header] & !region;
        if outside.count_ones() != 1 {
            continue;
        }
        let pre = outside.trailing_zeros() as usize;
        if !matches!(function.blocks[pre].end,Terminator::Goto(t)if t==header) {
            continue;
        }
        loops.push((region, pre));
    }
    loops.sort_by_key(|(r, _)| r.count_ones());
    let orig = stable.len();
    let mut defs = vec![None; orig];
    let mut ends = vec![0; orig];
    for d in &mut defs[..function.signature.params.len()] {
        *d = Some(0)
    }
    for (i, b) in function.blocks.iter().enumerate() {
        for ins in &b.instructions {
            if let Some(l) = assigned_local(ins) {
                defs[l] = Some(i)
            }
            if let I::End(l) = ins.kind {
                ends[l] |= bit(i)
            }
        }
    }
    let mut count = 0;
    for (region, pre) in loops {
        let before = ancestors(bit(pre), &preds, 0);
        let mut invariant = vec![false; orig];
        for i in 0..orig {
            invariant[i] = stable[i]
                && defs[i].is_some_and(|def| dom[pre] & bit(def) != 0 && region & bit(def) == 0)
                && ends[i] & (region | before) == 0;
        }
        if !invariant.iter().any(|v| *v) {
            continue;
        }
        let mut bindings = vec![];
        let mut keys = vec![];
        for b in members(region) {
            let block = &mut function.blocks[b];
            for ins in &mut block.instructions {
                match &mut ins.kind {
                    I::Live(_, Some(value)) | I::Store { value, .. } => extract(
                        value,
                        &invariant,
                        &mut function.locals,
                        &mut bindings,
                        &mut keys,
                        function.signature.span,
                    ),
                    _ => {}
                }
            }
            match &mut block.end {
                Terminator::Branch { condition, .. } | Terminator::Return(condition) => extract(
                    condition,
                    &invariant,
                    &mut function.locals,
                    &mut bindings,
                    &mut keys,
                    function.signature.span,
                ),
                _ => {}
            }
        }
        count += bindings.len();
        let preheader = &mut function.blocks[pre].instructions;
        // Preserve the canonical range initialization suffix recognized by the
        // vector-loop planners. Hoisted values are pure; move them above these
        // two definitions only when they do not read either cursor/limit.
        let mut before_cursor = false;
        if let [.., start, limit] = preheader.as_slice()
            && let I::Live(cursor, Some(zero)) = &start.kind
            && let I::Live(end, Some(len)) = &limit.kind
            && matches!(zero.kind, E::Int(0))
            && zero.ty == Type::USIZE
            && matches!(len.kind, E::Len(_))
        {
            before_cursor = true;
            for binding in &mut bindings {
                if let I::Live(_, Some(expr)) = &mut binding.kind {
                    super::visit(expr, &mut |node| {
                        if matches!(node.kind,E::Local(id) if id==*cursor||id==*end) {
                            before_cursor = false;
                        }
                    });
                }
            }
        }
        if before_cursor {
            let at = preheader.len() - 2;
            preheader.splice(at..at, bindings);
        } else {
            preheader.extend(bindings);
        }
    }
    count
}
