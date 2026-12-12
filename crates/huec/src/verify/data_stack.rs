use super::{Checked, Checker, Contents, Number, Place, State, Value, expression_name};
use crate::diag::{Related, Span};
use crate::ir::{Expr, ExprKind, Type};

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
    ) -> Checked<(Place, usize, usize, usize)> {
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
        let Value::Array(elements) =
            self.live_storage(state, &Place::root(root), array.span, None)?
        else {
            self.unsupported(
                state,
                array.span,
                "The data-stack length is unavailable on this path.",
            );
            return Err(());
        };
        Ok((binding, root, elements.len(), *capacity))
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
        if len == capacity {
            if fallible {
                return Ok(Value::Bool(Some(false)));
            }
            let name = expression_name(array, self.locals);
            self.fail(
                state,
                "HUE-M040",
                span,
                "Data-stack push exceeds the reserved capacity",
                true,
                format!("{name}.len() == {len}; {name}.capacity() == {capacity}"),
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
        let storage = &mut state.roots[root];
        let Contents::Live(Value::Array(values)) = &mut storage.contents else {
            unreachable!("checked data-stack backing");
        };
        // The append initializes only the next slot. Existing pointers and
        // fixed-length views remain valid and keep their original bounds.
        values.push(item);
        storage.last_write = Some(span);
        if fallible {
            Ok(Value::Bool(Some(true)))
        } else {
            self.prove("HUE-M040", span);
            Ok(Value::Unit)
        }
    }

    pub(super) fn data_pop(
        &mut self,
        state: &mut State,
        array: &Expr,
        span: Span,
    ) -> Checked<Value> {
        let (binding, root, len, _) = self.data_backing(state, array)?;
        if len == 0 {
            return Ok(Value::None);
        }
        let created = state.roots[root].created;
        let old_contents = std::mem::replace(
            &mut state.roots[root].contents,
            Contents::Invalid(span, "Data-stack pop invalidated this backing view"),
        );
        let Contents::Live(Value::Array(mut values)) = old_contents else {
            unreachable!("checked data-stack backing");
        };
        let removed = values.pop().expect("nonempty initialized prefix");
        // The physical address does not change. Each successful pop ends
        // every existing view's logical lifetime before a slot can be reused.
        let new_root = state.allocate(created, Contents::Live(Value::Array(values)));
        state.roots[new_root].last_write = Some(span);
        state.roots[binding.root].contents = Contents::Live(Value::Owned(new_root));
        Ok(Value::Some(Box::new(removed)))
    }
}
