//! Proof-only identity of sized places. Identity never grants access.
use super::{Contents, Place, Pointer, Selector, State, Value, memory_predicates, writable_scalar};
use crate::ir::{Expr, ExprKind as E, MemoryPredicate as M, Signature, Type, WritePath};

pub(super) fn same_place(state: &State, a: &Pointer, b: &Pointer) -> Option<bool> {
    let (a, b) = (&a.place, &b.place);
    // Union alternatives overlap physically; do not infer identity from their logical field indices.
    if a.variant_guard().is_some() || b.variant_guard().is_some() || state.roots[a.root].text_origin_only || state.roots[b.root].text_origin_only { return None; }
    if [a, b]
        .iter()
        .any(|p| p.window.is_some() || !matches!(state.roots[p.root].contents, Contents::Live(_)))
    {
        return None;
    }
    if a.root != b.root {
        // Incoming references may also designate a static. Separate abstract
        // entry roots alone never prove distinct storage.
        let external = |p: &Place| {
            state.roots[p.root].may_alias_external || state.statics.definition(p.root).is_some()
        };
        return (!(external(a) && external(b))).then_some(false);
    }
    if a.selectors.len() != b.selectors.len() {
        return None;
    }
    for (x, y) in a.selectors.iter().zip(&b.selectors) {
        if x.last < y.first || y.last < x.first {
            return Some(false);
        }
        if x.exact().is_none() || y.exact().is_none() {
            return None;
        }
    }
    Some(true)
}

/// At entry, the second reference designates a fixed projection of the first.
/// The relation is established by every caller, never inferred from types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Pair {
    base: usize,
    alias: usize,
    fields: Vec<usize>,
    instance: bool,
    write_alias: bool,
}

fn parameter(expr: &Expr) -> Option<(usize, Vec<usize>)> {
    let mut fields = Vec::new();
    let mut source = expr;
    if let E::Borrow {
        raw: false, place, ..
    } = &expr.kind
    {
        source = place;
        while let E::Field(parent, index) = &source.kind {
            let Type::Record(record) = &parent.ty else {
                return None;
            };
            if record.enum_payloads.is_some() {
                return None;
            }
            fields.push(*index);
            source = parent;
        }
        fields.reverse();
        let E::Deref(pointer) = &source.kind else {
            return None;
        };
        source = pointer;
    }
    let E::Local(id) = source.kind else {
        return None;
    };
    Some((id, fields))
}

fn operands(expr: &Expr) -> Option<(&Expr, &Expr, bool)> {
    match &expr.kind {
        E::MemoryPredicate(op @ (M::SamePlace | M::SameInstance), args) => {
            Some((&args[0], &args[1], *op == M::SameInstance))
        }
        // The old single-object idiom is exact only for two nonempty,
        // same-typed whole objects. Negated range disjointness is not equality.
        E::Not(inner) => {
            let E::MemoryPredicate(M::Disjoint, args) = &inner.kind else {
                return None;
            };
            let [a, n, b, m] = args.as_slice() else {
                return None;
            };
            let (Type::Ptr { inner: x, .. }, Type::Ptr { inner: y, .. }) = (&a.ty, &b.ty) else {
                return None;
            };
            (matches!(n.kind, E::Int(1))
                && matches!(m.kind, E::Int(1))
                && x == y
                && !matches!(**x, Type::Inline(..) | Type::Slice(_))
                && memory_predicates::nonzero_size(x))
            .then_some((a, b, false))
        }
        _ => None,
    }
}

pub(super) fn entry_pair(sig: &Signature) -> Option<Pair> {
    let mut refs = sig
        .params
        .iter()
        .enumerate()
        .filter_map(|(i, p)| match &p.ty {
            Type::Ptr { mutable, inner } => Some((i, *mutable, &**inner)),
            _ => None,
        });
    let (first, fm, ft) = refs.next()?;
    let (second, sm, st) = refs.next()?;
    if refs.next().is_some() || fm && sm || !writable_scalar(ft) || !writable_scalar(st) {
        return None;
    }
    sig.requires
        .iter()
        .filter_map(|expr| {
            let (a, b, instance) = operands(expr)?;
            let (mut base, mut fields) = parameter(a)?;
            let (mut alias, mut other) = parameter(b)?;
            if !other.is_empty() {
                std::mem::swap(&mut base, &mut alias);
                std::mem::swap(&mut fields, &mut other);
            }
            if !other.is_empty()
                || !((base == first && alias == second) || (base == second && alias == first))
            {
                return None;
            }
            Some(Pair {
                base,
                alias,
                fields,
                instance,
                write_alias: if alias == first { fm } else { sm },
            })
        })
        .max_by_key(|pair| pair.instance)
}

impl Pair {
    pub(super) fn install(self, state: &mut State) {
        let base = state.locals[self.base].unwrap();
        let alias = state.locals[self.alias].unwrap();
        let Contents::Live(Value::Pointer(parent)) = &state.roots[base].contents else {
            unreachable!()
        };
        let mut place = parent.place.clone();
        place
            .selectors
            .extend(self.fields.iter().copied().map(Selector::at));
        let token = if self.instance {
            let span = parent.created;
            let token = state.capture_instance(&place, span);
            if self.fields.is_empty() {
                let Contents::Live(Value::Pointer(parent)) = &mut state.roots[base].contents else {
                    unreachable!()
                };
                parent.instance = token;
            }
            token
        } else {
            None
        };
        if self.write_alias {
            state.roots[place.root].stable_reads = false;
        }
        let Contents::Live(Value::Pointer(child)) = &mut state.roots[alias].contents else {
            unreachable!()
        };
        // Preserve the permission of each binding, including the read-only one.
        child.place = place;
        child.instance = token;
        if self.write_alias {
            state.write_alias = Some(Box::new(self));
        }
    }

    // Storage is canonical in the callee. Its write summary must still name
    // the *writable parameter* so nested calls invalidate the caller's field.
    pub(super) fn translate_write(&self, path: &mut WritePath) {
        if path.parameter == self.base {
            path.parameter = self.alias;
            path.projections = path
                .projections
                .strip_prefix(self.fields.as_slice())
                .unwrap_or_default()
                .to_vec();
        }
    }
}

impl State {
    // Reuse the verifier's snapshot arena. A reference keeps its token alive
    // through compaction even if a replacement retired that token.
    pub(super) fn capture_instance(
        &mut self,
        place: &Place,
        span: crate::diag::Span,
    ) -> Option<usize> {
        if place.window.is_some() || place.selectors.iter().any(|s| s.exact().is_none()) {
            return None;
        }
        if let Some((id, _)) = self.instances.iter().find(|(_, p)| p == place) {
            return Some(*id);
        }
        let id = self.allocate(span, Contents::Live(Value::Unit));
        self.instances.push((id, place.clone()));
        Some(id)
    }

    // Replacing a parent replaces its descendants. Updating a field leaves
    // the enclosing instance intact. Unknown indices may hit any covered slot.
    pub(super) fn forget_instances(&mut self, written: &Place) {
        self.forget_elements(written);
        self.instances.retain(|(_, p)| {
            written.root != p.root
                || written.selectors.len() > p.selectors.len()
                || written
                    .selectors
                    .iter()
                    .zip(&p.selectors)
                    .any(|(a, b)| a.last < b.first || b.last < a.first)
        });
    }
}

pub(super) fn same_instance(state: &State, a: &Pointer, b: &Pointer) -> Option<bool> {
    if !same_place(state, a, b)? {
        return Some(false);
    }
    let id = a.instance?;
    // Invalidation can be conservative, so missing evidence cannot prove a negation.
    (b.instance == Some(id)
        && state
            .instances
            .iter()
            .any(|(token, p)| *token == id && *p == a.place))
    .then_some(true)
}
