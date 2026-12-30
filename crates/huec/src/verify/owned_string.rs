use super::{
    Checked, Checker, Contents, HeapPolicy, Number, Place, SliceWindow, State, Value, add_offsets,
    growth::PushPaths, maybe_owner,
};
use crate::{
    diag::Span,
    ir::{CUSTOM_SLOT_BYTES, Expr, INITIAL_GROWABLE_CAPACITY, OwnedStringOp as Op, Type},
};

const MAX_CAPACITY: i128 = i64::MAX as i128;

pub(super) fn is_transfer(ty: &Type) -> bool {
    ty == &Type::OwnedString
        || matches!(ty, Type::Option(inner) if inner.as_ref() == &Type::OwnedString)
}

pub(super) fn boundary(state: &mut State, ty: &Type, span: Span) -> Value {
    let root = new_backing(
        state,
        Number {
            min: 0,
            max: MAX_CAPACITY,
            symbol: None,
        },
        None,
        span,
    );
    if ty == &Type::OwnedString {
        Value::Owned(root)
    } else {
        maybe_owner(root)
    }
}

fn new_backing(state: &mut State, length: Number, capacity: Option<usize>, span: Span) -> usize {
    let mut length = Value::Int(length);
    state.track_number(span, &mut length);
    let Value::Int(length) = length else {
        unreachable!()
    };
    let root = state.heap(span, Value::AbstractArray(length));
    state.roots[root].growable_capacity =
        capacity.and_then(|capacity| std::num::NonZeroUsize::new(capacity + 1));
    root
}

impl Checker<'_> {
    pub(super) fn owned_string(
        &mut self,
        state: &mut State,
        op: Op,
        args: &[Expr],
        span: Span,
    ) -> Checked<Value> {
        match (op, args) {
            (Op::New, []) => Ok(Value::Owned(new_backing(
                state,
                Number::exact(0),
                Some(0),
                span,
            ))),
            (Op::WithCapacity | Op::FromString | Op::FromBytes, [input]) => {
                self.construct_owned_string(state, op, input, span)
            }
            (Op::Len | Op::Capacity | Op::View, [owner]) => {
                let (_, root, length) = self.owned_string_backing(state, owner, span)?;
                Ok(match op {
                    Op::Len => Value::Int(length),
                    Op::Capacity => Value::Int(state.roots[root].capacity().map_or(
                        Number {
                            min: length.min,
                            max: MAX_CAPACITY,
                            symbol: None,
                        },
                        |capacity| Number::exact(capacity as i128),
                    )),
                    Op::View => {
                        let mut backing = Place::root(root);
                        backing.window = Some(Box::new(SliceWindow {
                            start: Number::exact(0),
                            len: length.clone(),
                        }));
                        self.string_view(state, &[backing], length, span)
                    }
                    _ => unreachable!(),
                })
            }
            (Op::Append, [_, _]) => {
                self.unsupported(
                    state,
                    span,
                    "Recoverable append needs a direct branch so both outcomes can be verified.",
                );
                Err(())
            }
            _ => unreachable!("owned string operands checked in sema"),
        }
    }

    fn construct_owned_string(
        &mut self,
        state: &mut State,
        op: Op,
        input: &Expr,
        span: Span,
    ) -> Checked<Value> {
        self.require_allocation_effect(
            state,
            span,
            "String construction can allocate backing storage",
            None,
        )?;
        let input = self.eval(state, input)?;
        let requested = match op {
            Op::WithCapacity => {
                let Value::Int(requested) = input else {
                    unreachable!()
                };
                state.narrowed(&requested).clone()
            }
            Op::FromString => self.owned_string_input_length(state, &input, span)?,
            Op::FromBytes => {
                let Value::Pointer(pointer) = input else {
                    unreachable!()
                };
                let result = self.checked_string(state, pointer.clone(), span)?;
                if matches!(result, Value::None) {
                    return Ok(Value::None);
                }
                pointer.place.array_len(state).expect("checked byte array")
            }
            _ => unreachable!(),
        };
        let limit = self.owned_string_limit();
        if requested.min > limit {
            return Ok(Value::None);
        }
        let mut capacity = requested.clone();
        if requested.max > 0 && matches!(self.allocation_policy(), HeapPolicy::Refuse) {
            if requested.min > 0 {
                return Ok(Value::None);
            }
            capacity = Number::exact(0);
        } else if requested.max > 0 {
            if !self.allocation_provider(state, span, false, true)? {
                return Err(());
            }
            if capacity.max > limit {
                capacity.max = limit;
                capacity.symbol = None;
            }
        }
        let length = if op == Op::WithCapacity {
            Number::exact(0)
        } else {
            capacity.clone()
        };
        let exact_capacity = capacity.singleton().map(|capacity| capacity as usize);
        let root = new_backing(state, length, exact_capacity, span);
        Ok(if requested.max == 0 {
            Value::Some(Box::new(Value::Owned(root)))
        } else {
            maybe_owner(root)
        })
    }

    fn owned_string_backing(
        &mut self,
        state: &mut State,
        owner: &Expr,
        span: Span,
    ) -> Checked<(Place, usize, Number)> {
        let binding = self.place(state, owner, false)?;
        let Value::Owned(root) = self.inspect_place(state, &binding, &owner.ty, span)? else {
            unreachable!("an initialized string has one backing identity");
        };
        self.record_read(state, &binding, span, None)?;
        let Value::AbstractArray(length) =
            self.live_storage(state, &Place::root(root), span, None)?
        else {
            unreachable!("owned string backing is an initialized byte prefix");
        };
        Ok((binding, root, state.narrowed(length).clone()))
    }

    fn owned_string_input_length(
        &mut self,
        state: &State,
        value: &Value,
        span: Span,
    ) -> Checked<Number> {
        let pointer = self.check_string(state, value, span)?;
        self.record_read(state, &pointer.place, span, None)?;
        Ok(pointer
            .place
            .array_len(state)
            .expect("checked string extent"))
    }

    pub(super) fn try_append_string(
        &mut self,
        mut state: State,
        owner: &Expr,
        suffix: &Expr,
        span: Span,
    ) -> Checked<PushPaths> {
        self.require_allocation_effect(
            &state,
            span,
            "Append can grow string backing storage",
            None,
        )?;
        let (binding, root, length) = self.owned_string_backing(&mut state, owner, span)?;
        let native_loan = super::native_loan_root(&state, &Value::Owned(root)).is_some();
        if native_loan && matches!(self.allocation_policy(), HeapPolicy::SlotProvider) {
            self.unsupported(&state, span, "A native lender's string may grow only under the same hosted allocator contract; custom slot-provider ownership is not established.");
            return Err(());
        }
        let suffix = self.eval(&mut state, suffix)?;
        let suffix_length = self.owned_string_input_length(&state, &suffix, span)?;
        self.live_storage(&state, &binding, span, None)?;
        self.live_storage(&state, &Place::root(root), span, None)?;
        if suffix_length.max == 0 {
            return Ok(PushPaths {
                success: Some(state),
                failure: None,
            });
        }
        let required = add_offsets(&length, &suffix_length);
        let capacity = state.roots[root]
            .capacity()
            .map(|capacity| capacity as i128);
        if capacity.is_some_and(|capacity| required.max <= capacity) {
            if native_loan { self.record_write(&mut state, &binding, span, None)?; }
            state.roots[root].contents = Contents::Live(Value::AbstractArray(required));
            return Ok(PushPaths {
                success: Some(state),
                failure: None,
            });
        }

        let limit = self.owned_string_limit();
        let can_allocate = !matches!(self.allocation_policy(), HeapPolicy::Refuse);
        let in_place = capacity.is_none_or(|capacity| required.min <= capacity);
        if required.min > limit || !in_place && !can_allocate {
            return Ok(PushPaths {
                success: None,
                failure: Some(state),
            });
        }
        state.feasible = false;
        let mut success = state.clone();
        if native_loan { self.record_write(&mut success, &binding, span, None)?; }
        if can_allocate {
            if !self.allocation_provider(&state, span, capacity != Some(0), true)? {
                return Err(());
            }
            let next_capacity = match (capacity, required.singleton()) {
                (Some(capacity), Some(required)) if required > capacity => {
                    let doubled = if capacity == 0 {
                        INITIAL_GROWABLE_CAPACITY as i128
                    } else {
                        capacity * 2
                    };
                    Some(required.max(doubled.min(limit)) as usize)
                }
                _ => None,
            };
            let length = Number {
                min: required.min,
                max: required.max.min(limit),
                symbol: None,
            };
            let new = new_backing(&mut success, length, next_capacity, span);
            if native_loan {
                // The returned graph still belongs to the lender. The new backing
                // is tied to the same exact field and becomes inaccessible at close,
                // just as the original borrowed backing was.
                let storage = &mut success.roots[new];
                storage.heap = false;
                storage.may_alias_external = true;
                storage.stable_reads = true;
                storage.text_backing = Some(Box::new([binding.clone()]));
                storage.text_origin_only = false;
            }
            success.roots[root].contents =
                Contents::Invalid(span, "String growth may relocate the original backing");
            // Replace the exact descriptor. Sibling fields retain their
            // original identities and release obligations.
            *super::peek_place_mut(&mut success, &binding)
                .expect("live local or projected string owner") = Value::Owned(new);
        } else {
            let length = Number {
                min: required.min,
                max: required.max.min(capacity.unwrap_or(limit)),
                symbol: None,
            };
            success.roots[root].contents = Contents::Live(Value::AbstractArray(length));
        }
        Ok(PushPaths {
            success: Some(success),
            failure: Some(state),
        })
    }

    fn owned_string_limit(&self) -> i128 {
        if matches!(self.allocation_policy(), HeapPolicy::SlotProvider) {
            i128::from(CUSTOM_SLOT_BYTES)
        } else {
            MAX_CAPACITY
        }
    }
}
