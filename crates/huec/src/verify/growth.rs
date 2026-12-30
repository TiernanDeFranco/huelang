use super::{Checked, Checker, Contents, HeapPolicy, Number, Place, State, Value, add_offsets};
use crate::{
    diag::Span,
    ir::{Expr, ExprKind as E, HashMapOp, INITIAL_GROWABLE_CAPACITY, OwnedStringOp, Type},
    layout,
};

pub(super) enum Growth<'a> {
    Push(&'a Expr, &'a Expr),
    Append(&'a Expr, &'a Expr),
    MapInsert(&'a [Expr]),
}

pub(super) fn condition(condition: &Expr) -> Option<(Growth<'_>, bool)> {
    let (kind, negated) = match &condition.kind {
        E::Not(inner) => (&inner.kind, true),
        kind => (kind, false),
    };
    let operation = match kind {
        E::TryPush(array, item) => Growth::Push(array, item),
        E::OwnedString(OwnedStringOp::Append, arguments) => {
            let [owner, suffix] = arguments.as_slice() else {
                unreachable!("append takes an owner and a suffix");
            };
            Growth::Append(owner, suffix)
        }
        E::HashMap(HashMapOp::Insert, arguments) => Growth::MapInsert(arguments),
        _ => return None,
    };
    Some((operation, negated))
}

pub(super) struct PushPaths {
    pub(super) success: Option<State>,
    pub(super) failure: Option<State>,
}

impl PushPaths {
    pub(super) fn known(&self) -> Option<bool> {
        match (&self.success, &self.failure) {
            (Some(_), None) => Some(true),
            (None, Some(_)) => Some(false),
            _ => None,
        }
    }
}

impl Checker<'_> {
    /// Pop never allocates or frees backing storage. A successful removal
    /// invalidates old element views, including views of unaffected elements,
    /// before the removed slot can be reused.
    pub(super) fn heap_pop(&mut self, state:&mut State, array:&Expr, span:Span)->Checked<Value> {
        let Type::HeapArray(item)=&array.ty else {unreachable!()};
        let binding=self.place(state,array,true)?;
        let mut owner=array;
        while let E::Field(base,_) = &owner.kind { owner=base; }
        let Some(unknown)=super::unknown(item).filter(|_|item.is_copy()) else {
            self.unsupported(state,span,"Owned array pop requires a self-contained Copy element layout");
            return Err(());
        };
        if !matches!(owner.kind,E::Local(_)) || super::peek_place_mut(state,&binding).is_none() {
            self.unsupported(state,span,"Owned array pop requires a tracked local or local field projection");
            return Err(());
        }
        let Value::Owned(root)=self.inspect_place(state,&binding,&array.ty,span)? else {
            self.unsupported(state,span,"Owned array pop requires a live backing");
            return Err(());
        };
        let capacity=state.roots[root].growable_capacity;
        let contents=self.live_storage(state,&Place::root(root),span,None)?.clone();
        let (next_contents,removed)=match contents {
            Value::Array(mut values)=>{
                let Some(removed)=values.pop() else {return Ok(Value::None)};
                (Value::Array(values),Value::Some(Box::new(removed)))
            }
            Value::AbstractArray(length)=>{
                let length=state.narrowed(&length).clone();
                if length.max==0 {return Ok(Value::None);}
                let mut tracked=Value::Int(Number{min:(length.min-1).max(0),max:length.max-1,symbol:None});
                state.track_number(span,&mut tracked);
                let Value::Int(new_length)=tracked else{unreachable!()};
                // When the old extent is nonempty, the new extent is strictly smaller.
                // When emptiness is possible, conservatively retain only new <= old.
                if !super::assume_less(state,&new_length,&length,if length.min>0 {1}else{0}) {
                    self.unsupported(state,span,"Unable to establish the initialized prefix after pop");
                    return Err(());
                }
                let removed=if length.min>0 {Value::Some(Box::new(unknown))}else{
                    Value::Maybe(Some(Box::new(super::PresentPayload{
                        value:unknown,bounds:vec![],absent_bounds:vec![],present_key:None,outcome_token:None
                    })))
                };
                (Value::AbstractArray(new_length),removed)
            }
            _=>{self.unsupported(state,span,"Owned array pop requires a tracked initialized prefix");return Err(());}
        };
        self.record_write(state,&binding,span,None)?;
        state.roots[root].contents=Contents::Invalid(span,"Owned array pop ended this backing view's lifetime");
        let next=state.heap(span,next_contents);
        state.roots[next].growable_capacity=capacity;
        *super::peek_place_mut(state,&binding).expect("checked local projection")=Value::Owned(next);
        state.roots[binding.root].last_write=Some(span);
        Ok(removed)
    }

    /// Copy elements require no destruction. Shortening to zero preserves reserved
    /// capacity and ends older nonempty views before any slot can be overwritten.
    pub(super) fn heap_remove(&mut self,state:&mut State,array:&Expr,index:&Number,span:Span)->Checked<Value>{
        let Type::HeapArray(item)=&array.ty else {unreachable!()};
        let binding=self.place(state,array,true)?;
        let mut owner=array;
        while let E::Field(base,_) = &owner.kind { owner=base; }
        if !item.is_copy() || super::unknown(item).is_none() || !matches!(owner.kind,E::Local(_))
            || super::peek_place_mut(state,&binding).is_none() {
            self.unsupported(state,span,"Owned array remove requires an exact mutable local Copy-element owner");return Err(());
        }
        let Value::Owned(root)=self.inspect_place(state,&binding,&array.ty,span)? else {
            self.unsupported(state,span,"Owned array remove requires a live backing");return Err(());
        };
        let capacity=state.roots[root].growable_capacity;
        let contents=self.live_storage(state,&Place::root(root),span,None)?.clone();
        let Some(next)=super::data_stack::removed_prefix(state,contents,index,item,span) else{
            self.unsupported(state,span,"Owned array remove needs a tracked initialized prefix");return Err(());
        };
        let Some((next_contents,removed))=next else{return Ok(Value::None);};
        self.record_write(state,&binding,span,None)?;
        state.roots[root].contents=Contents::Invalid(span,"Owned array remove ended this backing view's lifetime");
        let next=state.heap(span,next_contents);
        state.roots[next].growable_capacity=capacity;
        *super::peek_place_mut(state,&binding).expect("checked local projection")=Value::Owned(next);
        state.roots[binding.root].last_write=Some(span);
        Ok(removed)
    }

    pub(super) fn heap_truncate(&mut self,state:&mut State,array:&Expr,requested:&Number,span:Span)->Checked<Value>{
        let Type::HeapArray(item)=&array.ty else {unreachable!()};
        let binding=self.place(state,array,true)?;
        let mut owner=array;
        while let E::Field(base,_) = &owner.kind { owner=base; }
        if !item.is_copy() || super::unknown(item).is_none() || !matches!(owner.kind,E::Local(_))
            || super::peek_place_mut(state,&binding).is_none() {
            self.unsupported(state,span,"Owned array truncate requires an exact mutable local Copy-element owner");return Err(());
        }
        let Value::Owned(root)=self.inspect_place(state,&binding,&array.ty,span)? else {
            self.unsupported(state,span,"Owned array truncate requires a live backing");return Err(());
        };
        let capacity=state.roots[root].growable_capacity;
        let contents=self.live_storage(state,&Place::root(root),span,None)?.clone();
        let Some(next)=super::data_stack::truncated_prefix(state,contents,requested,span) else{
            self.unsupported(state,span,"Owned array truncate needs a tracked initialized prefix");return Err(());
        };
        let Some(next_contents)=next else{return Ok(Value::Unit);};
        self.record_write(state,&binding,span,None)?;
        state.roots[root].contents=Contents::Invalid(span,"Owned array truncate ended this backing view's lifetime");
        let next=state.heap(span,next_contents);
        state.roots[next].growable_capacity=capacity;
        *super::peek_place_mut(state,&binding).expect("checked local projection")=Value::Owned(next);
        state.roots[binding.root].last_write=Some(span);
        Ok(Value::Unit)
    }

    pub(super) fn heap_clear(&mut self, state:&mut State, array:&Expr, span:Span)->Checked<Value> {
        let Type::HeapArray(item)=&array.ty else {unreachable!()};
        let binding=self.place(state,array,true)?;
        let mut owner=array;
        while let E::Field(base,_) = &owner.kind { owner=base; }
        if !item.is_copy() || super::unknown(item).is_none() || !matches!(owner.kind,E::Local(_))
            || super::peek_place_mut(state,&binding).is_none() {
            self.unsupported(state,span,"Owned array clear requires an exact mutable local Copy-element owner");return Err(());
        }
        let Value::Owned(root)=self.inspect_place(state,&binding,&array.ty,span)? else {
            self.unsupported(state,span,"Owned array clear requires a live backing");return Err(());
        };
        let capacity=state.roots[root].growable_capacity;
        let contents=self.live_storage(state,&Place::root(root),span,None)?.clone();
        let next_contents=match contents {
            Value::Array(values) if values.is_empty()=>return Ok(Value::Unit),
            Value::Array(_)=>Value::Array(Vec::new()),
            Value::AbstractArray(len) if state.narrowed(&len).max==0=>return Ok(Value::Unit),
            Value::AbstractArray(_)=>Value::AbstractArray(Number::exact(0)),
            _=>{self.unsupported(state,span,"Owned array clear requires a tracked initialized prefix");return Err(());}
        };
        self.record_write(state,&binding,span,None)?;
        state.roots[root].contents=Contents::Invalid(span,"Owned array clear ended this backing view's lifetime");
        let next=state.heap(span,next_contents);
        state.roots[next].growable_capacity=capacity;
        *super::peek_place_mut(state,&binding).expect("checked local projection")=Value::Owned(next);
        state.roots[binding.root].last_write=Some(span);
        Ok(Value::Unit)
    }

    pub(super) fn try_push(
        &mut self,
        mut state: State,
        array: &Expr,
        item: &Expr,
        span: Span,
    ) -> Checked<PushPaths> {
        let Type::HeapArray(item_type) = &array.ty else {
            self.unsupported(
                &state,
                array.span,
                "Recoverable growth requires a named mutable array owner.",
            );
            return Err(());
        };
        let Some(layout) = layout::value(item_type).filter(|layout| layout.size > 0) else {
            self.unsupported(
                &state,
                item.span,
                "Recoverable growth requires an element with a sized native layout.",
            );
            return Err(());
        };
        let binding = self.place(&mut state, array, true)?;
        // Only local field projections with exact identities are admitted.
        // Do not permit a loan or arbitrary indexed/dereferenced owner here.
        let mut owner = array;
        while let E::Field(base, _) = &owner.kind { owner = base; }
        if !matches!(owner.kind, E::Local(_)) || super::peek_place_mut(&mut state,&binding).is_none() {
            self.unsupported(&state,array.span,"Growth requires an exact local owner or local field projection");
            return Err(());
        }
        let Value::Owned(root) = self.inspect_place(&state, &binding, &array.ty, array.span)?
        else {
            self.unsupported(
                &state,
                array.span,
                "Recoverable growth requires a tracked array backing.",
            );
            return Err(());
        };
        let item_value = self.eval(&mut state, item)?;
        self.check_handle_local(&mut state, &item_value, span)?;
        self.live_storage(&state, &binding, array.span, None)?;
        let backing = Place::root(root);
        let contents=self.live_storage(&state,&backing,array.span,None)?;
        if let Value::AbstractArray(length)=contents {
            if !item_type.is_copy() || super::unknown(item_type).is_none() {
                self.unsupported(&state,array.span,"Abstract-length growth requires self-contained Copy elements");
                return Err(());
            }
            let length=length.clone();
            return self.try_push_abstract(state,&binding,root,length,item_value,item_type,layout.size,span);
        }
        let Value::Array(values) = contents else {
            self.unsupported(
                &state,
                array.span,
                "Recoverable growth requires a tracked array length.",
            );
            return Err(());
        };
        let length = values.len();
        let Some(capacity) = state.roots[root].capacity() else {
            self.unsupported(
                &state,
                array.span,
                "Recoverable growth requires a tracked array capacity.",
            );
            return Err(());
        };
        self.require_allocation_effect(
            &state,
            span,
            "This call may grow owned array storage",
            None,
        )?;
        if length < capacity {
            self.report.reached_resize = true;
            self.record_write(&mut state, &binding, span, None)?;
            replace_backing(&mut state, &binding, root, item_value, capacity, span);
            return Ok(PushPaths {
                success: Some(state),
                failure: None,
            });
        }
        let max_bytes = if matches!(self.allocation_policy(), HeapPolicy::SlotProvider) {
            crate::ir::CUSTOM_SLOT_BYTES
        } else {
            i64::MAX as u64
        };
        let limit = usize::try_from(max_bytes / layout.size).unwrap_or(usize::MAX - 1);
        if capacity >= limit || matches!(self.allocation_policy(), HeapPolicy::Refuse) {
            self.drop_value(&mut state, item_value, span);
            return Ok(PushPaths {
                success: None,
                failure: Some(state),
            });
        }
        if !self.allocation_provider(&state, span, capacity != 0, item_type.heap_payload())? {
            return Err(());
        }
        self.report.reached_resize = true;
        let next_capacity = if capacity == 0 {
            INITIAL_GROWABLE_CAPACITY
        } else {
            capacity.saturating_mul(2)
        }
        .min(limit);
        state.feasible = false;
        let mut success = state.clone();
        self.record_write(&mut success, &binding, span, None)?;
        replace_backing(
            &mut success,
            &binding,
            root,
            item_value.clone(),
            next_capacity,
            span,
        );
        self.drop_value(&mut state, item_value, span);
        Ok(PushPaths {
            success: Some(success),
            failure: Some(state),
        })
    }

    // Incoming unique Copy-element arrays retain an initialized prefix, even
    // though the verifier does not know its length or spare capacity exactly.
    // Never invent success; when spare capacity or allocation is uncertain,
    // branch into success (new logical backing) and unchanged failure.
    fn try_push_abstract(&mut self, mut state:State, binding:&Place, root:usize,
        length:Number, item:Value, item_type:&Type, element_size:u64, span:Span)->Checked<PushPaths>{
        self.require_allocation_effect(&state,span,"This call may grow owned array storage",None)?;
        if matches!(self.allocation_policy(), HeapPolicy::SlotProvider) {
            self.unsupported(&state,span,"An incoming array needs the hosted allocator contract for abstract growth; slot provider identity is not established.");
            return Err(());
        }
        let limit=(i64::MAX as u64/element_size) as i128;
        let required=add_offsets(state.narrowed(&length),&Number::exact(1));
        let capacity=state.roots[root].capacity().map(|n|n as i128);
        let can_allocate=!matches!(self.allocation_policy(),HeapPolicy::Refuse);
        let upper=if can_allocate{limit}else{capacity.unwrap_or(limit)};
        if required.min>upper {
            self.drop_value(&mut state,item,span);
            return Ok(PushPaths{success:None,failure:Some(state)});
        }
        let guaranteed=capacity.is_some_and(|cap|required.max<=cap);
        if !guaranteed && can_allocate && !self.allocation_provider(&state,span,capacity!=Some(0),item_type.heap_payload())? {
            return Err(());
        }
        self.report.reached_resize=true;
        let mut success=state.clone();
        if !guaranteed { success.feasible=false;state.feasible=false; }
        let mut value=Value::Int(Number{min:required.min,max:required.max.min(upper),symbol:None});
        success.track_number(span,&mut value);
        let Value::Int(new_length)=value else{unreachable!()};
        // The old length is the newly initialized index. Keep the strict
        // relation between the old snapshot and the new abstract extent.
        if !super::assume_less(&mut success,&length,&new_length,1) {
            self.unsupported(&success,span,"Successful array growth needs a consistent initialized-prefix proof");
            return Err(());
        }
        // Even an in-place append invalidates the previous logical array view.
        success.roots[root].contents=Contents::Invalid(span,"Successful growth ended this backing view's lifetime");
        let next=success.heap(span,Value::AbstractArray(new_length));
        if guaranteed {
            success.roots[next].growable_capacity=capacity.and_then(|cap|usize::try_from(cap+1).ok()).and_then(std::num::NonZeroUsize::new);
        }
        self.record_write(&mut success,binding,span,None)?;
        *super::peek_place_mut(&mut success,binding).expect("exact checked owner projection")=Value::Owned(next);
        success.roots[binding.root].last_write=Some(span);
        if guaranteed {return Ok(PushPaths{success:Some(success),failure:None});}
        self.drop_value(&mut state,item,span);
        Ok(PushPaths{success:Some(success),failure:Some(state)})
    }

}

fn replace_backing(
    state: &mut State,
    binding: &Place,
    backing: usize,
    item: Value,
    capacity: usize,
    span: Span,
) {
    let previous = std::mem::replace(
        &mut state.roots[backing].contents,
        Contents::Invalid(span, "Successful growth ended this backing view's lifetime"),
    );
    let Contents::Live(Value::Array(mut elements)) = previous else {
        unreachable!("checked heap array backing")
    };
    elements.push(item);
    let root = state.heap_array(span, elements, capacity);
    *super::peek_place_mut(state,binding).expect("exact checked owner projection") = Value::Owned(root);
    state.roots[binding.root].last_write = Some(span);
}
