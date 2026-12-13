//! A checked write-only slice. Only direct first writes to a fresh inline
//! integer array qualify. Never turn partially initialized storage into a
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
}

pub(super) fn output_parameter(signature: &Signature) -> Option<usize> {
    if signature.ffi.is_some()
        || signature.foreign.is_some()
        || signature.declared_ensures.is_some()
        || signature.type_params != 0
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
                && matches!(&**inner, Type::Slice(element) if matches!(**element, Type::Int(_))) =>
            {
                source = Some(id)
            }
            Type::Ptr {
                mutable: true,
                inner,
            } if !param.mutable
                && dest.is_none()
                && matches!(&**inner, Type::Slice(element) if matches!(**element, Type::Int(_))) =>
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
    let initialized = |clause: &Expr| {
        covers(clause, M::Initialized)
            || matches!(&clause.kind,E::MemoryPredicate(M::Initialized,args)
            if matches!(args.as_slice(), [p,n] if matches!(p.kind, E::Local(id) if id == dest)
                 && matches!(n.kind, E::Local(usize::MAX))))
    };
    let publishes = match signature.ensures.as_slice() {
        [e] if signature.ret == Type::Unit => covers(e, M::Initialized),
        [a, b] if signature.ret == Type::USIZE => {
            returns_length(a) && initialized(b) || returns_length(b) && initialized(a)
        }
        _ => false,
    };
    if signature
        .requires
        .iter()
        .any(|e| covers(e, M::Uninitialized))
        && signature
            .requires
            .iter()
            .all(|e| covers(e, M::Uninitialized) || covers(e, M::Writable) || source_requirement(e))
        && publishes
    {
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
