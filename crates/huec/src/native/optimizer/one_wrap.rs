//! Strength reduction of unsigned x % cap when proven path facts establish a
//! positive cap and less than two wraps. Only immutable unaliased parameter
//! operands are admitted, so no duplicated observable read or stale relation.
use crate::{
    ir::{Block, Expr, ExprKind as E, Function, InstrKind as I, Terminator as T, Type},
    syntax::BinOp,
};
use std::collections::VecDeque;
const POSITIVE: u8 = 1;
const ONE_WRAP: u8 = 2;
const POWER_TWO: u8 = 4;
fn local(e: &Expr, id: usize) -> bool {
    matches!(e.kind,E::Local(i)if i==id)
}
fn literal(e: &Expr, n: u128) -> bool {
    matches!(e.kind,E::Int(i)if i==n)
}
fn twice(e: &Expr, cap: usize) -> bool {
    match &e.kind {
        E::Binary(BinOp::Mul, a, b) => {
            (local(a, cap) && literal(b, 2)) || (literal(a, 2) && local(b, cap))
        }
        E::Binary(BinOp::Add, a, b) => local(a, cap) && local(b, cap),
        _ => false,
    }
}
// Additional relational fact for one_wrap.rs: runtime cap may be any nonzero
// power of two, not necessarily a compile-time literal. A proven bit property
// removes modulo without a division or variable shift.
fn power_test(e: &Expr, cap: usize) -> bool {
    let E::IntBits(crate::ir::IntBitsOp::And, a, b) = &e.kind else {
        return false;
    };
    let minus_one =
        |v: &Expr| matches!(&v.kind,E::Binary(BinOp::Sub,x,y)if local(x,cap)&&literal(y,1));
    (local(a, cap) && minus_one(b)) || (local(b, cap) && minus_one(a))
}

fn invert(op: BinOp) -> BinOp {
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
fn fact_one(op: BinOp, a: &Expr, b: &Expr, x: usize, cap: usize) -> u8 {
    if a.ty != b.ty || !matches!(a.ty,Type::Int(i)if !i.signed) {
        return 0;
    }
    if op == BinOp::Eq && literal(b, 0) && power_test(a, cap) {
        return POWER_TWO;
    }
    if local(a, x) && op == BinOp::Lt && twice(b, cap) {
        return ONE_WRAP;
    }
    if local(a, cap)
        && ((matches!(op, BinOp::Gt | BinOp::Ne) && literal(b, 0))
            || (op == BinOp::Ge && literal(b, 1)))
    {
        return POSITIVE;
    }
    0
}
fn facts(e: &Expr, taken: bool, x: usize, cap: usize) -> u8 {
    match &e.kind {
        E::Not(inner) => facts(inner, !taken, x, cap),
        E::Binary(BinOp::And, a, b) if taken => facts(a, true, x, cap) | facts(b, true, x, cap),
        E::Binary(BinOp::Or, a, b) if !taken => facts(a, false, x, cap) | facts(b, false, x, cap),
        E::Binary(op, a, b)
            if matches!(
                op,
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
            ) =>
        {
            let op = if taken { *op } else { invert(*op) };
            fact_one(op, a, b, x, cap) | fact_one(reverse(op), b, a, x, cap)
        }
        _ => 0,
    }
}
fn before(
    f: &Function,
    target: usize,
    x: usize,
    cap: usize,
    independent: bool,
    proof_edges: &[(usize, Expr, bool)],
) -> Option<u8> {
    let n = f.blocks.len();
    let mut seed = 0;
    if independent && f.signature.ffi.is_none() && f.signature.foreign.is_none() {
        for req in &f.signature.requires {
            seed |= facts(req, true, x, cap)
        }
    }
    let mut prior = vec![None; n];
    prior[0] = Some(seed);
    let mut queue = VecDeque::from([0]);
    let mut visits = 0;
    while let Some(id) = queue.pop_front() {
        visits += 1;
        if visits > n.saturating_mul(8) {
            return None;
        }
        let s = prior[id]?;
        let mut push = |to: usize, v: u8| {
            let join = prior[to].map_or(v, |o| o & v);
            if prior[to] != Some(join) {
                prior[to] = Some(join);
                queue.push_back(to)
            }
        };
        match &f.blocks[id].end {
            T::Goto(to) => {
                let proven = proof_edges
                    .binary_search_by_key(&id, |p| p.0)
                    .ok()
                    .map_or(0, |at| {
                        let (_, condition, taken) = &proof_edges[at];
                        facts(condition, *taken, x, cap)
                    });
                push(*to, s | proven)
            }
            T::Branch { condition, yes, no } => {
                push(*yes, s | facts(condition, true, x, cap));
                push(*no, s | facts(condition, false, x, cap));
            }
            _ => {}
        }
    }
    prior[target]
}
fn rem_pair(e: &Expr, stable: &[bool], params: usize) -> Option<(usize, usize, Expr, Expr)> {
    let E::Binary(BinOp::Rem, a, b) = &e.kind else {
        return None;
    };
    if !matches!(e.ty,Type::Int(i)if !i.signed) || a.ty != e.ty || b.ty != e.ty {
        return None;
    }
    let (E::Local(x), E::Local(cap)) = (&a.kind, &b.kind) else {
        return None;
    };
    if *x >= params || *cap >= params || !stable[*x] || !stable[*cap] {
        return None;
    }
    Some((*x, *cap, (**a).clone(), (**b).clone()))
}
pub(super) fn reduce(
    f: &mut Function,
    stable: &[bool],
    eligible: &[bool],
    independent: bool,
    proof_edges: &[(usize, Expr, bool)],
) -> usize {
    let n = f.blocks.len();
    if n == 0 || n > 128 {
        return 0;
    }
    let params = f.signature.params.len();
    if params < 2 {
        return 0;
    }
    let mut replacements = vec![];
    for (id, block) in f.blocks.iter().enumerate() {
        let T::Return(ret) = &block.end else { continue };
        let mut remove = None;
        let candidate =
            if let E::Local(result) = ret.kind {
                // The source IR ends scalar parameter lifetimes after computing
                // the return temporary. Those ends are erased by compact_locals.
                // Never cross a real destructor or any other observable work.
                let Some(at) = block.instructions.iter().rposition(
                    |ins| !matches!(ins.kind,I::End(id) if !f.locals[id].ty.needs_drop() && !matches!(f.locals[id].ty, Type::DataArray(..))),
                ) else {
                    continue;
                };
                let last = &block.instructions[at];
                let I::Live(l, Some(e)) = &last.kind else {
                    continue;
                };
                if *l != result
                    || result < params
                    || !eligible[result]
                    || f.locals[result].name != "<return>"
                {
                    continue;
                }
                remove = Some(at);
                e
            } else {
                ret
            };
        let Some((x, cap, a, b)) = rem_pair(candidate, stable, params) else {
            continue;
        };
        let Some(known) = before(f, id, x, cap, independent, proof_edges) else {
            continue;
        };
        let mask = known & (POSITIVE | POWER_TWO) == POSITIVE | POWER_TWO;
        if mask || known & (POSITIVE | ONE_WRAP) == POSITIVE | ONE_WRAP {
            replacements.push((id, remove, a, b, candidate.span, mask));
            if replacements.len() == 4 {
                break;
            }
        }
    }
    let count = replacements.len();
    for (id, remove, a, b, span, mask) in replacements {
        if mask {
            let ty = a.ty.clone();
            let cap_mask = Expr {
                kind: E::Binary(
                    BinOp::Sub,
                    Box::new(b),
                    Box::new(Expr {
                        kind: E::Int(1),
                        ty: ty.clone(),
                        span,
                    }),
                ),
                ty: ty.clone(),
                span,
            };
            let value = Expr {
                kind: E::IntBits(crate::ir::IntBitsOp::And, Box::new(a), Box::new(cap_mask)),
                ty,
                span,
            };
            if let Some(at) = remove {
                if let I::Live(_, Some(e)) = &mut f.blocks[id].instructions[at].kind {
                    *e = value;
                } else {
                    unreachable!("recorded return temporary");
                }
            } else {
                f.blocks[id].end = T::Return(value);
            }
            continue;
        }
        let allocator = f.blocks[id].allocator;
        let yes = f.blocks.len();
        let no = yes + 1;
        let condition = Expr {
            kind: E::Binary(BinOp::Lt, Box::new(a.clone()), Box::new(b.clone())),
            ty: Type::Bool,
            span,
        };
        let subtract = Expr {
            ty: a.ty.clone(),
            kind: E::Binary(BinOp::Sub, Box::new(a.clone()), Box::new(b)),
            span,
        };
        if let Some(at) = remove {
            f.blocks[id].instructions.truncate(at);
        }
        f.blocks[id].end = T::Branch { condition, yes, no };
        f.blocks.push(Block {
            instructions: vec![],
            end: T::Return(a),
            allocator,
        });
        f.blocks.push(Block {
            instructions: vec![],
            end: T::Return(subtract),
            allocator,
        });
    }
    count
}
