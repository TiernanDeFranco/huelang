//! Lower a verified, thread-confined Shared subset to its original allocation.

use crate::ir::{Expr, ExprKind as E, Function, InstrKind as I, SharedOp, Terminator, Type};

use super::plan;

/// Return the number of temporary retain/release pairs eliminated.
///
/// The native planner calls this only after the function has a strict proof.
/// The transformation owns no runtime control block, so the complete function
/// must qualify before rewriting any operand.
pub(super) fn legalize_shared(function: &mut Function) -> usize {
    if !function.locals.iter().any(|local| shared_value(&local.ty))
        || function
            .signature
            .params
            .iter()
            .any(|param| contains_shared(&param.ty))
        || contains_shared(&function.signature.ret)
    {
        return 0;
    }
    let Ok(temporaries) = eligible(function) else {
        return 0;
    };
    for (id, local) in function.locals.iter_mut().enumerate() {
        if temporaries[id] {
            local.ty = shared_reference(&local.ty);
        } else {
            lower_type(&mut local.ty);
        }
    }
    for block in &mut function.blocks {
        block.instructions.retain(|instruction| {
            !matches!(&instruction.kind, I::Destroy(Expr { kind: E::Local(id), .. })
                if temporaries[*id])
        });
    }
    plan::visit_roots(function, &mut |expr| {
        rewrite(expr, &temporaries);
        Ok::<(), std::convert::Infallible>(())
    })
    .unwrap();
    temporaries
        .into_iter()
        .filter(|temporary| *temporary)
        .count()
}

fn shared_value(ty: &Type) -> bool {
    matches!(ty, Type::Shared(..))
        || matches!(ty, Type::Option(inner) if matches!(inner.as_ref(), Type::Shared(..)))
}

fn contains_shared(ty: &Type) -> bool {
    match ty {
        Type::Shared(..) | Type::Watch(..) => true,
        Type::RawPtr { inner, .. }
        | Type::Ptr { inner, .. }
        | Type::Inline(inner, _)
        | Type::SlotMap(inner, _)
        | Type::HeapArray(inner)
        | Type::Slice(inner)
        | Type::Owner(inner)
        | Type::Option(inner) => contains_shared(inner),
        Type::Record(record) => record.fields.iter().any(|field| contains_shared(&field.ty)),
        Type::Function { params, ret, .. } => {
            params.iter().any(contains_shared) || contains_shared(ret)
        }
        _ => false,
    }
}

fn lower_type(ty: &mut Type) {
    match ty {
        Type::Shared(payload, _) => *ty = Type::Owner(payload.clone()),
        Type::Option(inner) => lower_type(inner),
        _ => {}
    }
}

fn validate_type(ty: &Type) -> Result<(), ()> {
    match ty {
        Type::Shared(payload, _) if payload.heap_payload() => Ok(()),
        Type::Option(inner) if matches!(inner.as_ref(), Type::Shared(..)) => validate_type(inner),
        _ if contains_shared(ty) => Err(()),
        _ => Ok(()),
    }
}

fn shared_reference(ty: &Type) -> Type {
    let Type::Shared(payload, _) = ty else {
        unreachable!("checked shared handle type")
    };
    Type::Ptr {
        mutable: false,
        inner: payload.clone(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Loan {
    temporary: usize,
    owner: usize,
}

fn eligible(function: &mut Function) -> Result<Vec<bool>, ()> {
    let mut temporaries = vec![false; function.locals.len()];
    for local in &function.locals {
        validate_type(&local.ty)?;
    }
    for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
        if let I::Live(
            id,
            Some(Expr {
                kind: E::Shared(SharedOp::Share, _),
                ..
            }),
        ) = &instruction.kind
            && std::mem::replace(&mut temporaries[*id], true)
        {
            return Err(());
        }
    }
    // Exact loan state at every CFG entry: all predecessors must agree.
    // This admits a loan crossing either arm and their join, but never
    // fabricates a lifetime from a may-live/union state.
    let mut incoming = vec![None::<Option<Loan>>; function.blocks.len()];
    for seed in 0..function.blocks.len() {
        if incoming[seed].is_some() {
            continue;
        }
        incoming[seed] = Some(None);
        let mut pending = vec![seed];
        while let Some(id) = pending.pop() {
            let block = &mut function.blocks[id];
            let mut active = incoming[id].expect("loan state at queued block");
            for instruction in &mut block.instructions {
                match &mut instruction.kind {
                    I::Live(
                        temporary,
                        Some(Expr {
                            kind: E::Shared(SharedOp::Share, receiver),
                            ..
                        }),
                    ) => {
                        let E::Local(owner) = receiver.kind else {
                            return Err(());
                        };
                        if active.is_some() || temporaries[owner] {
                            return Err(());
                        }
                        active = Some(Loan {
                            temporary: *temporary,
                            owner,
                        });
                    }
                    I::Destroy(Expr {
                        kind: E::Local(id), ..
                    }) if temporaries[*id] => {
                        if !active.as_ref().is_some_and(|loan| loan.temporary == *id) {
                            return Err(());
                        }
                        active = None;
                    }
                    I::End(id) if active.as_ref().is_some_and(|loan| loan.temporary == *id) => {
                        active = None;
                    }
                    I::Live(id, _) | I::End(id)
                        if active.as_ref().is_some_and(|loan| loan.owner == *id) =>
                    {
                        return Err(());
                    }
                    I::Live(id, _) if temporaries[*id] => return Err(()),
                    I::Live(_, Some(value)) | I::Eval(value) | I::Destroy(value) => {
                        validate_expr(value, &temporaries, active.as_ref())?;
                    }
                    I::Store { place, value, .. } => {
                        validate_expr(place, &temporaries, active.as_ref())?;
                        validate_expr(value, &temporaries, active.as_ref())?;
                    }
                    _ => {}
                }
            }
            let mut successors = [None, None];
            match &mut block.end {
                Terminator::Branch { condition, yes, no } => {
                    validate_expr(condition, &temporaries, active.as_ref())?;
                    successors = [Some(*yes), Some(*no)];
                }
                Terminator::Goto(next) => successors[0] = Some(*next),
                Terminator::Return(value) => {
                    if active.is_some() {
                        return Err(());
                    }
                    validate_expr(value, &temporaries, None)?;
                }
                Terminator::Unreachable | Terminator::RequirementFailed => {
                    if active.is_some() {
                        return Err(());
                    }
                }
            }
            for next in successors.into_iter().flatten() {
                let slot = incoming.get_mut(next).ok_or(())?;
                match slot {
                    Some(previous) if *previous != active => return Err(()),
                    Some(_) => {}
                    None => {
                        *slot = Some(active);
                        pending.push(next);
                    }
                }
            }
        }
    }
    Ok(temporaries)
}

fn validate_expr(expr: &mut Expr, temporaries: &[bool], active: Option<&Loan>) -> Result<(), ()> {
    validate_type(&expr.ty)?;
    match &mut expr.kind {
        E::Shared(SharedOp::Borrow, receiver) => match receiver.kind {
            E::Local(id) if !temporaries[id] || active.is_some_and(|loan| loan.temporary == id) => {
                return validate_type(&receiver.ty);
            }
            _ => return Err(()),
        },
        E::Shared(SharedOp::TryNew, _) => {}
        E::Shared(..) => return Err(()),
        E::Local(id) if temporaries[*id] || active.is_some_and(|loan| loan.owner == *id) => {
            return Err(());
        }
        _ => {}
    }
    plan::children_mut(expr, |child| validate_expr(child, temporaries, active))
}

fn rewrite(expr: &mut Expr, temporaries: &[bool]) {
    if matches!(expr.kind, E::Shared(..)) {
        let E::Shared(op, mut operand) = std::mem::replace(&mut expr.kind, E::Error) else {
            unreachable!()
        };
        match op {
            SharedOp::TryNew => {
                expr.kind = E::Alloc(operand);
            }
            SharedOp::Borrow if matches!(operand.kind, E::Local(id) if temporaries[id]) => {
                expr.kind = operand.kind;
            }
            SharedOp::Borrow | SharedOp::Share => {
                expr.ty = shared_reference(&operand.ty);
                let Type::Ptr { inner: payload, .. } = &expr.ty else {
                    unreachable!()
                };
                lower_type(&mut operand.ty);
                expr.kind = E::Borrow {
                    mutable: false,
                    raw: false,
                    place: Box::new(Expr {
                        kind: E::Deref(operand),
                        ty: payload.as_ref().clone(),
                        span: expr.span,
                    }),
                };
            }
            _ => unreachable!("ineligible shared operation"),
        }
    }
    lower_type(&mut expr.ty);
    plan::children_mut(expr, |child| {
        rewrite(child, temporaries);
        Ok::<(), std::convert::Infallible>(())
    })
    .unwrap();
}
