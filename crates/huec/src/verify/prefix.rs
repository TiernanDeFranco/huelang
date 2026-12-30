//! A checked write-only slice. Only direct first writes to a fresh inline
//! Copy array qualify. Never turn partially initialized storage into a
//! whole array value or a general purpose reference.
use super::{
    Checked, Checker, Contents, Number, Place, Pointer, SliceWindow, State, Value, local_root,
};
use crate::{
    diag::Span,
    ir::{Expr, ExprKind as E, MemoryPredicate as M, Signature, Type},
    syntax::{AllocationEffect, BinOp},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Initialization {
    #[default]
    Ordinary,
    // An abstract output view. Its extent is known, but no element is
    // readable until the inductive store proof completes.
    Output,
    // The AbstractArray extent is the initialized prefix, NOT the physical
    // length of the fixed array. Only a bounded projection may observe it.
    Prefix,
    // One direct inline field. Its adjacent length field is the proven
    // frontier. The record must stay in place and cannot be read as a value.
    Inline(usize),
    // An in-place aggregate. Each direct child has its own checked
    // prefix. The only remaining fields are integer metadata.
    Nested,
}

// Named contracts are lowered to expressions before verification. Only
// unconditional conjuncts qualify as input facts or output guarantees.
fn conjuncts(clause: &Expr, check: &mut impl FnMut(&Expr) -> bool) -> bool {
    match &clause.kind {
        E::Binary(BinOp::And, left, right) => conjuncts(left, check) && conjuncts(right, check),
        _ => check(clause),
    }
}

pub(super) fn has_uninitialized_output_clause(signature: &Signature) -> bool {
    signature.requires.iter().any(|clause| {
        !conjuncts(clause, &mut |part| {
            !matches!(&part.kind, E::MemoryPredicate(M::Uninitialized, args)
                if matches!(args.first().map(|a| &a.ty), Some(Type::Ptr { inner, .. }) if matches!(**inner, Type::Slice(_))))
        })
    })
}

// Passing a writable slice to a read-only contract lowers to a full-view
// coercion, not a subslice. The coercion preserves identity and extent.
fn covers_address(expr: &Expr, parameter: usize) -> bool {
    match &expr.kind {
        E::Local(id) => *id == parameter,
        E::Slice(base) => {
            matches!((&base.ty, &expr.ty),
                (Type::Ptr { mutable: true, inner: from }, Type::Ptr { mutable: false, inner: to })
                    if from == to && matches!(&**from, Type::Slice(_)))
                && matches!(base.kind, E::Local(id) if id == parameter)
        }
        _ => false,
    }
}

pub(super) fn copy_element(ty: &Type) -> bool {
    ty.is_copy() && super::writable_scalar(ty) && super::unknown(ty).is_some()
}

pub(super) fn output_parameter(signature: &Signature) -> Option<usize> {
    if signature.ffi.is_some()
        || signature.foreign.is_some()
        || signature.declared_ensures.is_some()
        || signature.inferred_requirement
        || signature.allocation != AllocationEffect::Free
        || !matches!(signature.ret, Type::Unit | Type::USIZE)
    {
        return None;
    }
    let mut dest = None;
    let mut source = None;
    for (id, param) in signature.params.iter().enumerate() {
        match &param.ty {
            Type::Int(_) => {}
            Type::Ptr {
                mutable: false,
                inner,
            } if !param.mutable
                && source.is_none()
                && matches!(&**inner, Type::Slice(element) if copy_element(element)) =>
            {
                source = Some(id)
            }
            Type::Ptr {
                mutable: true,
                inner,
            } if !param.mutable
                && dest.is_none()
                && matches!(&**inner, Type::Slice(element) if copy_element(element)) =>
            {
                dest = Some(id)
            }
            _ => return None,
        }
    }
    let dest = dest?;
    // Use exactly the same full-extent precondition that allows ordinary
    // modular calls to model two independent slice roots. Do not infer
    // separation merely from the two parameter names.
    if source.is_some() {
        super::disjoint_slice_parameters(signature)?;
    }
    let source_requirement = |clause: &Expr| {
        let Some(src) = source else { return false };
        let len_of = |e: &Expr, param| {
            matches!(&e.kind, E::Len(view)
            if matches!(view.kind, E::Local(id) if id == param))
        };
        match &clause.kind {
            E::MemoryPredicate(M::Disjoint, _) => super::requires_disjoint_views(clause, src, dest),
            E::Binary(BinOp::Le, a, b) => len_of(a, dest) && len_of(b, src),
            E::Binary(BinOp::Ge, a, b) => len_of(a, src) && len_of(b, dest),
            E::Binary(BinOp::Eq, a, b) => {
                len_of(a, src) && len_of(b, dest) || len_of(a, dest) && len_of(b, src)
            }
            _ => false,
        }
    };
    let covers = |clause: &Expr, kind| {
        matches!(&clause.kind, E::MemoryPredicate(op, args)
            if *op == kind && matches!(args.as_slice(), [p,n]
                if matches!(p.kind, E::Local(id) if id == dest)
                && matches!(&n.kind, E::Len(view) if matches!(view.kind, E::Local(id) if id == dest))))
    };
    let returns_length = |clause: &Expr| {
        matches!(&clause.kind,
        E::Binary(BinOp::Eq, left, right)
        if matches!(left.kind,E::Local(usize::MAX))
            && matches!(&right.kind, E::Len(view) if matches!(view.kind, E::Local(id) if id == dest)))
    };
    let on_returned_count = |clause: &Expr, kind| {
        matches!(&clause.kind, E::MemoryPredicate(op, args)
            if *op == kind && matches!(args.as_slice(), [p, n]
                if covers_address(p, dest) &&
                    (matches!(&n.kind, E::Len(view) if matches!(view.kind, E::Local(id) if id == dest))
                    || signature.ret == Type::USIZE && matches!(n.kind, E::Local(usize::MAX)))))
    };
    let mut initializes = false;
    let mut proves_length = signature.ret == Type::Unit;
    let valid_outputs = signature.ensures.iter().all(|clause| {
        conjuncts(clause, &mut |part| {
            if on_returned_count(part, M::Initialized) {
                initializes = true;
                true
            } else if signature.ret == Type::USIZE && returns_length(part) {
                proves_length = true;
                true
            } else {
                // ReadablePrefix adds this fact to Initialized. It does not
                // replace either the initialization or exact length proof.
                on_returned_count(part, M::Readable)
            }
        })
    });
    let mut starts_uninitialized = false;
    let valid_inputs = signature.requires.iter().all(|clause| {
        conjuncts(clause, &mut |part| {
            if covers(part, M::Uninitialized) {
                starts_uninitialized = true;
                true
            } else {
                covers(part, M::Writable) || source_requirement(part)
            }
        })
    });
    if valid_inputs && starts_uninitialized && valid_outputs && initializes && proves_length {
        Some(dest)
    } else {
        None
    }
}

// A local prefix's backing identity is retained across projections, calls
// and scope exit. A whole-array read must still go through live_storage.
pub(super) fn view(state: &State, base: &Expr) -> Option<(Place, Number)> {
    let E::Local(id) = base.kind else { return None };
    let root = local_root(state, id)?;
    let storage = &state.roots[root];
    if storage.initialization != Initialization::Prefix {
        return None;
    }
    let Contents::Live(Value::AbstractArray(len)) = &storage.contents else {
        return None;
    };
    let len = state.narrowed(len).clone();
    let mut place = Place::root(root);
    place.window = Some(Box::new(SliceWindow {
        start: Number::exact(0),
        len: len.clone(),
    }));
    Some((place, len))
}

pub(super) struct Pending {
    root: usize,
    count: Number,
    capacity: usize,
}

impl Pending {
    // The synthetic output pointer exists only for contract evaluation.
    // Compare input provenance with the actual fresh root, never its stand-in.
    pub(super) fn overlaps(&self, pointer: &Pointer) -> bool {
        self.root == pointer.place.root
    }
}

impl Checker<'_> {
    pub(super) fn output_argument(
        &mut self,
        state: &mut State,
        arg: &Expr,
    ) -> Checked<(Value, Pending)> {
        let E::Subslice { base, start, end } = &arg.kind else {
            self.unsupported(
                state,
                arg.span,
                "An output slice requires a fresh array prefix: buffer[0..count].",
            );
            return Err(());
        };
        let (E::Local(local), Type::Inline(_, capacity)) = (&base.kind, &base.ty) else {
            self.unsupported(
                state,
                arg.span,
                "An output slice needs a local fixed array.",
            );
            return Err(());
        };
        let root = self.local_place(state, *local, base.span)?.root;
        if !self.locals[*local].mutable
            || !matches!(start.kind, E::Int(0))
            || !matches!(arg.ty, Type::Ptr { mutable: true, .. })
            || !matches!(state.roots[root].contents, Contents::Uninitialized(_))
        {
            self.unsupported(
                state,
                arg.span,
                "Pass the zero-based prefix of a fresh uninitialized mutable array.",
            );
            return Err(());
        }
        let mut endpoint = self.eval(state, end)?;
        state.track_number(end.span, &mut endpoint);
        let Value::Int(count) = endpoint else {
            unreachable!()
        };
        let limit = Number::exact(*capacity as i128);
        if count.min < 0 || !state.less_or_equal(&count, &limit) {
            self.fail(
                state,
                "HUE-M001",
                arg.span,
                "Output prefix exceeds the proven array capacity",
                state.strictly_less(&limit, &count),
                format!("capacity = {capacity}"),
                "0 <= count <= capacity",
                "Every destination element must exist.",
                "Guard the output count before forming the destination view.",
                vec![],
            );
            return Err(());
        }
        self.prove("HUE-M001", arg.span);
        // The only other possible view is an initialized input checked
        // against the actual root after all arguments are evaluated.
        // The temporary entry model cannot escape the modular call.
        let view = state.allocate(
            arg.span,
            Contents::Live(Value::AbstractArray(count.clone())),
        );
        state.roots[view].initialization = Initialization::Output;
        let pointer = Pointer {
            instance: None,
            place: Place::root(view),
            mutable: true,
            created: arg.span,
        };
        Ok((
            Value::Pointer(pointer),
            Pending {
                root,
                count,
                capacity: *capacity,
            },
        ))
    }

    pub(super) fn publish_output(
        &mut self,
        state: &mut State,
        pending: Pending,
        span: Span,
    ) -> Checked<()> {
        let Pending {
            root,
            count,
            capacity,
        } = pending;
        // Later arguments can themselves run code. Recheck the actual root,
        // not a copy of the state from before their evaluation.
        if !matches!(state.roots[root].contents, Contents::Uninitialized(_)) {
            self.unsupported(
                state,
                span,
                "The output array changed while evaluating the arguments.",
            );
            return Err(());
        }
        self.record_write(state, &Place::root(root), span, None)?;
        let storage = &mut state.roots[root];
        if count.singleton() != Some(capacity as i128) {
            storage.initialization = Initialization::Prefix;
        }
        storage.contents = Contents::Live(Value::AbstractArray(count));
        storage.last_write = Some(span);
        Ok(())
    }
}
