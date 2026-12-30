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
    written_arrays: [Option<usize>; 2],
    float_accumulator: Option<usize>,
}

// Finite shape of initialization-only floating data. No numerical invariant,
// pointer, ownership, discriminant or initialized-prefix facts may be dropped.
fn plain_float(ty: &Type) -> bool {
    match ty {
        Type::CFloat(32 | 64) => true,
        Type::Record(record) => {
            record.invariants.is_empty()
                && record.enum_payloads.is_none()
                && !record.fields.is_empty()
                && record
                    .fields
                    .iter()
                    .all(|f| matches!(f.ty, Type::CFloat(32 | 64)))
        }
        _ => false,
    }
}
// The new multi-view path excludes all enum variants as well as the
// existing invariant/owner/pointer restrictions.
fn plain_two_writer_float(ty: &Type) -> bool {
    plain_float(ty) && !matches!(ty, Type::Record(record) if record.enum_variant.is_some())
}
// Plain initialized integer records have the same abstract-array storage
// model as scalar integer elements: the loop header forgets written-array
// instances and read facts. Each arbitrary iteration still verifies every
// arithmetic or bit operation. Do not extend the float accumulator case.
fn plain_integer_record(ty: &Type) -> bool {
    matches!(ty,Type::Record(record) if record.invariants.is_empty()
        && record.enum_payloads.is_none() && record.enum_variant.is_none()
        && (2..=4).contains(&record.fields.len())
        && record.fields.iter().all(|field|matches!(field.ty,Type::Int(_))))
}
fn initialized_float(value: &Value) -> bool {
    match value {
        Value::ForeignFloat(_) => true,
        Value::Record(fields) => {
            !fields.is_empty() && fields.iter().all(|f| matches!(f, Value::ForeignFloat(_)))
        }
        _ => false,
    }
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
            written_arrays: [Some(dest), None],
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
        let mut written_arrays: [Option<usize>; 2] = [None, None];
        let mut float_accumulator = None;
        let mut range_temporaries = Vec::new();
        for operation in operations {
            match &operation.kind {
                I::Live(id, Some(value))
                    if range_binder.is_some()
                        && !function.locals.get(*id)?.mutable
                        && (matches!(value.ty, Type::Int(_))
                            || plain_float(&value.ty)
                            || plain_integer_record(&value.ty))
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
                    && written_arrays[1].is_none()
                    && plain_float(&place.ty)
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
                    && (float_accumulator.is_none() || range_binder.is_some())
                    && (matches!(place.ty, Type::Int(_))
                        || plain_float(&place.ty)
                        || plain_integer_record(&place.ty)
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
                    // Exactly two initialized plain floating views are a
                    // conservative second-write extension. The old single
                    // writer/output/accumulator paths retain their rules.
                    if let Some(first) = written_arrays[0] {
                        if range_binder.is_none()
                            || float_accumulator.is_some()
                            || written_arrays[1].is_some()
                            || first == array
                            || !plain_two_writer_float(&place.ty)
                            || !matches!(&function.locals[first].ty,
                                Type::Ptr {mutable:true,inner} if matches!(inner.as_ref(),
                                    Type::Slice(item) if plain_two_writer_float(item)))
                        {
                            return None;
                        }
                        written_arrays[1] = Some(array);
                    } else {
                        written_arrays[0] = Some(array);
                    }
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
            written_arrays,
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
    if plan.written_arrays != [Some(dest), None]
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

// A strict unit-step counted append of one integer literal has an exact
// initialized prefix after N iterations. Prove the whole range, not N
// individual verifier states. Restrict to the lowered for-range shape and
// numeric elements: no calls, branches, pointer payloads, or observable
// reads are summarized here.
pub(super) fn summarize_data_stack_fill(
    checker: &mut Checker<'_>, function:&Function, head:usize, state:&mut State,
    observation:&mut Observation,
)->Option<Transition> {
    if checker.stage.is_some() {return None;}
    let header=&function.blocks[head];
    let T::Branch{condition,yes:body,no:exit}=&header.end else{return None};
    let E::Binary(BinOp::Lt,index,bound)=&condition.kind else{return None};
    let E::Local(counter)=index.kind else{return None};
    if index.ty!=Type::USIZE || !function.locals.get(counter)?.mutable {return None;}
    let E::Local(bound_id)=bound.kind else{return None};
    if bound.ty!=Type::USIZE || function.locals.get(bound_id)?.mutable {return None;}
    let [binding]=header.instructions.as_slice() else{return None};
    let I::Live(binder,Some(value))=&binding.kind else{return None};
    if !matches!(value.kind,E::Local(id) if id==counter) || function.locals.get(*binder)?.mutable {return None;}
    if head==*body||head==*exit||*body==*exit{return None;}
    let block=&function.blocks[*body];
    let T::Goto(step)=block.end else{return None};
    if step==head||step==*body||step==*exit{return None;}
    let [append,end]=block.instructions.as_slice() else{return None};
    if !matches!(end.kind,I::End(id) if id==*binder){return None;}
    let I::Eval(Expr{kind:E::DataPush{array,item,fallible:false},..})=&append.kind else{return None};
    let (E::Local(array_id),Type::DataArray(element,capacity))=(&array.kind,&array.ty) else{return None};
    if !matches!(element.as_ref(),Type::Int(_))||item.ty!=**element
        || !crate::ir::scalar_append_expr(item,&|id|id==*binder || function.locals.get(id).is_some_and(|l|!l.mutable)) {return None;}
    let step_block=&function.blocks[step];
    let [increment]=step_block.instructions.as_slice() else{return None};
    if step_block.end!=T::Goto(head)||!matches!(&increment.kind,I::Store{place,value,op:AssignOp::Add}
        if matches!(place.kind,E::Local(id) if id==counter)&&matches!(value.kind,E::Int(1))){return None;}
    let from=peek_number(state,index)?.singleton()?;
    let limit=peek_number(state,bound)?;
    if limit.min<from || limit.max.checked_sub(from)?<=MAX_BLOCK_STATES as i128 {return None;}
    let binding_root=local_root(state,*array_id)?;
    let Contents::Live(Value::Owned(root))=state.roots[binding_root].contents else{return None};
    let previous=match &state.roots[root].contents{
        Contents::Live(Value::Array(values))=>values.len(),
        Contents::Live(Value::AbstractArray(n))=>usize::try_from(n.singleton()?).ok()?,
        _=>return None,
    };
    // In the variable-count case the exact extent is the same symbolic
    // value as the stable bound, not an independent 0..max approximation.
    // Offset prefixes remain deliberately restricted to constant counts.
    let total=if let Some(to)=limit.singleton(){
        Number::exact(previous.checked_add(usize::try_from(to.checked_sub(from)?).ok()?)? as i128)
    }else if previous==0 && from==0 {
        limit.clone()
    }else{return None};
    if total.max>*capacity as i128{return None;}
    // Check a representative arbitrary iteration over the full possible
    // cursor interval with the usual arithmetic/convert verifier. Constant
    // candidates need no additional symbolic evaluation.
    if !matches!(item.kind,E::Int(_)) {
        let mut iteration=state.clone();
        let cursor=local_root(&iteration,counter)?;
        iteration.forget_instances(&super::Place::root(cursor));
        let mut value=Value::Int(Number{min:from,max:limit.max-1,symbol:None});
        iteration.track_number(item.span,&mut value);
        let Value::Int(index_number)=&value else{unreachable!()};
        if !assume_less(&mut iteration,index_number,&limit,1){return None;}
        iteration.roots[cursor].contents=Contents::Live(value);
        iteration.feasible=false;
        if checker.instruction(&mut iteration,binding).is_err()
            || checker.eval(&mut iteration,item).is_err(){return Some(Transition::Stop);}
    }
    // No writes to existing slots: views retain their original bounds.
    // Conservatively forget exact element values and cached array reads.
    let mut next=state.clone();
    next.forget_instances(&super::Place::root(root));
    next.roots[root].stable_reads=false;
    next.reads.retain(|read|read.array!=root);
    next.roots[root].contents=Contents::Live(Value::AbstractArray(total));
    next.roots[root].last_write=Some(append.span);
    let cursor=local_root(&next,counter)?;
    next.forget_instances(&super::Place::root(cursor));
    next.roots[cursor].contents=Contents::Live(Value::Int(limit));
    // The final, false header still evaluates the range binder.
    if checker.instruction(&mut next,binding).is_err(){return Some(Transition::Stop);}
    observation.observe(None);
    checker.prove("HUE-M040",append.span);
    *state=next;
    Some(Transition::Exit(*exit))
}

/// Widen a counted loop's unique closed owning product at its header. This
/// is an abstract-state operation, not an allocation, move, or emitted check.
/// A subsequent ordinary body proof must reestablish the same live owner
/// shape and counter bound before we can widen a back edge. In particular,
/// never forget an externally owned graph, a live alias, a resource handle,
/// a partially initialized owner, or any caller-visible write state.
/// The first implementation deliberately covers columnar Copy-array products
/// in local-only functions, and preserves all other live scalar values.
pub(super) fn widen_local_owner_loop(function: &Function, head: usize, state: &mut State) -> bool {
    use super::{Place, boundary_value, can_transfer_owner, owned_roots};
    let block=&function.blocks[head];
    let T::Branch{condition,..}=&block.end else{return false;};
    let E::Binary(BinOp::Lt,index,bound)=&condition.kind else{return false;};
    let E::Local(counter)=index.kind else{return false;};
    if index.ty!=Type::USIZE || !function.locals[counter].mutable
        || !function.blocks.iter().enumerate().skip(head+1).any(|(_,b)|b.end==T::Goto(head))
        || !matches!(bound.kind,E::Int(_)) && !matches!(bound.kind,E::Local(i) if !function.locals[i].mutable)
        || function.signature.mutable_statics || !function.signature.ensures.is_empty()
        || function.signature.params.iter().any(|p|!crate::generics::supported_argument(&p.ty))
        || state.native_loan_active || state.wrote_parameter || !state.old_parameters.is_empty()
        || !state.entry_reads.is_empty() || !state.proof_locals.is_empty() {return false;}
    let Some(original)=peek_number(state,index) else{return false;};
    let Some(limit)=peek_number(state,bound) else{return false;};
    if limit.max<=MAX_BLOCK_STATES as i128 || original.min<0 || !state.less_or_equal(&original,&limit) {return false;}
    let mut owner=None;
    for (id,root) in state.locals.iter().enumerate() {
        let Some(root)=*root else{continue;};
        let Contents::Live(value)=&state.roots[root].contents else{continue;};
        let ty=&function.locals[id].ty;
        if crate::generics::supported_argument(ty){continue;}
        if owner.is_some() || !matches!(ty,Type::Record(record) if !record.is_enum_type() && record.c_layout.is_none()
            && record.invariants.is_empty() && record.prefix.is_none() && record.fields.iter().all(|field|
                matches!(&field.ty,Type::HeapArray(item) if item.is_copy() && item.growable_element()) || crate::generics::supported_argument(&field.ty)))
            || !can_transfer_owner(ty) || state.roots[root].may_alias_external || !function.locals[id].mutable {return false;}
        let mut backing=Vec::new();if !owned_roots(state,value,&mut backing) || backing.is_empty(){return false;}
        owner=Some((id,root,backing));
    }
    let Some((owner_id,binding,backing))=owner else{return false;};
    if state.roots.iter().enumerate().any(|(id,root)|root.shared.is_some() || root.handle.is_some()
        || root.heap && matches!(root.contents,Contents::Live(_)) && !backing.contains(&id)
        || backing.contains(&id) && (!root.heap || root.may_alias_external || root.entry_parameter.is_some()
            || root.owned_parameter.is_some() || root.text_backing.is_some()
            || root.initialization!=super::prefix::Initialization::Ordinary)) {return false;}
    let Some(counter_root)=local_root(state,counter) else{return false;};
    let mut wide=state.clone();
    let Some(mut fresh)=boundary_value(&mut wide,&function.locals[owner_id].ty,condition.span) else{return false;};
    wide.track_number(condition.span,&mut fresh);
    wide.forget_instances(&Place::root(binding));
    wide.forget_instances(&Place::root(counter_root));
    wide.instances.clear();wide.reads.clear();wide.arithmetic_terms=None;
    wide.variant_facts=Default::default();
    for root in backing {wide.roots[root].contents=Contents::Invalid(condition.span,"Abstract loop owner replaced");}
    wide.roots[binding].contents=Contents::Live(fresh);
    wide.roots[binding].last_write=Some(condition.span);
    let mut cursor=Value::Int(Number{min:0,max:limit.max,symbol:None});
    wide.track_number(condition.span,&mut cursor);
    wide.roots[counter_root].contents=Contents::Live(cursor);
    wide.roots[counter_root].last_write=Some(condition.span);
    let Some(index)=peek_number(&wide,index) else{return false;};
    if !assume_less(&mut wide,&index,&limit,0){return false;}
    wide.feasible=false;
    wide.compact();
    *state=wide;
    true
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
        if !matches!(&header.roots[root].contents, Contents::Live(value) if initialized_float(value))
        {
            return None;
        }
        header.forget_instances(&super::Place::root(root));
        header.roots[root].contents = Contents::Live(super::unknown(&function.locals[local].ty)?);
    }
    let mut first_written_root = None;
    for local in plan.written_arrays.into_iter().flatten() {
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
        if plan.written_arrays[1].is_some()
            && (first_written_root == Some(array)
                || header.roots[array].initialization != super::prefix::Initialization::Ordinary)
        {
            return None;
        }
        first_written_root = Some(array);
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
        if let [Some(local), None] = plan.written_arrays {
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

// Stable filter/compaction: one unit-step cursor and one output cursor that
// advances only after an indexed write. Both start at zero. This proof must
// model the entire diamond and never infer its result from a tested input.
// Keep recognition separate from the existing straight-line induction.
struct FilterLoop<'a> {
    index: &'a Expr,
    count: &'a Expr,
    bound: &'a Expr,
    guard: &'a Expr,
    predicate: &'a Expr,
    array: Option<&'a Expr>,
    body: usize,
    selected: usize,
    skipped: usize,
    join: usize,
    step: Option<usize>,
    exit: usize,
}

fn unit_increment(instruction: &crate::ir::Instr, id: usize) -> bool {
    matches!(&instruction.kind, I::Store { place, value, op: AssignOp::Add }
        if matches!(place.kind, E::Local(local) if local == id) && matches!(value.kind, E::Int(1)))
}

impl<'a> FilterLoop<'a> {
    fn recognize(function: &'a Function, head: usize) -> Option<Self> {
        let header = &function.blocks[head];
        let T::Branch {
            condition: guard,
            yes: body,
            no: exit,
        } = &header.end
        else {
            return None;
        };
        let E::Binary(BinOp::Lt, index, bound) = &guard.kind else {
            return None;
        };
        let E::Local(i) = index.kind else {
            return None;
        };
        if index.ty != Type::USIZE || !function.locals[i].mutable {
            return None;
        }
        let explicit_count = match header.instructions.as_slice() {
            [] => None,
            [first, second] => {
                let I::Assert(Expr { kind: E::Binary(BinOp::Le, a, b), .. }) = &first.kind else {
                    return None;
                };
                if !matches!(a.kind, E::Local(id) if id == i)
                    || !(same_bound(b, bound)
                        || matches!((&b.kind, &bound.kind), (E::Int(x), E::Int(y)) if x==y)) {
                    return None;
                }
                let I::Assert(Expr { kind: E::Binary(BinOp::Le, count, cursor), .. }) = &second.kind else {
                    return None;
                };
                if !matches!(cursor.kind, E::Local(id) if id == i) { return None; }
                Some(count.as_ref())
            }
            _ => return None,
        };
        let constant_bound = matches!(bound.kind, E::Int(_));
        let shared_slice_bound = matches!(&bound.kind, E::Len(view)
            if matches!(view.kind, E::Local(id) if !function.locals[id].mutable)
                && matches!(&view.ty, Type::Ptr { mutable: false, inner }
                    if matches!(inner.as_ref(), Type::Slice(element) if matches!(element.as_ref(), Type::Int(_)))));
        if !constant_bound && !shared_slice_bound { return None; }
        let scan = &function.blocks[*body];
        let T::Branch {
            condition: predicate,
            yes: selected,
            no: skipped,
        } = &scan.end
        else {
            return None;
        };
        if !is_read_only(predicate) || !expression_has_no_calls(predicate) {
            return None;
        }
        let picked = &function.blocks[*selected];
        // With no authored invariant, recognize exactly the same zero-based
        // unit-increment count on the selected edge. No array writes in this
        // implicit case. Both checked increments establish the relation.
        let advance = picked.instructions.last()?;
        let I::Store { place: count, .. } = &advance.kind else { return None; };
        let E::Local(n) = count.kind else { return None; };
        if n == i || count.ty != Type::USIZE || !function.locals[n].mutable
            || !unit_increment(advance, n)
            || explicit_count.is_some_and(|c| !matches!(c.kind, E::Local(id) if id == n)) {
            return None;
        }
        let mut temps = Vec::new();
        for instr in &scan.instructions {
            let I::Live(id, Some(value)) = &instr.kind else {
                return None;
            };
            if *id == i
                || *id == n
                || function.locals[*id].mutable
                || !matches!(value.ty, Type::Int(_) | Type::CFloat(_) | Type::Bool)
                || !is_read_only(value)
                || !expression_has_no_calls(value)
            {
                return None;
            }
            temps.push(*id);
        }
        let array = match picked.instructions.as_slice() {
            [advance] if unit_increment(advance, n) => None,
            [write, advance] if constant_bound && explicit_count.is_some() && unit_increment(advance, n) => {
                let I::Store { place, value, op: AssignOp::Set } = &write.kind else { return None; };
                let E::Index(array, at) = &place.kind else { return None; };
                if !matches!(at.kind, E::Local(id) if id == n)
                    || !matches!(place.ty, Type::Int(_) | Type::CFloat(_))
                    || !is_read_only(value) || !expression_has_no_calls(value) { return None; }
                Some(array.as_ref())
            }
            _ => return None,
        };
        let T::Goto(join) = picked.end else {
            return None;
        };
        let skip = &function.blocks[*skipped];
        if !skip.instructions.is_empty() || skip.end != T::Goto(join) {
            return None;
        }
        let tail = &function.blocks[join];
        let (ends, step) = if tail.end == T::Goto(head) {
            let (increment, ends) = tail.instructions.split_first()?;
            if !unit_increment(increment, i) { return None; }
            (ends, None)
        } else if array.is_none() {
            let T::Goto(step) = tail.end else { return None; };
            let step_block = function.blocks.get(step)?;
            let [increment] = step_block.instructions.as_slice() else { return None; };
            if !unit_increment(increment, i) || step_block.end != T::Goto(head) { return None; }
            (tail.instructions.as_slice(), Some(step))
        } else { return None; };
        if ends.len() != temps.len()
            || !ends.iter().zip(temps.iter().rev()).all(|(instr,temp)| matches!(instr.kind,I::End(id) if id == *temp)) {
            return None;
        }
        let mut blocks = vec![head, *body, *selected, *skipped, join, *exit];
        blocks.extend(step);
        if blocks
            .iter()
            .enumerate()
            .any(|(j, b)| blocks[..j].contains(b))
        {
            return None;
        }
        Some(Self {
            index,
            count,
            bound,
            guard,
            predicate,
            array,
            body: *body,
            selected: *selected,
            skipped: *skipped,
            join,
            step,
            exit: *exit,
        })
    }
}

pub(super) fn summarize_filter(
    checker: &mut Checker<'_>,
    function: &Function,
    head: usize,
    state: &mut State,
    branches: &mut [Observation],
) -> Option<Transition> {
    if checker.stage.is_some() || checker.report.states >= MAX_FUNCTION_STATES {
        return None;
    }
    let plan = FilterLoop::recognize(function, head)?;
    let limit = peek_number(state, plan.bound)?;
    let Some(array) = plan.array else {
        return summarize_predicate_count(checker, function, head, state, branches, &plan, limit);
    };
    let cap = limit.singleton()?;
    if cap <= 16
        || peek_number(state, plan.index)?.singleton() != Some(0)
        || peek_number(state, plan.count)?.singleton() != Some(0)
    {
        return None;
    }
    // One initialized numeric record backing, no second external pointer whose
    // alias could retain stale facts. Only a direct field write is summarized.
    // Record invariants, lifetimes and initialized-prefix storage are excluded.
    let Type::Inline(element, length) = &array.ty else {
        return None;
    };
    if i128::try_from(*length).ok()? < cap
        || !matches!(element.as_ref(), Type::Int(_) | Type::CFloat(_))
    {
        return None;
    }
    let E::Field(base, field) = &array.kind else {
        return None;
    };
    let E::Deref(pointer) = &base.kind else {
        return None;
    };
    let E::Local(binding) = pointer.kind else {
        return None;
    };
    let Type::Ptr {
        mutable: true,
        inner,
    } = &pointer.ty
    else {
        return None;
    };
    let Type::Record(record) = inner.as_ref() else {
        return None;
    };
    if !record.invariants.is_empty() || record.enum_payloads.is_some()
        || !record.fields.iter().all(|f| matches!(&f.ty,Type::Inline(t,_) if matches!(t.as_ref(),Type::Int(_)|Type::CFloat(_)))) {return None;}
    if function
        .signature
        .params
        .iter()
        .filter(|p| !matches!(p.ty, Type::Int(_) | Type::Bool | Type::CFloat(_)))
        .count()
        > 1
    {
        return None;
    }
    let reference = local_root(state, binding)?;
    let Contents::Live(Value::Pointer(view)) = &state.roots[reference].contents else {
        return None;
    };
    if !view.mutable || !view.place.selectors.is_empty() || view.place.window.is_some() {
        return None;
    }
    let mut output = view.place.clone();
    output.selectors.push(super::Selector::at(*field));
    // A synthesized representative write must not leave a second externally
    // visible backing (e.g. one acquired before the loop via FFI) with stale
    // relationships. Unknown aliases and static storage use ordinary checking.
    if state.statics.definition(output.root).is_some()
        || state.write_alias.is_some()
        || state.roots.iter().enumerate().any(|(root, storage)| {
            root != output.root
                && matches!(storage.contents, Contents::Live(_))
                && (storage.may_alias_external || state.statics.definition(root).is_some())
        })
    {
        return None;
    }
    if state.roots[output.root].initialization != super::prefix::Initialization::Ordinary
        || !matches!(
            super::peek_place(state, &output),
            Some(Value::AbstractArray(_))
        )
    {
        return None;
    }
    let index_id = match plan.index.kind {
        E::Local(id) => id,
        _ => return None,
    };
    let count_id = match plan.count.kind {
        E::Local(id) => id,
        _ => return None,
    };
    let index_root = local_root(state, index_id)?;
    let count_root = local_root(state, count_id)?;
    if index_root == count_root || index_root == output.root || count_root == output.root {
        return None;
    }
    let invariants = &function.blocks[head].instructions;
    // Initial case. The ordinary verifier checks the source invariants, then
    // the induction hypothesis abstracts the two cursors and only the modified
    // field. All observed loads, stores and arithmetic remain checked.
    if checker.instructions(state, invariants).is_err() {
        return Some(Transition::Stop);
    }
    let mut header = state.clone();
    if checker
        .havoc_writable_argument(&mut header, &output, &array.ty, plan.guard.span)
        .is_err()
    {
        return Some(Transition::Stop);
    }
    for root in [index_root, count_root] {
        let mut value = Value::Int(Number {
            min: 0,
            max: cap,
            symbol: None,
        });
        header.forget_instances(&super::Place::root(root));
        header.track_number(plan.guard.span, &mut value);
        header.roots[root].contents = Contents::Live(value);
    }
    let index = peek_number(&header, plan.index)?;
    let count = peek_number(&header, plan.count)?;
    if !assume_less(&mut header, &count, &index, 0) {
        return None;
    }
    if checker.instructions(&mut header, invariants).is_err()
        || checker.eval(&mut header, plan.guard).is_err()
    {
        return Some(Transition::Stop);
    }
    let mut iteration = header.clone();
    if checker.assume(&mut iteration, plan.guard, true) {
        let index = peek_number(&iteration, plan.index)?;
        let count = peek_number(&iteration, plan.count)?;
        // count <= index < cap by the induction hypothesis and true guard.
        if !assume_less(&mut iteration, &count, &limit, 1)
            || !assume_less(&mut iteration, &index, &limit, 1)
        {
            return None;
        }
        if checker
            .instructions(&mut iteration, &function.blocks[plan.body].instructions)
            .is_err()
            || checker.eval(&mut iteration, plan.predicate).is_err()
        {
            return Some(Transition::Stop);
        }
        for (truth, branch) in [(true, plan.selected), (false, plan.skipped)] {
            let mut path = iteration.clone();
            if !checker.assume(&mut path, plan.predicate, truth) {
                continue;
            }
            checker.report.states += 1;
            if checker
                .instructions(&mut path, &function.blocks[branch].instructions)
                .is_err()
                || checker
                    .instructions(&mut path, &function.blocks[plan.join].instructions)
                    .is_err()
            {
                return Some(Transition::Stop);
            }
            let next_i = peek_number(&path, plan.index)?;
            let next_n = peek_number(&path, plan.count)?;
            // Recognition checks that exactly i += 1 runs on either path,
            // and exactly count += 1 runs on the selected path. Both adds
            // were independently checked above. Thus n' <= i' <= cap, for
            // both outcomes, without asserting that either predicate is true.
            if !assume_less(&mut path, &next_n, &next_i, 0)
                || !assume_less(&mut path, &next_i, &limit, 0)
            {
                return None;
            }
            if checker.instructions(&mut path, invariants).is_err() {
                return Some(Transition::Stop);
            }
        }
    }
    // Never mark a branch as constant from the representative abstract state.
    // The unchanged CFG executes every input-dependent iteration at runtime.
    branches[head].observe(None);
    branches[plan.body].observe(None);
    if checker.assume(&mut header, plan.guard, false) {
        header.wrote_parameter = true; // conservative even on a zero-write path
        *state = header;
        Some(Transition::Exit(plan.exit))
    } else {
        Some(Transition::Stop)
    }
}


// A pure count reduction visits a stable length and advances the count only
// on the selected edge. No write through a pointer, impure call, or exit is
// recognized. Check both edges with the ordinary verifier, retaining the
// checked induction relation rather than enumerating predicate outcomes.
fn summarize_predicate_count(
    checker: &mut Checker<'_>,
    function: &Function,
    head: usize,
    state: &mut State,
    branches: &mut [Observation],
    plan: &FilterLoop<'_>,
    limit: Number,
) -> Option<Transition> {
    if limit.min < 0 || limit.max <= 16
        || peek_number(state, plan.index)?.singleton() != Some(0)
        || peek_number(state, plan.count)?.singleton() != Some(0) { return None; }
    let E::Local(index_id) = plan.index.kind else { return None; };
    let E::Local(count_id) = plan.count.kind else { return None; };
    let index_root = local_root(state, index_id)?;
    let count_root = local_root(state, count_id)?;
    if index_root == count_root || state.roots[index_root].may_alias_external
        || state.roots[count_root].may_alias_external
        || state.statics.definition(index_root).is_some()
        || state.statics.definition(count_root).is_some() { return None; }

    let invariants = &function.blocks[head].instructions;
    if checker.instructions(state, invariants).is_err() {
        return Some(Transition::Stop);
    }
    let mut header = state.clone();
    for root in [index_root, count_root] {
        let mut value = Value::Int(Number { min: 0, max: limit.max, symbol: None });
        header.forget_instances(&super::Place::root(root));
        header.track_number(plan.guard.span, &mut value);
        header.roots[root].contents = Contents::Live(value);
    }
    // Establish the induction hypothesis for the arbitrary representative
    // iteration. It is justified initially and preserved below by both
    // checked increments, which cannot modify the slice extent.
    header.feasible = false;
    let i = peek_number(&header, plan.index)?;
    let n = peek_number(&header, plan.count)?;
    if !assume_less(&mut header, &i, &limit, 0)
        || !assume_less(&mut header, &n, &i, 0) {
        return None;
    }
    if checker.instructions(&mut header, invariants).is_err()
        || checker.eval(&mut header, plan.guard).is_err() {
        return Some(Transition::Stop);
    }
    let mut iteration = header.clone();
    if checker.assume(&mut iteration, plan.guard, true) {
        let i = peek_number(&iteration, plan.index)?;
        let n = peek_number(&iteration, plan.count)?;
        if !assume_less(&mut iteration, &i, &limit, 1)
            || !assume_less(&mut iteration, &n, &limit, 1) { return None; }
        if checker.instructions(&mut iteration, &function.blocks[plan.body].instructions).is_err()
            || checker.eval(&mut iteration, plan.predicate).is_err() {
            return Some(Transition::Stop);
        }
        for (truth, branch) in [(true, plan.selected), (false, plan.skipped)] {
            let mut path = iteration.clone();
            if !checker.assume(&mut path, plan.predicate, truth) { continue; }
            checker.report.states += 1;
            if checker.instructions(&mut path, &function.blocks[branch].instructions).is_err()
                || checker.instructions(&mut path, &function.blocks[plan.join].instructions).is_err()
                || plan.step.is_some_and(|step| checker.instructions(&mut path, &function.blocks[step].instructions).is_err()) {
                return Some(Transition::Stop);
            }
            let next_i = peek_number(&path, plan.index)?;
            let next_n = peek_number(&path, plan.count)?;
            // Both increments are verified. n<=i before the step, i'=i+1
            // on both edges, n'=n+1 or n, and the stable bound is unchanged.
            if !assume_less(&mut path, &next_i, &limit, 0)
                || !assume_less(&mut path, &next_n, &next_i, 0) { return None; }
            if checker.instructions(&mut path, invariants).is_err() { return Some(Transition::Stop); }
        }
    }
    branches[head].observe(None);
    branches[plan.body].observe(None);
    if checker.assume(&mut header, plan.guard, false) {
        *state = header;
        Some(Transition::Exit(plan.exit))
    } else {
        Some(Transition::Stop)
    }
}
