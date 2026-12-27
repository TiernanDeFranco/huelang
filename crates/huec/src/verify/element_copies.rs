//! Element snapshots are ghost values, never addresses or byte comparisons.
//! The ordinary evaluator still checks each read, write and entry access.
use super::*;
use crate::ir::ExprKind as E;

// Only direct slice parameters own symbolic samples. Coordinates below are
// relative to the backing, not a possibly offset subslice. Never use an
// interval as an identity: unrelated indices can have the same bounds.
pub(super) fn key(state: &State, place: &Place, index: &Number) -> Option<ReadIndex> {
    if !state.roots[place.root].track_elements || place.selectors.len() != 1 {
        return None;
    }
    // A branch can narrow a parameter to one possible value. Keep the
    // identity obtained before the branch so old and current cells agree.
    index
        .symbol
        .clone()
        .map(ReadIndex::Symbol)
        .or_else(|| index.singleton().map(ReadIndex::Exact))
}

impl Checker<'_> {
    pub(super) fn snapshot_entry_elements(
        &mut self,
        state: &mut State,
        sig: &Signature,
    ) -> Checked<()> {
        let requests = ghost::requests(sig);
        if !requests.iter().any(|e| {
            matches!(
                e.kind,
                E::Old {
                    element: Some(_),
                    ..
                }
            )
        }) {
            return Ok(());
        }
        // A destination can be another checked, disjoint slice. Every
        // implicit source read still needs its own entry access proof.
        for (id, param) in sig.params.iter().enumerate() {
            if matches!(&param.ty, Type::Ptr { inner, .. }
                if matches!(inner.as_ref(), Type::Slice(element)
                    if crate::generics::supported_argument(element)))
                && let Some(root) = local_root(state, id)
                && let Contents::Live(Value::Pointer(view)) = &state.roots[root].contents
            {
                let array = view.place.root;
                state.reads.retain(|read| read.array != array);
                state.roots[array].track_elements = true;
            }
        }
        for request in requests {
            let E::Old {
                element: Some(item),
                parameter,
                ..
            } = &request.kind
            else {
                continue;
            };
            let Some(root) = local_root(state, *parameter) else {
                self.unsupported(
                    state,
                    item.span,
                    "The entry argument for this snapshot is unavailable.",
                );
                return Err(());
            };
            let Contents::Live(Value::Pointer(view)) = &state.roots[root].contents else {
                self.unsupported(
                    state,
                    item.span,
                    "Entry element snapshots need a direct slice parameter.",
                );
                return Err(());
            };
            let backing = view.place.root;
            if state.roots[backing].initialization != prefix::Initialization::Ordinary {
                self.unsupported(
                    state,
                    item.span,
                    "An output view has no initialized elements to snapshot on entry.",
                );
                return Err(());
            }
            self.eval_proof(state, item)?;
        }
        state.entry_reads = state
            .reads
            .iter()
            .filter(|s| state.roots[s.array].track_elements)
            .cloned()
            .collect();
        Ok(())
    }
}

impl ReadIndex {
    fn coordinate(&self) -> Number {
        match self {
            Self::Exact(n) => Number::exact(*n),
            Self::Symbol(s) => Number {
                min: 0,
                max: u64::MAX as i128,
                symbol: Some(s.clone()),
            },
        }
    }
}

impl State {
    fn separate_index(&self, read: &ReadIndex, written: &Number) -> bool {
        let saved = read.coordinate();
        compare_numbers(
            self,
            BinOp::Eq,
            self.narrowed(&saved),
            self.narrowed(written),
        ) == Some(Some(false))
    }

    // Preserve only sampled cells on the very same backing that the
    // projected call effect provably misses. Never infer inequality from
    // different symbols, even when both parameters have known bounds.
    pub(super) fn unaffected_cells(&self, place: &Place, index: Option<&Number>) -> Vec<SliceRead> {
        let [selector] = place.selectors.as_slice() else {
            return Vec::new();
        };
        if !self.roots[place.root].track_elements {
            return Vec::new();
        }
        let projected = Number {
            min: selector.first as i128,
            max: selector.last as i128,
            symbol: None,
        };
        let written = index.unwrap_or(&projected);
        self.reads
            .iter()
            .filter(|s| s.array == place.root && self.separate_index(&s.index, written))
            .cloned()
            .collect()
    }

    fn known_element(&self, array: usize, index: &ReadIndex) -> Option<&Value> {
        let sample = self
            .reads
            .iter()
            .find(|s| s.array == array && &s.index == index)?;
        match &self.roots[sample.value].contents {
            Contents::Live(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn sample_element(
        &mut self,
        array: usize,
        index: ReadIndex,
        value: Value,
        at: Span,
    ) -> Value {
        if let Some(known) = self.known_element(array, &index) {
            return self.with_range(known.clone());
        }
        self.remember_element(array, index, value, at)
    }

    pub(super) fn remember_element(
        &mut self,
        array: usize,
        index: ReadIndex,
        mut value: Value,
        at: Span,
    ) -> Value {
        // The same root graph as ordinary slice reads keeps these snapshots
        // alive across CFG compaction. The budget affects precision only.
        if self.reads.len() >= 64 {
            return value;
        }
        if let Value::OpaqueCopy(token @ None) = &mut value {
            *token = Some(self.allocate(at, Contents::Live(Value::Unit)));
        }
        self.track_number(at, &mut value);
        let root = self.allocate(at, Contents::Live(value.clone()));
        self.reads.push(SliceRead {
            array,
            index,
            value: root,
        });
        value
    }

    // A single typed store can leave a prior sample valid. If the indices
    // differ, the store misses that cell. If they coincide, the written value
    // must agree with the current sample. This holds for a copied value and
    // for reciprocal entry copies: old(a[i]) == old(a[j]) whenever i == j.
    // Match both coordinates on the very same backing, never just the type,
    // interval, or parameter name. Opaque writes cannot use this rule.
    pub(super) fn preserved_elements(
        &self,
        array: usize,
        index: &ReadIndex,
        value: &Value,
        ty: &Type,
    ) -> Vec<SliceRead> {
        let matches_entry = |key: &ReadIndex, candidate: &Value| {
            self.entry_reads.iter().any(|s| {
                s.array == array
                    && &s.index == key
                    && matches!(&self.roots[s.value].contents, Contents::Live(original)
                    if same_value(self, ty, candidate, original) == Some(true))
            })
        };
        self.reads
            .iter()
            .filter(|s| {
                if s.array != array || &s.index == index {
                    return false;
                }
                let Contents::Live(current) = &self.roots[s.value].contents else {
                    return false;
                };
                self.separate_index(&s.index, &index.coordinate())
                    || same_value(self, ty, current, value) == Some(true)
                    || matches_entry(&s.index, value) && matches_entry(index, current)
            })
            .cloned()
            .collect()
    }

    pub(super) fn forget_elements(&mut self, written: usize) {
        // A mutable entry reference can denote externally visible storage.
        // Do not rely on the distinct roots assigned to incoming references.
        let external =
            self.roots[written].may_alias_external || self.statics.definition(written).is_some();
        self.reads.retain(|read| {
            !self.roots[read.array].track_elements || (!external && read.array != written)
        });
    }
}

// Reconstruct only an already evaluated, effect-free contract subscript.
// At a call this uses the original argument bindings, before any havoc.
fn coordinate(state: &State, expr: &Expr) -> Option<(Place, Number)> {
    let E::Index(base, index) = &expr.kind else {
        return None;
    };
    let Value::Pointer(view) = peek_value(state, base)? else {
        return None;
    };
    let mut place = view.place.clone();
    let index = peek_number(state, index)?;
    if index.min < 0 || !state.strictly_less(&index, &place.array_len(state)?) {
        return None;
    }
    let index = match place.window.take() {
        Some(window) => add_offsets(state.narrowed(&window.start), &index),
        None => index,
    };
    place.selectors.push(Selector::from_number(&index));
    Some((place, index))
}

pub(super) fn peek<'a>(state: &'a State, item: &Expr) -> Option<&'a Value> {
    let (place, index) = coordinate(state, item)?;
    if let Some(key) = key(state, &place, &index) {
        return state.known_element(place.root, &key);
    }
    peek_place(state, &place)
}

pub(super) fn same_value(
    state: &State,
    ty: &Type,
    current: &Value,
    original: &Value,
) -> Option<bool> {
    match (current, original) {
        (Value::OpaqueCopy(Some(a)), Value::OpaqueCopy(Some(b))) if a == b => Some(true),
        // Unknowns can denote different values. Distinct tokens can also
        // denote equal values. Neither observation establishes inequality.
        _ => equal_product(state, ty, current, original),
    }
}

// Capture unconditional direct guarantees at verified call sites. Reapply
// only the cells they name, leaving every other inferred write unknown.
pub(super) struct Transfer {
    destination: Option<(Place, Option<ReadIndex>)>,
    value: Value,
}

impl Transfer {
    pub(super) fn capture(state: &State, clause: &Expr, visible: usize) -> Option<Self> {
        let E::MemoryPredicate(MemoryPredicate::CopiedFrom, args) = &clause.kind else {
            return None;
        };
        let [dest, old] = args.as_slice() else {
            return None;
        };
        let E::Old {
            element: Some(item),
            ..
        } = &old.kind
        else {
            return None;
        };
        let value = peek(state, item)?.clone();
        let mut roots = Vec::new();
        referenced_roots(&value, &mut roots);
        if roots.iter().any(|&root| root >= visible) {
            return None;
        }
        let destination = if matches!(dest.kind, E::Local(usize::MAX)) {
            None
        } else {
            let (place, index) = coordinate(state, dest)?;
            if place.root >= visible {
                return None;
            }
            let sample = key(state, &place, &index);
            if matches!(&sample, Some(ReadIndex::Symbol(s)) if !symbol_is_visible(s, visible)) {
                return None;
            }
            Some((place, sample))
        };
        Some(Self { destination, value })
    }

    pub(super) fn apply(self, state: &mut State, result: &mut Value, span: Span) {
        match self.destination {
            None => *result = self.value,
            Some((place, Some(key))) => {
                if matches!(
                    state.roots[place.root].contents,
                    Contents::Live(Value::AbstractArray(_))
                ) {
                    state
                        .reads
                        .retain(|r| r.array != place.root || r.index != key);
                    state.remember_element(place.root, key, self.value, span);
                }
            }
            Some((place, None)) => {
                if let Some(slot) = peek_place_mut(state, &place) {
                    *slot = self.value;
                }
            }
        }
    }
}
