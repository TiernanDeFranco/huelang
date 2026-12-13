use super::{Checked, Checker, Contents, HeapPolicy, Place, State, Value};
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
    pub(super) fn try_push(
        &mut self,
        mut state: State,
        array: &Expr,
        item: &Expr,
        span: Span,
    ) -> Checked<PushPaths> {
        let (E::Local(local), Type::HeapArray(item_type)) = (&array.kind, &array.ty) else {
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
        let binding = self.local_place(&state, *local, array.span)?;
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
        let Value::Array(values) = self.live_storage(&state, &backing, array.span, None)? else {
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
    state.roots[binding.root].contents = Contents::Live(Value::Owned(root));
    state.roots[binding.root].last_write = Some(span);
}
