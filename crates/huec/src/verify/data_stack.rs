use super::{Checked, Checker, Contents, Number, Place, State, Value, expression_name, assume_less};
use crate::diag::{Related, Span};
use crate::ir::{Expr, ExprKind, Type};

/// Return None on a non-array, Some(None) if provably unchanged, or a
/// conservative exact/abstract initialized prefix. No new element is created.
pub(super) fn truncated_prefix(state:&mut State, contents:Value, requested:&Number, span:Span)->Option<Option<Value>>{
    let old=match &contents{
        Value::Array(values)=>Number::exact(values.len() as i128),
        Value::AbstractArray(len)=>state.narrowed(len).clone(),
        _=>return None
    };
    if state.less_or_equal(&old,requested){return Some(None);}
    let exact_requested=state.less_or_equal(requested,&old);
    let min=old.min.min(requested.min);
    let max=old.max.min(requested.max);
    if let Value::Array(mut values)=contents && min==max {
        values.truncate(usize::try_from(max).ok()?);
        return Some(Some(Value::Array(values)));
    }
    if exact_requested{return Some(Some(Value::AbstractArray(requested.clone())));}
    let mut tracked=Value::Int(Number{min,max,symbol:None});
    state.track_number(span,&mut tracked);
    let Value::Int(next)=tracked else{unreachable!();};
    if !assume_less(state,&next,&old,0)||!assume_less(state,&next,requested,0){return None;}
    Some(Some(Value::AbstractArray(next)))
}

/// Ordered removal changes the initialized prefix only if the index exists.
pub(super) fn removed_prefix(state:&mut State,contents:Value,index:&Number,item:&Type,span:Span)->Option<Option<(Value,Value)>>{
    let len=match &contents{
        Value::Array(values)=>Number::exact(values.len() as i128),
        Value::AbstractArray(len)=>state.narrowed(len).clone(),
        _=>return None
    };
    if state.less_or_equal(&len,index){return Some(None);}
    let present=state.strictly_less(index,&len);
    if let Value::Array(mut values)=contents
        && let Some(i)=index.singleton().and_then(|i|usize::try_from(i).ok())
        && i<values.len(){
        let removed=values.remove(i);
        return Some(Some((Value::Array(values),Value::Some(Box::new(removed)))));
    }
    let value=super::unknown(item).filter(|_|item.is_copy())?;
    let mut tracked=Value::Int(Number{min:(len.min-1).max(0),max:if present{len.max-1}else{len.max},symbol:None});
    state.track_number(span,&mut tracked);
    let Value::Int(next)=tracked else{unreachable!();};
    if !assume_less(state,&next,&len,if present{1}else{0}){return None;}
    let removed=if present{Value::Some(Box::new(value))}else{
        Value::Maybe(Some(Box::new(super::PresentPayload{value,bounds:vec![],absent_bounds:vec![],present_key:None,outcome_token:None})))
    };
    Some(Some((Value::AbstractArray(next),removed)))
}

impl Checker<'_> {
    pub(super) fn data_array(
        &mut self,
        state: &mut State,
        expr: &Expr,
        elements: &[Expr],
    ) -> Checked<Value> {
        let Type::DataArray(_, capacity) = expr.ty else {
            unreachable!("typed data-stack array literal");
        };
        if elements.len() > capacity {
            self.unsupported(
                state,
                expr.span,
                "The data-stack initializer exceeds its reserved capacity.",
            );
            return Err(());
        }
        let mut values = Vec::with_capacity(elements.len());
        for item in elements {
            let value = self.eval(state, item)?;
            self.check_handle_local(state, &value, item.span)?;
            values.push(value);
        }
        let root = state.allocate(expr.span, Contents::Live(Value::Array(values)));
        Ok(Value::Owned(root))
    }

    fn data_backing(
        &mut self,
        state: &State,
        array: &Expr,
    ) -> Checked<(Place, usize, Number, usize)> {
        let (ExprKind::Local(local), Type::DataArray(_, capacity)) = (&array.kind, &array.ty)
        else {
            self.unsupported(
                state,
                array.span,
                "This operation requires a named data-stack array.",
            );
            return Err(());
        };
        let binding = self.local_place(state, *local, array.span)?;
        let Value::Owned(root) = self.inspect_place(state, &binding, &array.ty, array.span)? else {
            self.unsupported(state, array.span, "The data-stack backing is unavailable.");
            return Err(());
        };
        let backing = self.live_storage(state, &Place::root(root), array.span, None)?;
        let length = match backing {
            Value::Array(elements) => Some(Number::exact(elements.len() as i128)),
            Value::AbstractArray(length) => Some(state.narrowed(length).clone()),
            _ => None,
        };
        let Some(length) = length else {
            self.unsupported(state, array.span, "The initialized data-stack length is unavailable on this path.");
            return Err(());
        };
        Ok((binding, root, length, *capacity))
    }

    pub(super) fn data_capacity(&mut self, state: &State, array: &Expr) -> Checked<Value> {
        let (_, _, _, capacity) = self.data_backing(state, array)?;
        Ok(Value::Int(Number::exact(capacity as i128)))
    }

    pub(super) fn data_push(
        &mut self,
        state: &mut State,
        array: &Expr,
        item: &Expr,
        fallible: bool,
        span: Span,
    ) -> Checked<Value> {
        self.data_backing(state, array)?;
        let item = self.eval(state, item)?;
        self.check_handle_local(state, &item, span)?;
        // Argument evaluation may change this array before the append.
        let (_, root, len, capacity) = self.data_backing(state, array)?;
        let cap=capacity as i128;
        let guaranteed=len.max<cap;
        if !guaranteed && (!fallible || len.min==cap) {
            if fallible {
                return Ok(Value::Bool(Some(false)));
            }
            let name = expression_name(array, self.locals);
            self.fail(
                state,
                "HUE-M040",
                span,
                "Data-stack push exceeds the reserved capacity",
                len.min==cap,
                if let Some(n)=len.singleton(){format!("{name}.len() == {n}; {name}.capacity() == {capacity}")}
                else{format!("{name}.len() in {}..={}; {name}.capacity() == {capacity}",len.min,len.max)},
                &format!("{name}.len() < {name}.capacity()"),
                "This fixed backing has no uninitialized slot for another element.",
                "Increase the data-stack capacity, remove an element, or use try_push and handle false.",
                vec![Related {
                    span: state.roots[root].created,
                    message: "Data-stack backing reserved here".into(),
                }],
            );
            return Err(());
        }
        // The next initialized extent is tracked separately from any old
        // slice. For an uncertain try_push retain only facts shared by both
        // outcomes, including nondecreasing length; no view is moved.
        let abstract_backing=matches!(state.roots[root].contents,Contents::Live(Value::AbstractArray(_)));
        let next_length=if abstract_backing {
            let mut tracked=Value::Int(Number{min:(len.min+1).min(cap),max:(len.max+1).min(cap),symbol:None});
            state.track_number(span,&mut tracked);
            let Value::Int(next)=tracked else{unreachable!()};
            if !assume_less(state,&len,&next,if guaranteed{1}else{0}){
                self.unsupported(state,span,"Data-stack append needs a consistent initialized prefix");
                return Err(());
            }
            Some(next)
        }else{None};
        let storage = &mut state.roots[root];
        match &mut storage.contents {
            Contents::Live(Value::Array(values)) => values.push(item),
            Contents::Live(Value::AbstractArray(length)) => *length = next_length.expect("tracked numeric prefix"),
            _ => unreachable!("checked data-stack backing"),
        }
        storage.last_write = Some(span);
        if fallible {
            Ok(Value::Bool(guaranteed.then_some(true)))
        } else {
            self.prove("HUE-M040", span);
            Ok(Value::Unit)
        }
    }

    pub(super) fn data_truncate(&mut self,state:&mut State,array:&Expr,length:&Expr,span:Span)->Checked<Value>{
        let Value::Int(requested)=self.eval(state,length)? else{
            self.unsupported(state,span,"Array truncate needs a usize length");return Err(());
        };
        let requested=state.narrowed(&requested).clone();
        if matches!(array.ty,Type::HeapArray(_)){return self.heap_truncate(state,array,&requested,span);}
        let (binding,root,_,_)=self.data_backing(state,array)?;
        let created=state.roots[root].created;
        let Contents::Live(contents)=&state.roots[root].contents else{unreachable!("checked data-stack backing");};
        let contents=contents.clone();
        let Some(next)=truncated_prefix(state,contents,&requested,span) else{
            self.unsupported(state,span,"Array truncate needs a tracked initialized prefix");return Err(());
        };
        let Some(next_contents)=next else{return Ok(Value::Unit);};
        state.roots[root].contents=Contents::Invalid(span,"Data-stack truncate invalidated this backing view");
        let next=state.allocate(created,Contents::Live(next_contents));
        state.roots[next].last_write=Some(span);
        state.roots[binding.root].contents=Contents::Live(Value::Owned(next));
        Ok(Value::Unit)
    }

    pub(super) fn data_clear(&mut self, state:&mut State, array:&Expr, span:Span)->Checked<Value> {
        if matches!(array.ty,Type::HeapArray(_)) {return self.heap_clear(state,array,span);}
        let (binding,root,len,_)=self.data_backing(state,array)?;
        if len.max==0 {return Ok(Value::Unit);}
        let created=state.roots[root].created;
        let next_contents=match &state.roots[root].contents {
            Contents::Live(Value::Array(_))=>Value::Array(Vec::new()),
            Contents::Live(Value::AbstractArray(_))=>Value::AbstractArray(Number::exact(0)),
            _=>unreachable!("checked data-stack backing"),
        };
        state.roots[root].contents=Contents::Invalid(span,"Data-stack clear invalidated this backing view");
        let next=state.allocate(created,Contents::Live(next_contents));
        state.roots[next].last_write=Some(span);
        state.roots[binding.root].contents=Contents::Live(Value::Owned(next));
        Ok(Value::Unit)
    }

    pub(super) fn data_remove(&mut self,state:&mut State,array:&Expr,index:&Expr,span:Span)->Checked<Value>{
        let Value::Int(index)=self.eval(state,index)? else{self.unsupported(state,span,"Array remove requires usize index");return Err(());};
        let index=state.narrowed(&index).clone();
        if matches!(array.ty,Type::HeapArray(_)){return self.heap_remove(state,array,&index,span);}
        let Type::DataArray(item,_)=&array.ty else{unreachable!();};
        let (binding,root,_,_)=self.data_backing(state,array)?;
        let created=state.roots[root].created;
        let Contents::Live(contents)=&state.roots[root].contents else{unreachable!("checked data-stack backing");};
        let contents=contents.clone();
        let Some(next)=removed_prefix(state,contents,&index,item,span) else{self.unsupported(state,span,"Array remove needs a tracked initialized Copy prefix");return Err(());};
        let Some((remaining,removed))=next else{return Ok(Value::None);};
        state.roots[root].contents=Contents::Invalid(span,"Data-stack remove invalidated this backing view");
        let next=state.allocate(created,Contents::Live(remaining));
        state.roots[next].last_write=Some(span);state.roots[binding.root].contents=Contents::Live(Value::Owned(next));
        Ok(removed)
    }

    pub(super) fn data_pop(
        &mut self,
        state: &mut State,
        array: &Expr,
        span: Span,
    ) -> Checked<Value> {
        if matches!(array.ty, Type::HeapArray(_)) {
            return self.heap_pop(state, array, span);
        }
        let (binding, root, len, _) = self.data_backing(state, array)?;
        if len.max == 0 {
            return Ok(Value::None);
        }
        let created = state.roots[root].created;
        let old_contents = std::mem::replace(
            &mut state.roots[root].contents,
            Contents::Invalid(span, "Data-stack pop invalidated this backing view"),
        );
        let (remaining,removed) = match old_contents {
            Contents::Live(Value::Array(mut values)) => {
                let removed=values.pop().expect("nonempty initialized prefix");
                (Value::Array(values),Value::Some(Box::new(removed)))
            }
            Contents::Live(Value::AbstractArray(_)) => {
                let Type::DataArray(item, _) = &array.ty else { unreachable!() };
                let value=super::unknown(item).expect("summarized numeric array");
                let mut tracked=Value::Int(Number{min:(len.min-1).max(0),max:len.max-1,symbol:None});
                state.track_number(span,&mut tracked);
                let Value::Int(next)=tracked else{unreachable!()};
                if !assume_less(state,&next,&len,if len.min>0{1}else{0}){
                    self.unsupported(state,span,"Data-stack pop needs a consistent initialized prefix");
                    return Err(());
                }
                let removed=if len.min>0 { Value::Some(Box::new(value)) }else{
                    Value::Maybe(Some(Box::new(super::PresentPayload{value,bounds:vec![],absent_bounds:vec![],present_key:None,outcome_token:None})))
                };
                (Value::AbstractArray(next),removed)
            }
            _=>unreachable!("checked data-stack backing"),
        };
        // A successful pop ends existing views before a slot can be reused.
        let new_root = state.allocate(created, Contents::Live(remaining));
        state.roots[new_root].last_write = Some(span);
        state.roots[binding.root].contents = Contents::Live(Value::Owned(new_root));
        Ok(removed)
    }
}
