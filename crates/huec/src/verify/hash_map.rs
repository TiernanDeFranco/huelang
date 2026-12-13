use super::{Checked, Checker, Number, ResourcePermission, State, Value, maybe_owner};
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

        let may_write = matches!(operation, HashMapOp::Insert | HashMapOp::Remove);
        let place = self.place(state, receiver, may_write)?;
        let key = operands
            .first()
            .map(|key| self.eval(state, key))
            .transpose()?;
        if let Some(value) = operands.get(1) {
            self.eval(state, value)?;
        }
        if let Some(key) = &key {
            let pointer = self.check_string(state, key, operands[0].span)?;
            self.record_read(state, &pointer.place, span, None)?;
        }
        let Value::Owned(root) = self.inspect_place(state, &place, &receiver.ty, span)? else {
            unreachable!("HashMap has unique owning storage");
        };
        self.record_read(state, &place, span, None)?;
        let empty = state.roots[root].capacity() == Some(0);

        match operation {
            HashMapOp::New => unreachable!(),
            HashMapOp::Len if empty => Ok(Value::Int(Number::exact(0))),
            HashMapOp::Len => Ok(Value::Int(Number::full(&Int {
                signed: false,
                bits: 64,
            }))),
            HashMapOp::Get | HashMapOp::Remove if empty => Ok(Value::None),
            HashMapOp::Get => Ok(Value::Maybe(None)),
            HashMapOp::Remove => {
                self.record_write(state, &place, span, None)?;
                self.report.reached_deallocation = true;
                self.resource_permission(state, span, ResourcePermission::Deallocate, None)?;
                Ok(Value::Maybe(None))
            }
            HashMapOp::Insert => {
                use super::HeapPolicy;
                self.require_allocation_effect(state, span, "This call may grow a hash map", None)?;
                let refuses = matches!(
                    self.allocation_policy(),
                    HeapPolicy::Refuse | HeapPolicy::SlotProvider
                );
                if !refuses {
                    self.allocation_provider(state, span, true, false)?;
                }
                if refuses && empty {
                    return Ok(Value::Bool(Some(false)));
                }
                self.record_write(state, &place, span, None)?;
                // A key and bucket ownership never leave the map. Resizing can
                // leave the abstract storage identity intact without exposing
                // a stale view into it. Zero capacity cannot be assumed again.
                state.roots[root].growable_capacity = None;
                Ok(Value::Bool(None))
            }
        }
    }
}
