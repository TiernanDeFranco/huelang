//! Induction for a strict, unit-step usize loop with a stable upper bound.
//!
//! This transfer summarizes one specific typed control-flow shape. User
//! invariants are checked on entry and on the symbolic back edge.

use super::{
    Checker, Contents, MAX_BLOCK_STATES, MAX_FUNCTION_STATES, Number, State, Value, assume_less,
    branches::Observation, expression_has_no_calls, is_read_only, local_root, peek_number,
};
use crate::{
    ir::{Expr, ExprKind as E, Function, InstrKind as I, Terminator as T, Type},
    syntax::{AssignOp, BinOp},
};

pub(super) enum Transition {
    Exit(usize),
    Stop,
}

struct CountedLoop<'a> {
    counter: usize,
    index: &'a Expr,
    bound: &'a Expr,
    condition: &'a Expr,
    body: usize,
    step: Option<usize>,
    exit: usize,
    written_array: Option<usize>,
    float_accumulator: Option<usize>,
}

impl<'a> CountedLoop<'a> {
    // The guard supplies the lower bound. Require the upper bound explicitly
    // and check it on entry and on the back edge. The decrement must precede
    // the only array operation, with no other exits, calls or side effects.
    fn reverse_copy(function: &'a Function, head: usize) -> Option<Self> {
        let header = &function.blocks[head];
        let T::Branch {
            condition,
            yes: body,
            no: exit,
        } = &header.end
        else {
            return None;
        };
        let E::Binary(BinOp::Gt, index, zero) = &condition.kind else {
            return None;
        };
        let E::Local(counter) = index.kind else {
            return None;
        };
        if index.ty != Type::USIZE
            || !function.locals.get(counter)?.mutable
            || !matches!(zero.kind, E::Int(0))
            || head == *body
            || head == *exit
            || *body == *exit
        {
            return None;
        }
        let [invariant] = header.instructions.as_slice() else {
            return None;
        };
        let I::Assert(Expr {
            kind: E::Binary(BinOp::Le, lhs, bound),
            ..
        }) = &invariant.kind
        else {
            return None;
        };
        let E::Len(view) = &bound.kind else {
            return None;
        };
        let E::Local(dest) = view.kind else {
            return None;
        };
        if !matches!(lhs.kind, E::Local(id) if id == counter)
            || !matches!(&view.ty, Type::Ptr { mutable: true, inner }
                if matches!(inner.as_ref(), Type::Slice(ty) if super::prefix::copy_element(ty)))
        {
            return None;
        }
        let block = &function.blocks[*body];
        let [decrement, copy] = block.instructions.as_slice() else {
            return None;
        };
        if block.end != T::Goto(head)
            || !matches!(&decrement.kind, I::Store { place, value, op: AssignOp::Sub }
                if matches!(place.kind, E::Local(id) if id == counter)
                    && matches!(value.kind, E::Int(1)))
        {
            return None;
        }
        let I::Store {
            place,
            value,
            op: AssignOp::Set,
        } = &copy.kind
        else {
            return None;
        };
        let E::Index(src, _) = &value.kind else {
            return None;
        };
        let E::Local(source) = src.kind else {
            return None;
        };
        if !element_index(place, Some(dest), counter)
            || !element_index(value, Some(source), counter)
        {
            return None;
        }
        Some(Self {
            counter,
            index,
            bound,
            condition,
            body: *body,
            step: None,
            exit: *exit,
            written_array: Some(dest),
            float_accumulator: None,
        })
    }

    fn recognize(function: &'a Function, head: usize) -> Option<Self> {
        let header = &function.blocks[head];
        let T::Branch {
            condition,
            yes: body,
            no: exit,
        } = &header.end
        else {
            return None;
        };
        let E::Binary(BinOp::Lt, index, bound) = &condition.kind else {
            return None;
        };
        let E::Local(counter) = index.kind else {
            return None;
        };
        if index.ty != Type::USIZE || !function.locals.get(counter)?.mutable {
            return None;
        }
        let (length_of, trait_slice, mutable_scalar_slice) = match &bound.kind {
            E::Local(id) if bound.ty == Type::USIZE && !function.locals.get(*id)?.mutable => {
                (None, false, false)
            }
            E::Len(view) => {
                let E::Local(local) = view.kind else {
                    return None;
                };
                let Type::Ptr { inner, mutable } = &view.ty else {
                    return None;
                };
                match inner.as_ref() {
                    Type::Slice(element)
                        if matches!(**element, Type::Int(_) | Type::CFloat(32))
                            || *mutable && super::prefix::copy_element(element) =>
                    {
                        (Some(local), false, *mutable)
                    }
                    Type::Slice(element) if !*mutable && matches!(**element, Type::TraitRef(_)) => {
                        (Some(local), true, false)
                    }
                    _ => return None,
                }
            }
            _ => return None,
        };
        // Invariants may name the counter and the same stable bound, or
        // report a tighter relation through an ordinary checked assertion
        // outside this narrowly summarized loop shape.
        // A lowered range loop binds its immutable index from the hidden counter.
        let (range_binder, invariants) = match header.instructions.as_slice() {
            [binding, invariants @ ..] => match &binding.kind {
                I::Live(id, Some(value))
                    if matches!(value.kind, E::Local(local) if local == counter)
                        && value.ty == Type::USIZE
                        && !function.locals.get(*id)?.mutable =>
                {
                    (Some(*id), invariants)
                }
                _ => (None, header.instructions.as_slice()),
            },
            [] => (None, header.instructions.as_slice()),
        };
        if !invariants
            .iter()
            .all(|instruction| match &instruction.kind {
                I::Assert(Expr {
                    kind: E::Binary(BinOp::Le, left, right),
                    ..
                }) => {
                    matches!(left.kind, E::Local(id) if id == counter) && same_bound(right, bound)
                }
                _ => false,
            })
        {
            return None;
        }
        if head == *body || head == *exit || *body == *exit {
            return None;
        }
        let body_block = &function.blocks[*body];
        let T::Goto(next) = body_block.end else {
            return None;
        };
        let (increment, operations, element_binding, step) = if next == head {
            let (increment, operations) = body_block.instructions.split_last()?;
            (increment, operations, None, None)
        } else {
            if !(trait_slice || mutable_scalar_slice || range_binder.is_some())
                || next == *body
                || next == *exit
            {
                return None;
            }
            let step_block = &function.blocks[next];
            let [increment] = step_block.instructions.as_slice() else {
                return None;
            };
            if step_block.end != T::Goto(head) {
                return None;
            }
            if let Some(binder) = range_binder {
                let (end, operations) = body_block.instructions.split_last()?;
                if !matches!(end.kind, I::End(id) if id == binder) {
                    return None;
                }
                (increment, operations, None, Some(next))
            } else {
                let [binding, operations @ .., end] = body_block.instructions.as_slice() else {
                    return None;
                };
                let I::Live(element, Some(value)) = &binding.kind else {
                    return None;
                };
                let indexed_binding = if trait_slice {
                    descriptor_index(value, length_of, counter)
                } else {
                    matches!(&value.kind, E::Borrow { mutable: true, raw: false, place }
                    if element_index(place, length_of, counter))
                };
                if !matches!(end.kind, I::End(id) if id == *element) || !indexed_binding {
                    return None;
                }
                (increment, operations, Some(*element), Some(next))
            }
        };
        if range_binder.is_some() && step.is_none() {
            return None;
        }
        if !matches!(
            &increment.kind,
            I::Store { place, value, op: AssignOp::Add }
                if matches!(place.kind, E::Local(id) if id == counter)
                    && matches!(value.kind, E::Int(1))
        ) {
            return None;
        }
        let mut written_array = None;
        let mut float_accumulator = None;
        let mut range_temporaries = Vec::new();
        for operation in operations {
            match &operation.kind {
                I::Live(id, Some(value))
                    if range_binder.is_some()
                        && !function.locals.get(*id)?.mutable
                        && matches!(value.ty, Type::Int(_) | Type::CFloat(32))
                        && is_read_only(value)
                        && expression_has_no_calls(value) =>
                {
                    range_temporaries.push(*id);
                }
                I::End(id) if range_temporaries.last() == Some(id) => {
                    range_temporaries.pop();
                }
                I::AssertProof(proof) if is_read_only(proof) && expression_has_no_calls(proof) => {}
                I::Eval(Expr {
                    kind: E::CallTrait { receiver, args, .. },
                    ..
                }) if trait_slice
                    && args
                        .iter()
                        .all(|arg| is_read_only(arg) && expression_has_no_calls(arg))
                    && if let Some(element) = element_binding {
                        matches!(receiver.kind, E::Local(id) if id == element)
                    } else {
                        descriptor_index(receiver, length_of, counter)
                    } => {}
                // Initialized f32 values are opaque to the verifier. A checked
                // update from read-only expressions preserves that abstraction
                // at every iteration, independent of the floating-point result.
                I::Store {
                    place,
                    value,
                    op: AssignOp::Set,
                } if range_binder.is_some()
                    && float_accumulator.is_none()
                    && written_array.is_none()
                    && place.ty == Type::CFloat(32)
                    && value.ty == place.ty
                    && matches!(place.kind, E::Local(id) if function.locals[id].mutable)
                    && is_read_only(value)
                    && expression_has_no_calls(value) =>
                {
                    let E::Local(id) = place.kind else {
                        unreachable!()
                    };
                    float_accumulator = Some(id);
                }
                I::Store {
                    place,
                    value,
                    op: AssignOp::Set,
                } if !trait_slice
                    && written_array.is_none()
                    && float_accumulator.is_none()
                    && (matches!(place.ty, Type::Int(_) | Type::CFloat(32))
                        || range_binder.is_none() && super::prefix::copy_element(&place.ty))
                    && is_read_only(value)
                    && expression_has_no_calls(value) =>
                {
                    let through_element = mutable_scalar_slice
                        && matches!(&place.kind, E::Deref(pointer)
                            if matches!(pointer.kind, E::Local(id) if Some(id) == element_binding));
                    let array = if let Some(binder) = range_binder {
                        let E::Index(array, _) = &place.kind else {
                            return None;
                        };
                        let E::Local(array_id) = array.kind else {
                            return None;
                        };
                        if !matches!(&array.ty, Type::Ptr { inner, mutable: true }
                            if matches!(inner.as_ref(), Type::Slice(_)))
                            || !element_index(place, Some(array_id), binder)
                        {
                            return None;
                        }
                        array_id
                    } else {
                        if !through_element && !element_index(place, length_of, counter) {
                            return None;
                        }
                        length_of?
                    };
                    written_array = Some(array);
                }
                _ => return None,
            }
        }
        if !range_temporaries.is_empty() {
            return None;
        }
        Some(Self {
            counter,
            index,
            bound,
            condition,
            body: *body,
            step,
            exit: *exit,
            written_array,
            float_accumulator,
        })
    }
}

// A write-only destination is not an ordinary initialized slice. Admit only
// a straight path to one counted loop and a unit or count return. The existing loop
// transfer proves each actual store, bounds, arithmetic and back edge. No
// other instruction can inspect, alias or expose the output before that proof.
pub(super) fn initializes_view(function: &Function, dest: usize) -> bool {
    let T::Goto(head) = function.blocks[0].end else {
        return false;
    };
    let Some(plan) = CountedLoop::recognize(function, head) else {
        return false;
    };
    if plan.written_array != Some(dest)
        || plan.step.is_some()
        || head == 0
        || plan.body == 0
        || plan.exit == 0
    {
        return false;
    }
    let entry = &function.blocks[0].instructions;
    if entry.len() != 1
        || !matches!(&entry[0].kind,
        I::Live(id, Some(Expr {kind:E::Int(0), ..})) if *id == plan.counter)
    {
        return false;
    }
    // The destination stays write-only. An indexed input read is permitted
    // only on the separate immutable parameter, with bounds checked by the
    // normal symbolic iteration (i < dst.len() <= src.len()).
    let source = function
        .signature
        .params
        .iter()
        .position(|p| matches!(p.ty, Type::Ptr { mutable: false, .. }));
    fn numeric(expr: &Expr, source: Option<usize>, counter: usize) -> bool {
        matches!(expr.ty, Type::Int(_))
            && match &expr.kind {
                E::Int(_) | E::Local(_) => true,
                E::Index(..) => source.is_some() && element_index(expr, source, counter),
                E::Neg(x) | E::IntCast(x) => numeric(x, source, counter),
                E::Binary(_, a, b) | E::IntBits(_, a, b) => {
                    numeric(a, source, counter) && numeric(b, source, counter)
                }
                _ => false,
            }
    }
    let body = &function.blocks[plan.body].instructions;
    let exit = &function.blocks[plan.exit];
    body.len() == 2
        && matches!(&body[0].kind, I::Store { value, .. } if numeric(value, source, plan.counter)
            || source.is_some() && super::prefix::copy_element(&value.ty)
                && element_index(value, source, plan.counter))
        && exit.instructions.iter().all(|i| match &i.kind {
            I::End(_) | I::Live(_, Some(Expr { kind: E::Unit, .. })) => true,
            I::Live(_, Some(expr)) => numeric(expr, None, plan.counter),
            _ => false,
        })
        && matches!(
            &exit.end,
            T::Return(Expr {
                kind: E::Unit | E::Local(_),
                ..
            })
        )
}

fn descriptor_index(expr: &Expr, view: Option<usize>, counter: usize) -> bool {
    matches!(expr.ty, Type::TraitRef(_)) && element_index(expr, view, counter)
}

fn element_index(expr: &Expr, view: Option<usize>, counter: usize) -> bool {
    matches!(&expr.kind, E::Index(array, index)
        if matches!(array.kind, E::Local(id) if Some(id) == view)
            && matches!(index.kind, E::Local(id) if id == counter))
}

fn same_bound(left: &Expr, right: &Expr) -> bool {
    let local = |expr: &Expr| match expr.kind {
        E::Local(id) => Some(id),
        _ => None,
    };
    match (&left.kind, &right.kind) {
        (E::Local(a), E::Local(b)) => a == b,
        (E::Len(a), E::Len(b)) => local(a).is_some() && local(a) == local(b),
        _ => false,
    }
}

pub(super) fn summarize(
    checker: &mut Checker<'_>,
    function: &Function,
    head: usize,
    state: &mut State,
    observation: &mut Observation,
) -> Option<Transition> {
    if checker.stage.is_some() || checker.report.states >= MAX_FUNCTION_STATES {
        return None;
    }
    let (plan, reverse) = match CountedLoop::recognize(function, head) {
        Some(forward) => (forward, false),
        None => (CountedLoop::reverse_copy(function, head)?, true),
    };
    let original = peek_number(state, plan.index)?;
    let start = if reverse { 0 } else { original.singleton()? };
    let limit = peek_number(state, plan.bound)?;
    // Keep the existing point-by-point proof for short loops. Its exact
    // values and branches can be more useful to callers and optimization.
    if limit.max - start <= MAX_BLOCK_STATES as i128 || !state.less_or_equal(&original, &limit) {
        return None;
    }
    let mut header = state.clone();
    if let Some(local) = plan.float_accumulator {
        let root = local_root(&header, local)?;
        if !matches!(
            header.roots[root].contents,
            Contents::Live(Value::ForeignFloat)
        ) {
            return None;
        }
        header.forget_instances(&super::Place::root(root));
    }
    if let Some(local) = plan.written_array {
        let root = local_root(&header, local)?;
        let Contents::Live(Value::Pointer(view)) = &header.roots[root].contents else {
            return None;
        };
        // A checked window has a stable extent. Its writes can affect any
        // alias into the backing array, even through a different window.
        if !view.place.selectors.is_empty() {
            return None;
        }
        let array = view.place.root;
        if !matches!(
            header.roots[array].contents,
            Contents::Live(Value::AbstractArray(_))
        ) {
            return None;
        }
        // A lowered range binds a stable endpoint, but it need not cover every
        // slot. Only the exact zero-to-length while shape may publish fresh
        // output as fully initialized; range stores need ordinary storage.
        if (plan.step.is_some() || reverse || view.place.window.is_some())
            && header.roots[array].initialization != super::prefix::Initialization::Ordinary
        {
            return None;
        }
        header.forget_instances(&super::Place::root(array));
        header.invalidate_written_text(&super::Place::root(array), plan.condition.span);
        header.roots[array].stable_reads = false;
        header.reads.retain(|read| read.array != array);
    }
    let root = local_root(&header, plan.counter)?;
    let mut counter = Value::Int(Number {
        min: start,
        max: limit.max,
        symbol: None,
    });
    header.forget_instances(&super::Place::root(root));
    header.track_number(plan.condition.span, &mut counter);
    header.roots[root].contents = Contents::Live(counter);
    header.feasible = false;
    let index = peek_number(&header, plan.index)?;
    if !assume_less(&mut header, &index, &limit, 0) {
        return None;
    }
    let invariants = &function.blocks[head].instructions;
    if invariants
        .iter()
        .any(|invariant| checker.instruction(state, invariant).is_err())
        || invariants
            .iter()
            .any(|invariant| checker.instruction(&mut header, invariant).is_err())
        || checker.eval(&mut header, plan.condition).is_err()
    {
        return Some(Transition::Stop);
    }

    // The symbolic body runs only under the true guard. Every instruction
    // still passes through the ordinary memory and arithmetic verifier.
    let mut iteration = header.clone();
    if checker.assume(&mut iteration, plan.condition, true) {
        checker.report.states += 1;
        let mut body = function.blocks[plan.body].instructions.iter();
        if reverse {
            let decrement = body.next().expect("recognized reverse step");
            if checker.instruction(&mut iteration, decrement).is_err() {
                return Some(Transition::Stop);
            }
            // 0 < i <= bound, so the checked i -= 1 gives i < bound.
            // Verify the source extent separately, including for aliases.
            let next = peek_number(&iteration, plan.index).expect("checked decrement");
            if !assume_less(&mut iteration, &next, &limit, 1) {
                checker.unsupported(
                    &iteration,
                    decrement.span,
                    "The reverse step must stay below the destination length.",
                );
                return Some(Transition::Stop);
            }
        }
        if body
            .chain(
                plan.step
                    .into_iter()
                    .flat_map(|step| &function.blocks[step].instructions),
            )
            .any(|instruction| checker.instruction(&mut iteration, instruction).is_err())
        {
            return Some(Transition::Stop);
        }
        let successor = peek_number(&iteration, plan.index).expect("checked scalar update");
        // A forward cursor advanced once from below the stable bound.
        // A reverse cursor already has its strictly smaller bound.
        if !reverse && !assume_less(&mut iteration, &successor, &limit, 0) {
            checker.unsupported(
                &iteration,
                plan.condition.span,
                "The symbolic loop back edge could not preserve its counter bounds.",
            );
            return Some(Transition::Stop);
        }
        if invariants
            .iter()
            .any(|invariant| checker.instruction(&mut iteration, invariant).is_err())
        {
            return Some(Transition::Stop);
        }
    }
    // Preserve the runtime guard. The summary checks both edges, and branch
    // facts taken from just the exit state must never delete this loop.
    observation.observe(None);
    if checker.assume(&mut header, plan.condition, false) {
        if let Some(local) = plan.written_array {
            let binding = local_root(&header, local)?;
            if let Contents::Live(Value::Pointer(view)) = &header.roots[binding].contents {
                let array = view.place.root;
                if header.roots[array].initialization == super::prefix::Initialization::Output {
                    // The checked body writes exactly slot i before i += 1.
                    // Starting at zero, the initialized frontier therefore
                    // advances to i+1 on each back edge; at exit i == len.
                    // A zero-length view is covered without any iteration.
                    debug_assert_eq!(start, 0);
                    header.roots[array].initialization = super::prefix::Initialization::Ordinary;
                }
            }
        }
        *state = header;
        Some(Transition::Exit(plan.exit))
    } else {
        Some(Transition::Stop)
    }
}
