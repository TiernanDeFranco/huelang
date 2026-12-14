use super::{Checked, Checker, Place, Pointer, State, Value, existential::TraitOrigins};
use crate::ir::{Expr, ExprKind as E, Type};

impl Checker<'_> {
    pub(super) fn pack_trait_owner(
        &mut self,
        state: &mut State,
        expr: &Expr,
        owner: &Expr,
        methods: &[usize],
    ) -> Checked<Value> {
        if self.proving_assertion {
            self.unsupported(state, expr.span, "Trait ownership is a runtime operation.");
            return Err(());
        }
        let (Type::TraitOwner(interface), Type::Owner(payload)) = (&expr.ty, &owner.ty) else {
            unreachable!("typed trait owner conversion");
        };
        let value = self.eval(state, owner)?;
        let Value::Owned(root) = value else {
            self.unsupported(
                state,
                expr.span,
                "Trait ownership requires an identified live allocation.",
            );
            return Err(());
        };
        self.inspect_place(state, &Place::root(root), payload, expr.span)?;
        let receiver_ty = Type::Ptr {
            mutable: false,
            inner: payload.clone(),
        };
        self.check_trait_witnesses(state, expr.span, &receiver_ty, interface, methods)?;
        Ok(value)
    }

    pub(super) fn borrow_trait_owner(
        &mut self,
        state: &mut State,
        expr: &Expr,
        owner: &Expr,
    ) -> Checked<Value> {
        if self.proving_assertion {
            self.unsupported(state, expr.span, "Trait borrows are runtime values.");
            return Err(());
        }
        let binding = self.place(state, owner, false)?;
        let Value::Owned(root) = self.inspect_place(state, &binding, &owner.ty, expr.span)? else {
            self.unsupported(
                state,
                expr.span,
                "Trait ownership requires an identified live allocation.",
            );
            return Err(());
        };
        let place = Place::root(root);
        self.live_storage(state, &place, expr.span, None)?;
        Ok(Value::TraitRef(TraitOrigins::One(Pointer {
            instance: None,
            place,
            mutable: false,
            created: expr.span,
        })))
    }

    pub(super) fn pack_trait_inline(
        &mut self,
        state: &mut State,
        expr: &Expr,
        value: &Expr,
        methods: &[usize],
    ) -> Checked<Value> {
        if self.proving_assertion {
            self.unsupported(state, expr.span, "Inline trait values are runtime values.");
            return Err(());
        }
        let Type::TraitInline(interface) = &expr.ty else {
            unreachable!("typed inline trait packing");
        };
        self.eval(state, value)?;
        let receiver_ty = Type::Ptr {
            mutable: false,
            inner: Box::new(value.ty.clone()),
        };
        self.check_trait_witnesses(state, expr.span, &receiver_ty, interface, methods)?;
        // The witnesses establish the usable interface. The backing's initialization
        // and move status are tracked independently of the concrete contents.
        Ok(Value::Unit)
    }

    pub(super) fn borrow_trait_inline(
        &mut self,
        state: &mut State,
        expr: &Expr,
        value: &Expr,
    ) -> Checked<Value> {
        if self.proving_assertion {
            self.unsupported(state, expr.span, "Trait borrows are runtime values.");
            return Err(());
        }
        let place = self.place(state, value, false)?;
        // A variable index can keep its backing identity when the bounds were
        // proved by place() and every slot in the tracked array is initialized.
        let initialized_slot = matches!(place.selectors.as_slice(), [selector] if selector.exact().is_none())
            && matches!(&value.kind, E::Index(base, _) if matches!(base.ty, Type::HeapArray(_) | Type::Inline(..)))
            && matches!(
                self.live_storage(state, &place, expr.span, None)?,
                Value::Array(_)
            );
        if !initialized_slot {
            self.inspect_place(state, &place, &value.ty, expr.span)?;
        }
        Ok(Value::TraitRef(TraitOrigins::One(Pointer {
            instance: None,
            place,
            mutable: false,
            created: expr.span,
        })))
    }
}
