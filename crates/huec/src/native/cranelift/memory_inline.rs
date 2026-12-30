//! Verified acyclic memory helpers: preserve exact argument evaluation and
//! memory operation order. No ownership, allocation, foreign calls, or trust.
use super::{Function, Program, Type, layout, scalar};
use crate::ir::{Expr, ExprKind as E, InstrKind as I, Terminator as T};
use std::collections::HashMap;
#[derive(Clone, Copy)]
pub(super) struct Inline<'a> {
    pub(super) body: &'a Function,
    pub(super) cost: usize,
}
fn ptr(t: &Type) -> bool {
    matches!(t,Type::Ptr{inner,..} if !matches!(inner.as_ref(),Type::Slice(_)|Type::Str|Type::CStr))
}
fn local_ty(t: &Type) -> bool {
    matches!(
        t,
        Type::Int(_) | Type::Bool | Type::Char | Type::CFloat(_) | Type::Unit
    ) || ptr(t)
}
fn pure_expr(e: &Expr, budget: &mut usize) -> bool {
    let Some(n) = budget.checked_sub(1) else {
        return false;
    };
    *budget = n;
    match &e.kind {
        E::Int(_) | E::Bool(_) | E::Char(_) | E::Unit | E::Local(_) => true,
        E::Field(a, _) | E::Deref(a) | E::IntCast(a) | E::Not(a) | E::Neg(a) | E::Len(a) => {
            pure_expr(a, budget)
        }
        E::Index(a, b) | E::IntBits(_, a, b) | E::Binary(_, a, b) => {
            pure_expr(a, budget) && pure_expr(b, budget)
        }
        _ => false,
    }
}
fn acyclic(f: &Function) -> bool {
    fn visit(f: &Function, id: usize, state: &mut [u8]) -> bool {
        if id >= state.len() {
            return false;
        }
        match state[id] {
            1 => return false,
            2 => return true,
            _ => {}
        }
        state[id] = 1;
        let good = match &f.blocks[id].end {
            T::Goto(n) => visit(f, *n, state),
            T::Branch { yes, no, .. } => visit(f, *yes, state) && visit(f, *no, state),
            T::Return(_) => true,
            _ => false,
        };
        state[id] = 2;
        good
    }
    !f.blocks.is_empty() && visit(f, 0, &mut vec![0; f.blocks.len()])
}
pub(super) fn collect<'a>(program: &'a Program<'_>, release: bool) -> HashMap<usize, Inline<'a>> {
    if !release || program.instrument_trust {
        return HashMap::new();
    }
    program
        .functions
        .iter()
        .filter_map(|f| {
            let summary = program.check.summaries.get(program.origin(f.id))?;
            if !summary.independently_verified()
                || f.signature.ffi.is_some()
                || f.signature.foreign.is_some()
                || !f.callees.is_empty()
                || f.signature.params.len() > 8
                || !f.signature.params.iter().any(|p| ptr(&p.ty))
                || f.locals.len() > 32
                || f.blocks.len() > 24
                || !f.locals.iter().all(|l| local_ty(&l.ty))
                || !local_ty(&f.signature.ret)
                || ptr(&f.signature.ret)
                || f.locals.iter().any(|l| l.ty.needs_drop())
                || layout::addressed_locals(f).iter().any(|&x| x)
                || !acyclic(f)
            {
                return None;
            }
            let mut budget = 256usize;
            for b in &f.blocks {
                budget = budget.checked_sub(2)?;
                for ins in &b.instructions {
                    budget = budget.checked_sub(1)?;
                    match &ins.kind {
                        I::Live(_, Some(e)) | I::Eval(e)
                            if local_ty(&e.ty) && pure_expr(e, &mut budget) => {}
                        I::Store { place, value, .. }
                            if local_ty(&place.ty)
                                && local_ty(&value.ty)
                                && pure_expr(place, &mut budget)
                                && pure_expr(value, &mut budget) => {}
                        I::Live(_, None) | I::End(_) => {}
                        _ => return None,
                    }
                }
                match &b.end {
                    T::Return(e) | T::Branch { condition: e, .. } if pure_expr(e, &mut budget) => {}
                    T::Goto(_) => {}
                    _ => return None,
                }
            }
            let cost = 256 - budget;
            // Exact supported scalar ABI only; no aggregate, ownership or slice argument.
            if f.signature.params.iter().any(|p| scalar(&p.ty).is_none())
                || f.signature.ret != Type::Unit && scalar(&f.signature.ret).is_none()
            {
                return None;
            }
            Some((f.id, Inline { body: f, cost }))
        })
        .collect()
}
