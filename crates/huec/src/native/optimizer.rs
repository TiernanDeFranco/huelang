//! Semantics-preserving simplifications after mandatory verification.

use std::collections::HashMap;

use crate::{
    ir::{
        Expr, ExprKind as E, Function, Instr, InstrKind as I, ScalarStatic, Signature, Terminator,
        Type,
    },
    syntax::{AssignOp, BinOp},
    verify::ProvenBranch,
};

use super::plan;

mod loop_hoist;
mod one_wrap;
mod promotion;
mod range_narrow;

pub(super) use range_narrow::apply_verified_arithmetic;

pub(super) fn optimize(
    function: &mut Function,
    proofs: &[ProvenBranch],
    storage_elision: bool,
    ordinary_frame_reuse:bool,
    check: &crate::Check,
    independently_verified: bool,
) -> usize {
    let promoted = if storage_elision {
        promotion::promote(function)
    } else {
        0
    };
    let mut observable = vec![false; function.locals.len()];
    let mut definitions = vec![0u32; function.locals.len()];
    definitions[..function.signature.params.len()].fill(1);
    for block in &function.blocks {
        for instr in &block.instructions {
            if let Some(id) = assigned_local(instr) {
                definitions[id] = definitions[id].saturating_add(1);
            }
            if let I::Store { place, .. } = &instr.kind
                && !matches!(place.kind, E::Local(_))
            {
                mark_place(place, &mut observable);
            }
        }
    }
    plan::visit_roots(function, &mut |expr| {
        visit(expr, &mut |expr| {
            if let E::Borrow { place, .. } | E::Slice(place) = &expr.kind {
                mark_place(place, &mut observable);
            }
            if let E::Subslice { base, .. } = &expr.kind {
                mark_place(base, &mut observable);
            }
        });
        Ok::<_, std::convert::Infallible>(())
    })
    .unwrap();
    let literal_aggregates = scalar_replace_literals(function, &definitions, &observable);
    let promotable_type = |ty: &Type| {
        matches!(
            ty,
            Type::Int(_) | Type::Bool | Type::Char | Type::Unit | Type::TraitRef(_)
        )
    };
    let promotable: Vec<_> = function
        .locals
        .iter()
        .zip(&observable)
        .map(|(local, &observable)| !observable && promotable_type(&local.ty))
        .collect();
    let stable: Vec<_> = definitions
        .iter()
        .zip(&promotable)
        .map(|(&count, &promotable)| count == 1 && promotable)
        .collect();
    // Preserve independent proof facts even when their runtime condition is
    // deleted below. Typed expression identities retain their original local
    // IDs until compaction; no source-text reconstruction is involved.
    let proof_edges: Vec<_> = proofs.iter().filter(|p|independently_verified && p.condition_is_pure).filter_map(|p| {
        let Terminator::Branch{condition,..}=&function.blocks.get(p.block)?.end else{return None};
        Some((p.block,condition.clone(),p.taken))
    }).collect();
    let entries = cfg_constant_entries(function, &promotable, &proof_edges);
    let mut environment = vec![None; function.locals.len()];
    let mut copy_users = HashMap::new();

    for (id, block) in function.blocks.iter_mut().enumerate() {
        block.instructions.retain(|instr| {
            !matches!(
                instr.kind,
                I::Assert(_)
                    | I::AssertProof(_)
                    | I::AssertMethodCoverage(_)
                    | I::ApplyContract { .. }
            )
        });
        if let Some(entry) = entries.as_ref().and_then(|entries| entries[id].as_ref()) {
            environment.copy_from_slice(entry);
        } else {
            environment.fill(None);
        }
        copy_users.clear();
        for instr in &mut block.instructions {
            match &mut instr.kind {
                I::Live(local, initializer) => {
                    if let Some(expr) = initializer {
                        fold(expr, &environment);
                    }
                    let known = initializer
                        .as_ref()
                        .and_then(|value| binding(value, &stable, promotable[*local]));
                    assign(*local, known, &mut environment, &mut copy_users);
                }
                I::Store { place, value, op } => {
                    fold_children(place, &environment);
                    fold(value, &environment);
                    if let E::Local(id) = place.kind {
                        if promotable[id]
                            && let Some(old) = environment[id]
                            && let Some(operation) = assignment_operation(*op)
                        {
                            let old = Expr {
                                kind: expression(old, place),
                                ty: place.ty.clone(),
                                span: place.span,
                            };
                            if let Some(result) = binary(operation, &old, value, &place.ty) {
                                value.kind = expression(result, value);
                                *op = AssignOp::Set;
                            }
                        }
                        let known = if *op == AssignOp::Set {
                            binding(value, &stable, promotable[id])
                        } else {
                            None
                        };
                        assign(id, known, &mut environment, &mut copy_users);
                    }
                }
                I::Eval(value) | I::Destroy(value) => fold(value, &environment),
                I::Trust(condition, _) => fold(condition, &environment),
                I::End(local) => {
                    assign(*local, None, &mut environment, &mut copy_users);
                }
                _ => unreachable!("proof instructions were erased"),
            }
        }
        match &mut block.end {
            Terminator::Branch { condition, yes, no } => {
                fold(condition, &environment);
                if let Ok(position) = proofs.binary_search_by_key(&id, |proof| proof.block) {
                    let proof = proofs[position];
                    if !proof.condition_is_pure && !discardable(condition) {
                        block.instructions.push(Instr {
                            span: condition.span,
                            kind: I::Eval(branch_evaluation(condition, proof.taken)),
                        });
                    }
                    block.end = Terminator::Goto(if proof.taken { *yes } else { *no });
                } else if let E::Bool(value) = condition.kind {
                    block.end = Terminator::Goto(if value { *yes } else { *no });
                }
            }
            Terminator::Return(value) => fold(value, &environment),
            _ => {}
        }
    }

    let reached = plan::reach(&function.blocks);
    for (block, reached) in function.blocks.iter_mut().zip(reached) {
        if !reached {
            block.instructions.clear();
            block.end = Terminator::Unreachable;
        }
    }
    one_wrap::reduce(function, &stable, &promotable, independently_verified, &proof_edges);
    range_narrow::narrow(function, &promotable, check, independently_verified, &proof_edges);
    let mut elidable = promotable;
    for id in literal_aggregates {
        elidable[id] = true;
    }
    eliminate_dead_locals(function, &elidable);
    let mut hoistable = stable.clone();
    // By-value plain integer record parameters are initialized, immutable
    // throughout the loop, and cannot be reached through an escaped address.
    // Only independent verification authorizes type-invariant field bounds.
    if independently_verified {
        for (id, local) in function.locals.iter().enumerate().take(function.signature.params.len()) {
            if definitions[id] == 1 && !observable[id]
                && let Type::Record(record) = &local.ty
                && record.enum_payloads.is_none() && record.enum_variant.is_none()
                && !record.unit_enum && record.prefix.is_none() && !record.scheduled_task
                && record.fields.iter().all(|f| matches!(f.ty, Type::Int(_)))
            {
                hoistable[id] = true;
            }
        }
    }
    loop_hoist::hoist(function, &hoistable);
    // Copy-local Ends are erased by compaction. Color after all proof-driven
    // passes, but before dropping these lexical lifetime boundaries.
    if ordinary_frame_reuse && let Some(colored)=super::frame_reuse::ordinary(function){*function=colored;}
    compact_locals(function);
    erase_signature(&mut function.signature);
    function.iteration_bound = None;
    promoted
}

// Conservative whole-CFG scalar constant facts. Every entry starts unknown;
// joins retain only equal facts on all reached incoming edges. Bounded work
// rejects optimization rather than using an incomplete fixed point.
fn eval_constant(e: &Expr, env: &[Option<Value>]) -> Option<Value> {
    if let Some(v) = value(e) {
        return Some(v);
    }
    match &e.kind {
        E::Local(id) => env[*id],
        E::Not(v) => match eval_constant(v, env)? {
            Value::Bool(x) => Some(Value::Bool(!x)),
            _ => None,
        },
        E::Neg(v) => match eval_constant(v, env)? {
            Value::Int(x) => safe_integer(x.checked_neg()?, &e.ty),
            _ => None,
        },
        E::IntCast(v) => match eval_constant(v, env)? {
            Value::Int(x) => safe_integer(x, &e.ty),
            Value::Char(ch) => safe_integer(ch as u32 as i128, &e.ty),
            _ => None,
        },
        E::Binary(op, a, b) => {
            let left = eval_constant(a, env)?;
            match (op, left) {
                (BinOp::And, Value::Bool(false)) => return Some(Value::Bool(false)),
                (BinOp::Or, Value::Bool(true)) => return Some(Value::Bool(true)),
                _ => {}
            }
            let right = eval_constant(b, env)?;
            let av = Expr {
                kind: expression(left, a),
                ty: a.ty.clone(),
                span: a.span,
            };
            let bv = Expr {
                kind: expression(right, b),
                ty: b.ty.clone(),
                span: b.span,
            };
            binary(*op, &av, &bv, &e.ty)
        }
        E::Static(storage) if !storage.mutable => match storage.initial {
            ScalarStatic::Int(n) if i32::try_from(n).is_ok() => Some(Value::Int(n)),
            ScalarStatic::Bool(v) => Some(Value::Bool(v)),
            ScalarStatic::Char(v) => Some(Value::Char(v)),
            _ => None,
        },
        E::Len(v) if matches!(v.kind, E::Local(_)) => {
            let t = match &v.ty {
                Type::Ptr { inner, .. } => inner.as_ref(),
                t => t,
            };
            match t {
                Type::Inline(_, n) => Some(Value::Int(*n as i128)),
                _ => None,
            }
        }
        _ => None,
    }
}
fn transfer_constants(instr: &Instr, env: &mut [Option<Value>], eligible: &[bool]) {
    match &instr.kind {
        I::Live(id, initializer) => {
            env[*id] = if eligible[*id] {
                initializer.as_ref().and_then(|e| eval_constant(e, env))
            } else {
                None
            };
        }
        I::Store { place, value, op } if matches!(place.kind, E::Local(_)) => {
            let E::Local(id) = place.kind else {
                unreachable!()
            };
            let known = if eligible[id] {
                if *op == AssignOp::Set {
                    eval_constant(value, env)
                } else if let (Some(op), Some(old), Some(new)) = (
                    assignment_operation(*op),
                    env[id],
                    eval_constant(value, env),
                ) {
                    let a = Expr {
                        kind: expression(old, place),
                        ty: place.ty.clone(),
                        span: place.span,
                    };
                    let b = Expr {
                        kind: expression(new, value),
                        ty: value.ty.clone(),
                        span: value.span,
                    };
                    binary(op, &a, &b, &place.ty)
                } else {
                    None
                }
            } else {
                None
            };
            env[id] = known;
        }
        I::End(id) => env[*id] = None,
        _ => {}
    }
}
fn refine_branch(
    condition: &Expr,
    taken: bool,
    env: &mut [Option<Value>],
    eligible: &[bool],
) -> bool {
    let (id, fact) = match &condition.kind {
        E::Local(id) if condition.ty == Type::Bool => (*id, Value::Bool(taken)),
        E::Not(inner) => return refine_branch(inner, !taken, env, eligible),
        E::Binary(op, a, b) if matches!(op, BinOp::Eq | BinOp::Ne) => {
            let equal = (*op == BinOp::Eq) == taken;
            let (id, known) = match (&a.kind, &b.kind) {
                (E::Local(id), _) => (*id, eval_constant(b, env)),
                (_, E::Local(id)) => (*id, eval_constant(a, env)),
                _ => return true,
            };
            match (equal, known) {
                (true, Some(v)) => (id, v),
                (false, Some(Value::Bool(v))) => (id, Value::Bool(!v)),
                _ => return true,
            }
        }
        _ => return true,
    };
    if !eligible[id] {
        return true;
    }
    if env[id].is_some_and(|old| old != fact) {
        return false;
    }
    env[id] = Some(fact);
    true
}
fn cfg_constant_entries(
    function: &Function,
    eligible: &[bool],
    proof_edges: &[(usize,Expr,bool)],
) -> Option<Vec<Option<Vec<Option<Value>>>>> {
    use std::collections::VecDeque;
    let blocks = function.blocks.len();
    let locals = eligible.len();
    if blocks < 3
        || blocks > 128
        || blocks.checked_mul(locals)? > 32768
        || !function
            .blocks
            .iter()
            .any(|b| matches!(b.end, Terminator::Branch { .. }))
    {
        return None;
    }
    let mut entries = vec![None; blocks];
    entries[0] = Some(vec![None; locals]);
    let mut queued = vec![false; blocks];
    queued[0] = true;
    let mut work = VecDeque::from([0]);
    let mut visits = 0usize;
    while let Some(id) = work.pop_front() {
        visits += 1;
        if visits > blocks.saturating_mul(16) {
            return None;
        }
        queued[id] = false;
        let mut state = entries[id].as_ref()?.clone();
        let b = &function.blocks[id];
        for instr in &b.instructions {
            transfer_constants(instr, &mut state, eligible);
        }
        let mut propagate = |target: usize, state: Vec<Option<Value>>| {
            let changed = if let Some(prior) = entries[target].as_mut() {
                let mut changed = false;
                for (before, after) in prior.iter_mut().zip(state) {
                    if before.is_some() && *before != after {
                        *before = None;
                        changed = true;
                    }
                }
                changed
            } else {
                entries[target] = Some(state);
                true
            };
            if changed && !queued[target] {
                queued[target] = true;
                work.push_back(target);
            }
        };
        match &b.end {
            Terminator::Goto(to) => propagate(*to, state),
            Terminator::Branch { condition, yes, no } => {
                if let Ok(at)=proof_edges.binary_search_by_key(&id,|p|p.0) {
                    let (_,original,taken)=&proof_edges[at];
                    if refine_branch(original,*taken,&mut state,eligible){propagate(if *taken{*yes}else{*no},state);}
                } else if let Some(Value::Bool(taken)) = eval_constant(condition, &state) {
                    propagate(if taken { *yes } else { *no }, state)
                } else {
                    let mut other = state.clone();
                    if refine_branch(condition, true, &mut other, eligible) {
                        propagate(*yes, other);
                    }
                    if refine_branch(condition, false, &mut state, eligible) {
                        propagate(*no, state);
                    }
                }
            }
            _ => {}
        }
    }
    Some(entries)
}

fn branch_evaluation(condition: &Expr, taken: bool) -> Expr {
    let (operation, succeeded) = match &condition.kind {
        E::Not(inner) => (inner.as_ref(), !taken),
        _ => (condition, taken),
    };
    if succeeded && let E::TryPush(array, item) = &operation.kind {
        // The verifier proves try_push succeeds on every reaching state
        // only when the existing buffer has spare capacity.
        return Expr {
            kind: E::PushWithinCapacity(array.clone(), item.clone()),
            ty: Type::Bool,
            span: operation.span,
        };
    }
    condition.clone()
}

pub(super) fn erase_signature(signature: &mut Signature) {
    signature.requires.clear();
    signature.ensures.clear();
    signature.inferred_origins.clear();
    signature.permission_frame = None;
    signature.call_permissions = None;
    signature.call_memory = None;
    signature.call_write_footprint = None;
}

fn assigned_local(instr: &Instr) -> Option<usize> {
    match &instr.kind {
        I::Live(id, Some(_)) => Some(*id),
        I::Store {
            place: Expr {
                kind: E::Local(id), ..
            },
            ..
        } => Some(*id),
        _ => None,
    }
}

fn assignment_operation(op: AssignOp) -> Option<BinOp> {
    Some(match op {
        AssignOp::Set => return None,
        AssignOp::Add => BinOp::Add,
        AssignOp::Sub => BinOp::Sub,
        AssignOp::Mul => BinOp::Mul,
        AssignOp::Div => BinOp::Div,
        AssignOp::Rem => BinOp::Rem,
    })
}

fn mark_place(place: &Expr, observable: &mut [bool]) {
    match &place.kind {
        E::Local(id) => observable[*id] = true,
        E::Field(base, _) | E::Index(base, _) => mark_place(base, observable),
        _ => {}
    }
}

fn scalar_replace_literals(
    function: &mut Function,
    definitions: &[u32],
    observable: &[bool],
) -> Vec<usize> {
    let mut literals = HashMap::new();
    for block in &function.blocks {
        for instr in &block.instructions {
            let I::Live(id, Some(initializer)) = &instr.kind else {
                continue;
            };
            if definitions[*id] != 1 || observable[*id] || !initializer.ty.is_copy() {
                continue;
            }
            let values: Option<Vec<_>> = match &initializer.kind {
                E::Array(items) if items.len() <= 16 => items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| value(item).map(|value| (i, value)))
                    .collect(),
                E::Record(fields) if fields.len() <= 16 => fields
                    .iter()
                    .map(|(i, item)| value(item).map(|value| (*i, value)))
                    .collect(),
                _ => None,
            };
            if let Some(values) = values {
                literals.insert(*id, values);
            }
        }
    }
    if !literals.is_empty() {
        plan::visit_roots(function, &mut |expr| {
            replace_projection(expr, &literals);
            Ok::<_, std::convert::Infallible>(())
        })
        .unwrap();
    }
    literals.into_keys().collect()
}

fn replace_projection(expr: &mut Expr, literals: &HashMap<usize, Vec<(usize, Value)>>) {
    plan::children_mut(expr, |child| {
        replace_projection(child, literals);
        Ok::<_, std::convert::Infallible>(())
    })
    .unwrap();
    let (base, field) = match &expr.kind {
        E::Field(base, field) => (base, *field),
        E::Index(base, index) => match value(index) {
            Some(Value::Int(index)) if index >= 0 => (base, index as usize),
            _ => return,
        },
        _ => return,
    };
    if let E::Local(id) = base.kind
        && let Some(fields) = literals.get(&id)
        && let Some((_, value)) = fields.iter().find(|(index, _)| *index == field)
    {
        expr.kind = expression(*value, expr);
    }
}

fn visit(expr: &mut Expr, action: &mut impl FnMut(&mut Expr)) {
    action(expr);
    plan::children_mut(expr, |child| {
        visit(child, action);
        Ok::<_, std::convert::Infallible>(())
    })
    .unwrap();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Value {
    Int(i128),
    Bool(bool),
    Char(char),
    Unit,
    Copy(usize),
}

fn assign(
    id: usize,
    known: Option<Value>,
    environment: &mut [Option<Value>],
    users: &mut HashMap<usize, Vec<usize>>,
) {
    if let Some(dependents) = users.remove(&id) {
        for dependent in dependents {
            if matches!(environment[dependent], Some(Value::Copy(source)) if source == id) {
                environment[dependent] = None;
            }
        }
    }
    environment[id] = known.filter(|known| !matches!(known, Value::Copy(source) if *source == id));
    if let Some(Value::Copy(source)) = environment[id] {
        users.entry(source).or_default().push(id);
    }
}

fn binding(expr: &Expr, stable: &[bool], promotable: bool) -> Option<Value> {
    if !promotable {
        return None;
    }
    value(expr).or_else(|| match expr.kind {
        E::Local(id) if stable[id] => Some(Value::Copy(id)),
        _ => None,
    })
}

fn value(expr: &Expr) -> Option<Value> {
    Some(match &expr.kind {
        E::Int(n) if matches!(expr.ty, Type::Int(_)) => Value::Int((*n).try_into().ok()?),
        E::Neg(inner)
            if matches!(expr.ty, Type::Int(_))
                && let E::Int(n) = inner.kind =>
        {
            Value::Int(i128::try_from(n).ok()?.checked_neg()?)
        }
        E::Bool(b) => Value::Bool(*b),
        E::Char(c) => Value::Char(*c),
        E::Unit => Value::Unit,
        _ => return None,
    })
}

fn expression(value: Value, target: &Expr) -> E {
    match value {
        Value::Int(n) if n < 0 => E::Neg(Box::new(Expr {
            kind: E::Int(n.unsigned_abs()),
            ty: target.ty.clone(),
            span: target.span,
        })),
        Value::Int(n) => E::Int(n as u128),
        Value::Bool(b) => E::Bool(b),
        Value::Char(c) => E::Char(c),
        Value::Unit => E::Unit,
        Value::Copy(id) => E::Local(id),
    }
}

fn fold_children(expr: &mut Expr, environment: &[Option<Value>]) {
    plan::children_mut(expr, |child| {
        fold(child, environment);
        Ok::<_, std::convert::Infallible>(())
    })
    .unwrap();
}

fn fold(expr: &mut Expr, environment: &[Option<Value>]) {
    if let E::InlineC(block) = &mut expr.kind {
        erase_signature(&mut block.contract);
    }
    fold_children(expr, environment);
    let result = match &expr.kind {
        E::Local(id) => environment[*id],
        // Addresses of Hue statics cannot be observed. Keep large immediates
        // in shared backing instead of duplicating them across instructions.
        E::Static(storage) if !storage.mutable => match storage.initial {
            ScalarStatic::Int(n) if i32::try_from(n).is_ok() => Some(Value::Int(n)),
            ScalarStatic::Bool(value) => Some(Value::Bool(value)),
            ScalarStatic::Char(value) => Some(Value::Char(value)),
            _ => None,
        },
        E::Not(inner) if let Some(Value::Bool(value)) = value(inner) => Some(Value::Bool(!value)),
        E::Neg(inner) => integer_unary(expr, inner),
        E::IntCast(inner) => match value(inner) {
            Some(Value::Int(number)) => safe_integer(number, &expr.ty),
            Some(Value::Char(ch)) => safe_integer(ch as u32 as i128, &expr.ty),
            _ => None,
        },
        E::Binary(op, left, right) => binary(*op, left, right, &expr.ty),
        E::Len(inner) if matches!(inner.kind, E::Local(_)) => {
            let array = match &inner.ty {
                Type::Ptr { inner, .. } => inner,
                ty => ty,
            };
            match array {
                Type::Inline(_, n) => Some(Value::Int(*n as i128)),
                _ => None,
            }
        }
        _ => None,
    };
    if let Some(result) = result {
        expr.kind = expression(result, expr);
    }
}

fn safe_integer(n: i128, ty: &Type) -> Option<Value> {
    let Type::Int(int) = ty else {
        return None;
    };
    let (min, max) = int.limits();
    (min <= n && n <= max).then_some(Value::Int(n))
}

fn integer_unary(expr: &Expr, inner: &Expr) -> Option<Value> {
    let Value::Int(n) = value(inner)? else {
        return None;
    };
    safe_integer(n.checked_neg()?, &expr.ty)
}

fn binary(op: BinOp, left: &Expr, right: &Expr, ty: &Type) -> Option<Value> {
    use BinOp::*;
    let left = value(left)?;
    match (op, left) {
        (And, Value::Bool(false)) => return Some(Value::Bool(false)),
        (Or, Value::Bool(true)) => return Some(Value::Bool(true)),
        _ => {}
    }
    let right = value(right)?;
    Some(match (left, right) {
        (Value::Int(a), Value::Int(b)) => match op {
            Add => safe_integer(a.checked_add(b)?, ty)?,
            Sub => safe_integer(a.checked_sub(b)?, ty)?,
            Mul => safe_integer(a.checked_mul(b)?, ty)?,
            Div => safe_integer(a.checked_div(b)?, ty)?,
            Rem if a < 0 && b == -1 && !matches!(ty, Type::Int(int) if a > int.limits().0) => {
                return None;
            }
            Rem => safe_integer(a.checked_rem(b)?, ty)?,
            _ => Value::Bool(compare(op, a, b)?),
        },
        (Value::Bool(a), Value::Bool(b)) => Value::Bool(match op {
            And => a && b,
            Or => a || b,
            _ => compare(op, a, b)?,
        }),
        (Value::Char(a), Value::Char(b)) => Value::Bool(compare(op, a, b)?),
        _ => return None,
    })
}

fn compare<T: Ord>(op: BinOp, a: T, b: T) -> Option<bool> {
    use BinOp::*;
    Some(match op {
        Eq => a == b,
        Ne => a != b,
        Lt => a < b,
        Le => a <= b,
        Gt => a > b,
        Ge => a >= b,
        _ => return None,
    })
}

fn discardable(expr: &Expr) -> bool {
    // Keep effectful operations, memory reads and potential traps. In
    // particular a dead result does not erase an external or indirect call.
    if expr.ty.needs_drop() {
        return false;
    }
    match &expr.kind {
        E::Local(_) | E::Int(_) | E::Bool(_) | E::Unit | E::Char(_) | E::Text(_) | E::AssetBytes(_) => true,
        E::Record(fields) => fields.iter().all(|(_, field)| value(field).is_some()),
        E::Array(items) => items.iter().all(|item| value(item).is_some()),
        E::PackTraitRef { reference, .. } => {
            matches!(&reference.kind, E::Borrow { raw: false, mutable: false, place } if matches!(place.kind, E::Local(_)))
        }
        _ => false,
    }
}

fn eliminate_dead_locals(function: &mut Function, promotable: &[bool]) {
    let mut reads = vec![false; promotable.len()];
    let mut note = |expr: &mut Expr| {
        visit(expr, &mut |expr| {
            if let E::Local(id) = expr.kind {
                reads[id] = true;
            }
        })
    };
    for block in &mut function.blocks {
        for instr in &mut block.instructions {
            match &mut instr.kind {
                I::Live(_, Some(expr)) | I::Eval(expr) | I::Destroy(expr) | I::Trust(expr, _) => {
                    note(expr)
                }
                I::Store { place, value, op } => {
                    if *op != AssignOp::Set || !matches!(place.kind, E::Local(_)) {
                        note(place);
                    }
                    note(value);
                }
                _ => {}
            }
        }
        match &mut block.end {
            Terminator::Branch { condition, .. } | Terminator::Return(condition) => note(condition),
            _ => {}
        }
    }
    for block in &mut function.blocks {
        // A later direct store kills an older value on this block. An
        // address-exposed local is never eligible, even across a known call.
        let mut overwritten = vec![false; promotable.len()];
        for instr in block.instructions.iter_mut().rev() {
            let assignment = match &mut instr.kind {
                I::Live(id, Some(rhs)) => Some((*id, rhs)),
                I::Store {
                    place:
                        Expr {
                            kind: E::Local(id), ..
                        },
                    value,
                    op: AssignOp::Set,
                } => Some((*id, value)),
                _ => None,
            };
            if let Some((id, rhs)) = assignment {
                if promotable[id] {
                    if !reads[id] || overwritten[id] {
                        let unit = Expr {
                            kind: E::Unit,
                            ty: Type::Unit,
                            span: instr.span,
                        };
                        overwritten[id] = true;
                        observe_read(rhs, &mut overwritten);
                        instr.kind = I::Eval(std::mem::replace(rhs, unit));
                        continue;
                    }
                    overwritten[id] = true;
                }
                observe_read(rhs, &mut overwritten);
            } else {
                match &mut instr.kind {
                    I::Store { place, value, .. } => {
                        observe_read(value, &mut overwritten);
                        observe_read(place, &mut overwritten);
                    }
                    I::Eval(value) | I::Destroy(value) => observe_read(value, &mut overwritten),
                    _ => {}
                }
            }
        }
        block.instructions.retain(|instr| !matches!(&instr.kind, I::Eval(value) if !value.ty.needs_drop() && discardable(value)));
    }
}

fn compact_locals(function: &mut Function) {
    let mut used = vec![false; function.locals.len()];
    used[..function.signature.params.len()].fill(true);
    for block in &function.blocks {
        for instruction in &block.instructions {
            match instruction.kind {
                I::Live(id, Some(_)) => used[id] = true,
                I::End(id) if function.locals[id].ty.needs_drop() || matches!(function.locals[id].ty, Type::DataArray(..)) => used[id] = true,
                _ => {}
            }
        }
    }
    plan::visit_roots(function, &mut |expr| {
        visit(expr, &mut |expr| {
            if let E::Local(id) = expr.kind {
                used[id] = true;
            }
        });
        Ok::<_, std::convert::Infallible>(())
    })
    .unwrap();
    for block in &mut function.blocks {
        block.instructions.retain(|instr| match instr.kind {
            I::End(id) => function.locals[id].ty.needs_drop() || matches!(function.locals[id].ty, Type::DataArray(..)),
            I::Live(id, None) => used[id],
            _ => true,
        });
    }
    if used.iter().all(|&keep| keep) {
        return;
    }
    let mut next = 0;
    let ids: Vec<_> = used
        .iter()
        .map(|&keep| {
            if keep {
                let id = next;
                next += 1;
                id
            } else {
                usize::MAX
            }
        })
        .collect();
    for block in &mut function.blocks {
        for instr in &mut block.instructions {
            if let I::Live(id, _) | I::End(id) = &mut instr.kind {
                *id = ids[*id];
            }
        }
    }
    plan::visit_roots(function, &mut |expr| {
        visit(expr, &mut |expr| {
            if let E::Local(id) = &mut expr.kind {
                *id = ids[*id];
            }
        });
        Ok::<_, std::convert::Infallible>(())
    })
    .unwrap();
    let mut keep = used.into_iter();
    function.locals.retain(|_| keep.next().unwrap());
}

fn observe_read(expr: &mut Expr, overwritten: &mut [bool]) {
    visit(expr, &mut |expr| {
        if let E::Local(id) = expr.kind {
            overwritten[id] = false;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_folding_does_not_compare_float_bit_patterns() {
        let float = |value: f64| Expr {
            kind: E::Int(u128::from(value.to_bits())),
            ty: Type::CFloat(64),
            span: Default::default(),
        };
        let zero = float(0.0);
        let negative_zero = float(-0.0);
        assert!(binary(BinOp::Eq, &zero, &negative_zero, &Type::Bool).is_none());
    }
}
