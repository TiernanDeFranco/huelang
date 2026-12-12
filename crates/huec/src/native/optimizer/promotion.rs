//! Remove the addresses of verified, function-local scalar places.

use std::convert::Infallible;

use crate::ir::{Expr, ExprKind as E, Function, InstrKind as I, Local, Terminator, Type};

use super::plan;

mod aggregate;

pub(super) fn promote(function: &mut Function) -> usize {
    let aggregates = aggregate::split(function);
    aggregates + promote_references(function)
}

#[derive(Clone, Copy)]
enum Source {
    Unbound,
    Root(usize),
    Alias(usize),
    Resolved(Option<usize>),
}

fn promote_references(function: &mut Function) -> usize {
    if !function
        .locals
        .iter()
        .any(|local| scalar_reference(&local.ty))
    {
        return 0;
    }
    let mut sources = vec![Source::Unbound; function.locals.len()];
    for block in &function.blocks {
        for instruction in &block.instructions {
            match &instruction.kind {
                I::Live(local, value) if scalar_reference(&function.locals[*local].ty) => {
                    sources[*local] = match (sources[*local], value) {
                        (Source::Unbound, Some(value)) => source(value, &function.locals),
                        _ => Source::Resolved(None),
                    };
                }
                I::Store { place, .. }
                    if let E::Local(id) = place.kind
                        && scalar_reference(&function.locals[id].ty) =>
                {
                    sources[id] = Source::Resolved(None);
                }
                _ => {}
            }
        }
    }
    if !sources
        .iter()
        .any(|source| matches!(source, Source::Root(_)))
    {
        return 0;
    }
    let origins = resolve_origins(sources);
    let mut exposed = vec![false; function.locals.len()];
    for block in &mut function.blocks {
        for instruction in &mut block.instructions {
            match &mut instruction.kind {
                I::Live(local, Some(value)) if origins[*local].is_none() => {
                    expose(value, &origins, &mut exposed);
                }
                I::Eval(value) | I::Destroy(value) => expose(value, &origins, &mut exposed),
                I::Store { place, value, .. } => {
                    expose(place, &origins, &mut exposed);
                    expose(value, &origins, &mut exposed);
                }
                _ => {}
            }
        }
        match &mut block.end {
            Terminator::Branch { condition, .. } | Terminator::Return(condition) => {
                expose(condition, &origins, &mut exposed);
            }
            _ => {}
        }
    }

    let mut roots = vec![false; exposed.len()];
    let replace = origins
        .into_iter()
        .map(|origin| {
            origin.filter(|&root| {
                if exposed[root] {
                    return false;
                }
                roots[root] = true;
                true
            })
        })
        .collect::<Vec<_>>();
    let count = roots.into_iter().filter(|&root| root).count();
    if count == 0 {
        return 0;
    }
    for block in &mut function.blocks {
        block
            .instructions
            .retain(|instruction| match instruction.kind {
                I::Live(local, _) | I::End(local) => replace[local].is_none(),
                _ => true,
            });
    }
    plan::visit_roots(function, &mut |expr| {
        rewrite(expr, &replace);
        Ok::<_, Infallible>(())
    })
    .unwrap();
    count
}

fn scalar(ty: &Type) -> bool {
    matches!(ty, Type::Int(_) | Type::Bool | Type::Char)
}

fn scalar_reference(ty: &Type) -> bool {
    matches!(ty, Type::Ptr { inner, .. } if scalar(inner))
}

fn source(expr: &Expr, locals: &[Local]) -> Source {
    match &expr.kind {
        E::Borrow {
            raw: false, place, ..
        } if let E::Local(id) = place.kind
            && scalar(&locals[id].ty)
            && scalar_reference(&expr.ty) =>
        {
            Source::Root(id)
        }
        E::Local(id) if scalar_reference(&expr.ty) => Source::Alias(*id),
        _ => Source::Resolved(None),
    }
}

fn resolve_origins(mut sources: Vec<Source>) -> Vec<Option<usize>> {
    // Each pointer has at most one predecessor. Resolve and memoize each
    // chain once so long sequences of aliases do not need repeated walks.
    let mut path = Vec::new();
    for id in 0..sources.len() {
        let mut current = id;
        let origin = loop {
            match sources[current] {
                Source::Unbound => break None,
                Source::Resolved(origin) => break origin,
                Source::Root(root) => break Some(root),
                Source::Alias(other) => {
                    path.push(current);
                    // A cycle carries no established root.
                    sources[current] = Source::Resolved(None);
                    current = other;
                }
            }
        };
        for alias in path.drain(..) {
            sources[alias] = Source::Resolved(origin);
        }
    }
    sources
        .into_iter()
        .map(|source| match source {
            Source::Root(root) => Some(root),
            Source::Resolved(origin) => origin,
            _ => None,
        })
        .collect()
}

fn dereference(expr: &Expr, origins: &[Option<usize>]) -> Option<usize> {
    if let E::Deref(pointer) = &expr.kind
        && let E::Local(alias) = pointer.kind
    {
        return origins[alias];
    }
    None
}

fn expose(expr: &mut Expr, origins: &[Option<usize>], exposed: &mut [bool]) {
    if dereference(expr, origins).is_some() {
        return;
    }
    match &expr.kind {
        E::Borrow { place, .. } => {
            if let E::Local(local) = place.kind {
                exposed[local] = true;
            } else if let Some(root) = dereference(place, origins) {
                exposed[root] = true;
            }
        }
        E::Local(alias) => {
            if let Some(root) = origins[*alias] {
                exposed[root] = true;
            }
        }
        _ => {}
    }
    plan::children_mut(expr, |child| {
        expose(child, origins, exposed);
        Ok::<_, Infallible>(())
    })
    .unwrap();
}

fn rewrite(expr: &mut Expr, replace: &[Option<usize>]) {
    if let Some(root) = dereference(expr, replace) {
        expr.kind = E::Local(root);
        return;
    }
    plan::children_mut(expr, |child| {
        rewrite(child, replace);
        Ok::<_, Infallible>(())
    })
    .unwrap();
}
