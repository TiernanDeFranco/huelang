//! Split small scalar aggregate literals with projection-only uses.

use std::convert::Infallible;

use crate::ir::{Expr, ExprKind as E, Function, Instr, InstrKind as I, Local, Type};

use super::{plan, scalar};

const MAX_FIELDS: usize = 16;

#[derive(Clone, Copy)]
enum Candidate {
    Unseen,
    Literal,
    Exposed,
}

pub(super) fn split(function: &mut Function) -> usize {
    let params = function.signature.params.len();
    if !function.locals[params..]
        .iter()
        .any(|local| width(&local.ty).is_some())
    {
        return 0;
    }

    let mut candidates = vec![Candidate::Unseen; function.locals.len()];
    candidates[..params].fill(Candidate::Exposed);
    for block in &function.blocks {
        for instruction in &block.instructions {
            if let I::Live(id, value) = &instruction.kind
                && width(&function.locals[*id].ty).is_some()
            {
                candidates[*id] = match (candidates[*id], value) {
                    (Candidate::Unseen, Some(value))
                        if split_literal(value, function.locals[*id].mutable) =>
                    {
                        Candidate::Literal
                    }
                    _ => Candidate::Exposed,
                };
            }
        }
    }

    if !candidates
        .iter()
        .any(|candidate| matches!(candidate, Candidate::Literal))
    {
        return 0;
    }
    plan::visit_roots(function, &mut |expr| {
        classify(expr, &mut candidates);
        Ok::<_, Infallible>(())
    })
    .unwrap();

    let mut fields = Vec::new();
    let mut count = 0;
    let splits = candidates
        .into_iter()
        .enumerate()
        .map(|(id, candidate)| {
            if !matches!(candidate, Candidate::Literal) {
                return None;
            }
            let local = &function.locals[id];
            let start = function.locals.len() + fields.len();
            for index in 0..width(&local.ty).unwrap() {
                let ty = match &local.ty {
                    Type::Inline(item, _) => item.as_ref(),
                    Type::Record(record) => &record.fields[index].ty,
                    _ => unreachable!(),
                };
                fields.push(Local {
                    name: format!("{}.{}", local.name, index),
                    ty: ty.clone(),
                    mutable: local.mutable,
                    span: local.span,
                });
            }
            count += 1;
            Some(start)
        })
        .collect::<Vec<_>>();
    if count == 0 {
        return 0;
    }

    // Evaluate initializer fields in their original order. Neither the
    // aggregate nor any of its field addresses is observable during creation.
    for block in &mut function.blocks {
        if !block
            .instructions
            .iter()
            .any(|instruction| match instruction.kind {
                I::Live(id, _) | I::End(id) => splits[id].is_some(),
                _ => false,
            })
        {
            continue;
        }
        let mut instructions = Vec::with_capacity(block.instructions.len());
        for instruction in std::mem::take(&mut block.instructions) {
            match instruction.kind {
                I::Live(id, Some(value)) if let Some(start) = splits[id] => {
                    let span = instruction.span;
                    let live = |(field, value)| Instr {
                        kind: I::Live(start + field, Some(value)),
                        span,
                    };
                    match value.kind {
                        E::Record(fields) => instructions.extend(fields.into_iter().map(live)),
                        E::Array(items) => {
                            instructions.extend(items.into_iter().enumerate().map(live))
                        }
                        _ => unreachable!(),
                    }
                }
                I::End(id) if splits[id].is_some() => {}
                _ => instructions.push(instruction),
            }
        }
        block.instructions = instructions;
    }
    function.locals.extend(fields);
    plan::visit_roots(function, &mut |expr| {
        replace(expr, &splits);
        Ok::<_, Infallible>(())
    })
    .unwrap();
    count
}

fn width(ty: &Type) -> Option<usize> {
    match ty {
        Type::Inline(item, len) if (1..=MAX_FIELDS).contains(len) && scalar(item) => Some(*len),
        Type::Record(record)
            if (1..=MAX_FIELDS).contains(&record.fields.len())
                && record.fields.iter().all(|field| scalar(&field.ty)) =>
        {
            Some(record.fields.len())
        }
        _ => None,
    }
}

fn split_literal(expr: &Expr, mutable: bool) -> bool {
    // The existing literal fold already handles immutable constant fields.
    let worth_splitting = |field: &Expr| super::super::value(field).is_none();
    match &expr.kind {
        E::Record(fields) => mutable || fields.iter().any(|(_, field)| worth_splitting(field)),
        E::Array(items) => mutable || items.iter().any(worth_splitting),
        _ => false,
    }
}

fn projection(expr: &Expr) -> Option<(usize, usize)> {
    let (base, field) = match &expr.kind {
        E::Field(base, field) if matches!(&base.ty, Type::Record(record) if *field < record.fields.len()) => {
            (base, *field)
        }
        E::Index(base, index)
            if let Type::Inline(_, len) = base.ty
                && let E::Int(n) = index.kind
                && n < len as u128 =>
        {
            (base, n as usize)
        }
        _ => return None,
    };
    if let E::Local(id) = base.kind {
        return Some((id, field));
    }
    None
}

fn fixed_length(expr: &Expr) -> Option<(usize, usize)> {
    if let E::Len(base) = &expr.kind
        && let E::Local(id) = base.kind
        && let Type::Inline(_, len) = base.ty
    {
        return Some((id, len));
    }
    None
}

fn classify(expr: &mut Expr, candidates: &mut [Candidate]) {
    if projection(expr).is_some() || fixed_length(expr).is_some() {
        return;
    }
    match &expr.kind {
        E::Local(id) => candidates[*id] = Candidate::Exposed,
        E::Borrow { place, .. } if let Some((id, _)) = projection(place) => {
            // Even a single exposed field can make the aggregate's address
            // and layout observable across a foreign boundary.
            candidates[id] = Candidate::Exposed;
        }
        _ => {}
    }
    plan::children_mut(expr, |child| {
        classify(child, candidates);
        Ok::<_, Infallible>(())
    })
    .unwrap();
}

fn replace(expr: &mut Expr, splits: &[Option<usize>]) {
    if let Some((id, field)) = projection(expr)
        && let Some(start) = splits[id]
    {
        expr.kind = E::Local(start + field);
        return;
    }
    if let Some((id, len)) = fixed_length(expr)
        && splits[id].is_some()
    {
        expr.kind = E::Int(len as u128);
        return;
    }
    plan::children_mut(expr, |child| {
        replace(child, splits);
        Ok::<_, Infallible>(())
    })
    .unwrap();
}
