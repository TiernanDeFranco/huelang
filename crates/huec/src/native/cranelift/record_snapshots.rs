//! Scalar replacement for by-value record snapshots whose only uses
//! are direct scalar field projections and local field writes. Read all demanded fields at the original
//! binding, not lazily at the use: mutations and calls later in the CFG cannot
//! change the snapshot. Only address expressions with no side effects are cloned.
use super::{E, Expr, Function, I, Terminator, Type};
use crate::ir::{self, Instr, Local};

#[derive(Clone, Copy, Default)]
struct Use {
    defs: u32,
    fields: u64,
    invalid: bool,
    whole_store: bool,
}
fn scalar_record(ty: &Type) -> bool {
    let Type::Record(r) = ty else {
        return false;
    };
    ty.is_copy()
        && r.invariants.is_empty()
        && r.enum_payloads.is_none()
        && r.enum_variant.is_none()
        && (1..=64).contains(&r.fields.len())
        && r.fields.iter().all(|f| {
            matches!(
                f.ty,
                Type::Int(_) | Type::Bool | Type::Char | Type::CFloat(32 | 64)
            )
        })
}
fn stable_place(e: &Expr) -> bool {
    match &e.kind {
        E::Local(_) => true,
        E::Deref(p) => matches!(p.kind, E::Local(_)) && matches!(p.ty, Type::Ptr { .. }),
        E::Field(b, _) => stable_place(b),
        E::Index(b, at) => stable_place(b) && matches!(at.kind, E::Local(_) | E::Int(_)),
        _ => false,
    }
}
fn visit(e: &Expr, candidates: &[bool], uses: &mut [Use], allowed: bool) {
    if let E::Field(base, at) = &e.kind
        && let E::Local(id) = base.kind
        && candidates[id]
    {
        if allowed && *at < 64 {
            uses[id].fields |= 1 << at;
        } else {
            uses[id].invalid = true;
        }
        return;
    }
    if let E::Local(id) = e.kind
        && candidates[id]
    {
        uses[id].invalid = true;
        return;
    }
    let allowed = allowed && !matches!(e.kind, E::Borrow { .. });
    let _ = ir::runtime_children(e, |c| {
        visit(c, candidates, uses, allowed);
        Ok::<(), ()>(())
    });
}
fn inspect(e: &Expr, candidates: &[bool], uses: &mut [Use], allowed: bool) {
    visit(e, candidates, uses, allowed);
}
fn rewrite_expr(e: &mut Expr, map: &[Vec<Option<usize>>]) {
    if let E::Field(base, at) = &e.kind
        && let E::Local(id) = base.kind
        && let Some(field) = map.get(id).and_then(|m| m.get(*at)).copied().flatten()
    {
        e.kind = E::Local(field);
        return;
    }
    let _ = ir::runtime_children_mut(e, |c| {
        rewrite_expr(c, map);
        Ok::<(), ()>(())
    });
}
pub(super) fn rewrite(function: &Function) -> Option<Function> {
    let candidates: Vec<_> = function
        .locals
        .iter()
        .enumerate()
        .map(|(i, l)| i >= function.signature.params.len() && scalar_record(&l.ty))
        .collect();
    if !candidates.iter().any(|v| *v) {
        return None;
    }
    let mut uses = vec![Use::default(); candidates.len()];
    for block in &function.blocks {
        for instruction in &block.instructions {
            match &instruction.kind {
                I::Live(id, initializer) => {
                    if candidates[*id] {
                        uses[*id].defs += 1;
                        if !initializer
                            .as_ref()
                            .is_some_and(|e| stable_place(e) && !matches!(e.kind, E::Local(_)))
                        {
                            uses[*id].invalid = true;
                        }
                    }
                    if let Some(e) = initializer {
                        inspect(e, &candidates, &mut uses, true);
                    }
                }
                I::Store { place, value, .. } => {
                    let direct = matches!(&place.kind, E::Field(base, _)
                        if matches!(base.kind, E::Local(id) if candidates[id] && function.locals[id].mutable));
                    if direct {
                        inspect(place, &candidates, &mut uses, true);
                    } else {
                        inspect_store_place(place, &candidates, &mut uses);
                    }
                    inspect(value, &candidates, &mut uses, true);
                }
                I::Eval(e) | I::Assert(e) | I::AssertProof(e) | I::Trust(e, _) => {
                    inspect(e, &candidates, &mut uses, true)
                }
                I::Destroy(e) => inspect(e, &candidates, &mut uses, false),
                I::UncheckedRead(id, e, _) => {
                    uses[*id].invalid = true;
                    inspect(e, &candidates, &mut uses, false);
                }
                I::ApplyContract {
                    arguments,
                    guarantees,
                    ..
                } => {
                    for e in arguments.iter().chain(guarantees) {
                        inspect(e, &candidates, &mut uses, false);
                    }
                }
                _ => {}
            }
        }
        if let Terminator::Branch { condition: e, .. } | Terminator::Return(e) = &block.end {
            inspect(e, &candidates, &mut uses, true);
        }
    }
    let selected: Vec<_> = uses
        .iter()
        .enumerate()
        .filter_map(|(i, u)| {
            if !candidates[i] || u.defs != 1 || u.invalid || u.fields == 0 {
                return None;
            }
            let Type::Record(record) = &function.locals[i].ty else { unreachable!() };
            let n = record.fields.len();
            (n <= 8 || u.fields.count_ones() as usize <= n / 2).then_some(i)
        })
        .collect();
    if selected.is_empty() {
        return None;
    }
    let mut result = function.clone();
    let mut map = vec![Vec::new(); uses.len()];
    for id in selected {
        let Type::Record(r) = &function.locals[id].ty else {
            unreachable!()
        };
        map[id].resize(r.fields.len(), None);
        for (j, field) in r.fields.iter().enumerate() {
            if uses[id].fields & (1 << j) == 0 {
                continue;
            }
            map[id][j] = Some(result.locals.len());
            result.locals.push(Local {
                name: format!("{}${j}", function.locals[id].name),
                ty: field.ty.clone(),
                mutable: function.locals[id].mutable,
                span: function.locals[id].span,
            });
        }
        result.locals[id].ty = Type::Unit;
    }
    for block in &mut result.blocks {
        let mut rewritten = Vec::with_capacity(block.instructions.len());
        for mut instruction in std::mem::take(&mut block.instructions) {
            match &mut instruction.kind {
                I::Live(id, Some(value)) if map[*id].iter().any(Option::is_some) => {
                    rewrite_expr(value, &map);
                    for (j, new_id) in map[*id].iter().enumerate() {
                        if let Some(new_id) = new_id {
                            let field = Expr {
                                kind: E::Field(Box::new(value.clone()), j),
                                ty: result.locals[*new_id].ty.clone(),
                                span: value.span,
                            };
                            rewritten.push(Instr {
                                kind: I::Live(*new_id, Some(field)),
                                span: instruction.span,
                            });
                        }
                    }
                    continue;
                }
                I::End(id) if map[*id].iter().any(Option::is_some) => continue,
                I::Live(_, Some(v))
                | I::Eval(v)
                | I::Destroy(v)
                | I::Assert(v)
                | I::AssertProof(v)
                | I::Trust(v, _)
                | I::UncheckedRead(_, v, _) => rewrite_expr(v, &map),
                I::Store { place, value, .. } => {
                    rewrite_expr(place, &map);
                    rewrite_expr(value, &map);
                }
                I::ApplyContract {
                    arguments,
                    guarantees,
                    ..
                } => {
                    for e in arguments.iter_mut().chain(guarantees) {
                        rewrite_expr(e, &map);
                    }
                }
                _ => {}
            }
            rewritten.push(instruction);
        }
        block.instructions = rewritten;
        if let Terminator::Branch { condition: e, .. } | Terminator::Return(e) = &mut block.end {
            rewrite_expr(e, &map);
        }
    }
    Some(result)
}

fn inspect_store_place(e: &Expr, candidates: &[bool], uses: &mut [Use]) {
    // The stored-to place is not a value read, but its index and pointer
    // operands are. A field used solely as an index cannot expose the
    // snapshot's address. Other unknown place shapes remain conservative.
    match &e.kind {
        E::Index(base, index) => {
            inspect_store_place(base, candidates, uses);
            inspect(index, candidates, uses, true);
        }
        E::Field(base, _) => inspect_store_place(base, candidates, uses),
        E::Deref(pointer) => inspect(pointer, candidates, uses, true),
        _ => inspect(e, candidates, uses, false),
    }
}

/// Exact one-word or two-piece snapshots of ordinary 8/12/16-byte scalar records. Unlike the
/// field-only replacement, this preserves every byte (including padding) for
/// direct whole-record assignments. The original binding reads the exact extent;
/// later source mutation cannot affect it. No address, return, call argument,
/// constructor, ownership or nested aggregate use is admitted.
pub(super) fn packed_copies(function: &Function) -> Vec<bool> {
    use super::layout::{field_offset, layout, scalar};
    let eligible = |(id, local): (usize, &Local)| {
        if id < function.signature.params.len() || local.mutable || !scalar_record(&local.ty) {
            return false;
        }
        let Ok(shape) = layout(&local.ty, local.span) else {
            return false;
        };
        if !matches!(shape.size, 8 | 12 | 16) {
            return false;
        }
        let Type::Record(record) = &local.ty else {
            return false;
        };
        record.fields.iter().enumerate().all(|(i, field)| {
            let Some(ty) = scalar(&field.ty) else {
                return false;
            };
            let Ok(offset) = field_offset(&local.ty, i, local.span) else {
                return false;
            };
            offset < shape.size
                && offset + ty.bytes() <= shape.size
                && ty.bytes() <= 8
                && offset % 8 + ty.bytes() <= 8
        })
    };
    if !function.locals.iter().enumerate().any(eligible) {
        return Vec::new();
    }
    let candidates = function
        .locals
        .iter()
        .enumerate()
        .map(eligible)
        .collect::<Vec<_>>();
    let mut uses = vec![Use::default(); candidates.len()];
    for block in &function.blocks {
        for instruction in &block.instructions {
            match &instruction.kind {
                I::Live(id, initializer) => {
                    if candidates[*id] {
                        uses[*id].defs += 1;
                        if !initializer
                            .as_ref()
                            .is_some_and(|e| stable_place(e) && !matches!(e.kind, E::Local(_)))
                        {
                            uses[*id].invalid = true;
                        }
                    }
                    if let Some(e) = initializer {
                        inspect(e, &candidates, &mut uses, true);
                    }
                }
                I::Store { place, value, op } => {
                    inspect_store_place(place, &candidates, &mut uses);
                    if *op == crate::syntax::AssignOp::Set
                        && let E::Local(id) = value.kind
                        && candidates[id]
                        && value.ty == place.ty
                    {
                        uses[id].whole_store = true;
                    } else {
                        inspect(value, &candidates, &mut uses, true);
                    }
                }
                I::Eval(e) | I::Assert(e) | I::AssertProof(e) | I::Trust(e, _) => {
                    inspect(e, &candidates, &mut uses, true)
                }
                I::Destroy(e) => inspect(e, &candidates, &mut uses, false),
                I::UncheckedRead(id, e, _) => {
                    uses[*id].invalid = true;
                    inspect(e, &candidates, &mut uses, false);
                }
                I::ApplyContract {
                    arguments,
                    guarantees,
                    ..
                } => {
                    for e in arguments.iter().chain(guarantees) {
                        inspect(e, &candidates, &mut uses, false);
                    }
                }
                _ => {}
            }
        }
        if let Terminator::Branch { condition: e, .. } | Terminator::Return(e) = &block.end {
            inspect(e, &candidates, &mut uses, true);
        }
    }
    uses.iter()
        .enumerate()
        .map(|(i, u)| candidates[i] && u.defs == 1 && !u.invalid && u.whole_store)
        .collect()
}
