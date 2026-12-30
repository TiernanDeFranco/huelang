use super::{
    Checked, Checker, HeapPolicy, Number, Place, PresentPayload, ResourcePermission, State, Value,
    boundary_value, growth::PushPaths, maybe_owner,
};
use crate::{
    diag::Span,
    ir::{Expr, HashMapOp, Int, Type},
};

pub(super) fn is_transfer(ty: &Type) -> bool {
    matches!(ty, Type::HashMap(_))
        || matches!(ty, Type::Option(inner) if matches!(inner.as_ref(), Type::HashMap(_)))
}

pub(super) fn boundary(state: &mut State, ty: &Type, span: Span) -> Value {
    let root = state.heap(span, Value::Unit);
    if matches!(ty, Type::Option(_)) {
        maybe_owner(root)
    } else {
        Value::Owned(root)
    }
}

impl Checker<'_> {
    pub(super) fn hash_map(
        &mut self,
        state: &mut State,
        operation: HashMapOp,
        args: &[Expr],
        span: Span,
    ) -> Checked<Value> {
        let Some((receiver, operands)) = args.split_first() else {
            let root = state.heap(span, Value::Unit);
            state.roots[root].growable_capacity = std::num::NonZeroUsize::new(1);
            return Ok(Value::Owned(root));
        };
        if operation == HashMapOp::Insert {
            let Some((place, root)) = self.prepare_map_insert(state, receiver, operands, span)?
            else {
                return Ok(Value::Bool(Some(false)));
            };
            self.mutate_map(state, receiver, &place, root, span)?;
            state.roots[root].growable_capacity = None;
            return Ok(Value::Bool(None));
        }

        let Type::HashMap(item) = &receiver.ty else {
            unreachable!("a map operation has a typed receiver");
        };
        let (place, root, _) = self.map_operands(
            state,
            receiver,
            operands,
            operation == HashMapOp::Remove,
            span,
        )?;
        let empty = state.roots[root].capacity() == Some(0);

        match operation {
            HashMapOp::New | HashMapOp::Insert => unreachable!(),
            HashMapOp::Len if empty => Ok(Value::Int(Number::exact(0))),
            HashMapOp::Len => Ok(Value::Int(Number::full(&Int {
                signed: false,
                bits: 64,
            }))),
            HashMapOp::ContainsKey => Ok(Value::Bool(empty.then_some(false))),
            HashMapOp::Get | HashMapOp::Remove if empty => Ok(Value::None),
            HashMapOp::Get if **item == Type::OwnedString => {
                let view = self.string_view(
                    state,
                    &[Place::root(root)],
                    Number {
                        min: 0,
                        max: i128::from(i64::MAX),
                        symbol: None,
                    },
                    span,
                );
                Ok(Value::Maybe(Some(Box::new(PresentPayload {
                    value: view,
                    bounds: Vec::new(),
                    absent_bounds: Vec::new(),
                    present_key: None,
                    outcome_token: None,
                }))))
            }
            HashMapOp::Get => Ok(Value::Maybe(None)),
            HashMapOp::Remove => {
                self.mutate_map(state, receiver, &place, root, span)?;
                self.report.reached_deallocation = true;
                self.resource_permission(state, span, ResourcePermission::Deallocate, None)?;
                let result = Type::Option(if **item==Type::Unit {Box::new(Type::Bool)}else{item.clone()});
                Ok(boundary_value(state, &result, span).expect("supported map value type"))
            }
        }
    }

    pub(super) fn try_insert_hash_map(
        &mut self,
        mut state: State,
        args: &[Expr],
        span: Span,
    ) -> Checked<PushPaths> {
        let [receiver, operands @ ..] = args else {
            unreachable!("insert requires a map receiver");
        };
        let Some((place, root)) = self.prepare_map_insert(&mut state, receiver, operands, span)?
        else {
            return Ok(PushPaths {
                success: None,
                failure: Some(state),
            });
        };

        state.feasible = false;
        let mut success = state.clone();
        self.mutate_map(&mut success, receiver, &place, root, span)?;
        success.roots[root].growable_capacity = None;
        Ok(PushPaths {
            success: Some(success),
            failure: Some(state),
        })
    }

    fn prepare_map_insert(
        &mut self,
        state: &mut State,
        receiver: &Expr,
        operands: &[Expr],
        span: Span,
    ) -> Checked<Option<(Place, usize)>> {
        let (place, root, incoming) = self.map_operands(state, receiver, operands, true, span)?;
        self.require_allocation_effect(state, span, "This call may grow a hash map", None)?;

        // The attempted insert consumes the value before either outcome. The table
        // is the sole holder of any accepted owner. Remove gives it a fresh proof
        // identity, so a pre-insertion alias cannot become usable again.
        self.drop_value(state, incoming.expect("insert has a value argument"), span);
        let empty = state.roots[root].capacity() == Some(0);
        let can_allocate = !matches!(self.allocation_policy(), HeapPolicy::Refuse);
        if can_allocate {
            if !self.allocation_provider(state, span, !empty, true)? {
                return Err(());
            }
        } else if empty {
            return Ok(None);
        }
        let Type::HashMap(item) = &receiver.ty else {
            unreachable!("an insert has a typed map receiver");
        };
        // First allocation can fail partway and release its scratch storage.
        // With refusal, an existing entry can still release an old owner.
        if (can_allocate && empty) || (!can_allocate && item.needs_drop()) {
            self.report.reached_deallocation = true;
            self.resource_permission(state, span, ResourcePermission::Deallocate, None)?;
        }
        Ok(Some((place, root)))
    }

    fn map_operands(
        &mut self,
        state: &mut State,
        receiver: &Expr,
        operands: &[Expr],
        write: bool,
        span: Span,
    ) -> Checked<(Place, usize, Option<Value>)> {
        let place = self.place(state, receiver, write)?;
        let key = operands
            .first()
            .map(|key| self.eval(state, key))
            .transpose()?;
        let incoming = operands
            .get(1)
            .map(|value| self.eval(state, value))
            .transpose()?;
        if let Some(key) = &key {
            let pointer = self.check_string(state, key, operands[0].span)?;
            self.record_read(state, &pointer.place, span, None)?;
        }
        let Value::Owned(root) = self.inspect_place(state, &place, &receiver.ty, span)? else {
            unreachable!("HashMap has unique owning storage");
        };
        self.record_read(state, &place, span, None)?;
        Ok((place, root, incoming))
    }

    fn mutate_map(
        &mut self,
        state: &mut State,
        receiver: &Expr,
        binding: &Place,
        root: usize,
        span: Span,
    ) -> Checked<()> {
        if matches!(&receiver.ty, Type::HashMap(item) if **item == Type::OwnedString) {
            state.invalidate_written_text(&Place::root(root), span);
        }
        self.record_write(state, binding, span, None)
    }
}
