//! Element snapshots are ghost values, never addresses or byte comparisons.
//! The ordinary evaluator still checks each read, write and entry access.
use super::*;
use crate::ir::ExprKind as E;

// A partial record can hold several arrays at the same numeric index.
// Only whole elements qualify. A field of a row has another selector.
struct Cell {
    column: Option<(usize, usize)>,
    selector: Selector,
}

fn cell(state: &State, place: &Place) -> Option<Cell> {
    let root = &state.roots[place.root];
    if !root.track_elements {
        return None;
    }
    match (root.initialization, place.selectors.as_slice()) {
        (prefix::Initialization::Inline(data), [field, index]) if field.exact() == Some(data) => {
            Some(Cell {
                column: None,
                selector: *index,
            })
        }
        (prefix::Initialization::Nested, [child, data, index]) => Some(Cell {
            column: Some((child.exact()?, data.exact()?)),
            selector: *index,
        }),
        (prefix::Initialization::Ordinary, [index]) => Some(Cell {
            column: None,
            selector: *index,
        }),
        _ => None,
    }
}

// Coordinates are relative to the backing, not an offset subslice.
// Never use an interval as an identity.
pub(super) fn key(state: &State, place: &Place, index: &Number) -> Option<ReadIndex> {
    let column = cell(state, place)?.column;
    // A branch can narrow a parameter to one possible value. Keep the
    // identity obtained before the branch so old and current cells agree.
    let position = index
        .symbol
        .clone()
        .map(ReadPosition::Symbol)
        .or_else(|| index.singleton().map(ReadPosition::Exact))?;
    Some(ReadIndex { column, position })
}

impl Checker<'_> {
    // Ordinary indexed stores and checked append pairs share one sample
    // update. The caller must already have checked the appropriate bound.
    pub(super) fn store_element(
        &mut self,
        state: &mut State,
        place: Place,
        target: &Expr,
        result: Value,
        span: Span,
        coordinate: Option<&Number>,
    ) -> Checked<()> {
        let Some(key) = coordinate.and_then(|index| key(state, &place, index)) else {
            return self.store_at(state, place, target, result, span, coordinate);
        };
        let array = place.root;
        let preserved = state.preserved_elements(array, &key, &result, &target.ty);
        self.store_at(state, place, target, result.clone(), span, coordinate)?;
        state.reads.extend(preserved);
        state.remember_element(array, key, result, span);
        Ok(())
    }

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
            if !matches!(
                state.roots[backing].initialization,
                prefix::Initialization::Ordinary
                    | prefix::Initialization::Inline(_)
                    | prefix::Initialization::Nested
            ) {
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
            .filter(|s| s.pending_outcome.is_none() && state.roots[s.array].track_elements)
            .cloned()
            .collect();
        Ok(())
    }
}

impl ReadIndex {
    pub(super) fn coordinate(&self) -> Number {
        match &self.position {
            ReadPosition::Exact(n) => Number::exact(*n),
            ReadPosition::Symbol(s) => Number {
                min: 0,
                max: u64::MAX as i128,
                symbol: Some(s.clone()),
            },
        }
    }
}

impl State {
    // Two distinct observed values cannot occupy the same current cell.
    // At lookup activation we also know the element is an integer or a
    // flat integer key. At a call boundary compare integers only. Never
    // compare inactive variants, pending samples or old values.
    pub(super) fn separate_observed_rows(&mut self, activated: Option<usize>) {
        if self.reads.len() < 2 || self.distinct.len() >= 16 {
            return;
        }
        for (i, a) in self.reads.iter().enumerate() {
            if activated.is_some_and(|id| id != i)
                || a.pending_outcome.is_some()
                || a.index.column.is_none()
                || !self.roots[a.array].track_elements
            {
                continue;
            }
            let ReadPosition::Symbol(x) = &a.index.position else {
                continue;
            };
            let Contents::Live(left) = &self.roots[a.value].contents else {
                continue;
            };
            if activated.is_none() && !matches!(left, Value::Int(_)) {
                continue;
            }
            // For all integer pairs the comparison is symmetric. For one
            // activated lookup the other sample can be on either side.
            let peers = if activated.is_some() {
                &self.reads[..]
            } else {
                &self.reads[..i]
            };
            for b in peers {
                if b.array != a.array
                    || b.index.column != a.index.column
                    || b.pending_outcome.is_some()
                {
                    continue;
                }
                let ReadPosition::Symbol(y) = &b.index.position else {
                    continue;
                };
                let Contents::Live(right) = &self.roots[b.value].contents else {
                    continue;
                };
                if self.same_symbol(x, y) {
                    continue;
                }
                let differs = match (left, right) {
                    (Value::Int(u), Value::Int(v)) => self.observed_unequal(u, v),
                    (Value::Record(u), Value::Record(v)) if activated.is_some() => {
                        u.iter().zip(v).any(|(p, q)| match (p, q) {
                            (Value::Int(m), Value::Int(n)) => self.observed_unequal(m, n),
                            _ => false,
                        })
                    }
                    _ => false,
                };
                if differs && !self.known_distinct(&a.index.coordinate(), &b.index.coordinate()) {
                    // The symbols identify the evaluated positions, not
                    // the backing. Ordinary CFG compaction retires them.
                    self.distinct.push((x.clone(), y.clone()));
                    if self.distinct.len() >= 16 {
                        return;
                    }
                }
            }
        }
    }

    fn observed_unequal(&self, a: &Number, b: &Number) -> bool {
        if compare_numbers(self, BinOp::Eq, self.narrowed(a), self.narrowed(b)) == Some(Some(false))
        {
            return true;
        }
        let (Some(a), Some(b)) = (&a.symbol, &b.symbol) else {
            return false;
        };
        self.upper_bounds.iter().any(|r| {
            r.strict
                && ((self.same_symbol(a, &r.left) && self.same_symbol(b, &r.right))
                    || (self.same_symbol(b, &r.left) && self.same_symbol(a, &r.right)))
        })
    }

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
        let Some(Cell { column, selector }) = cell(self, place) else {
            return Vec::new();
        };
        let projected = Number {
            min: selector.first as i128,
            max: selector.last as i128,
            symbol: None,
        };
        let written = index.unwrap_or(&projected);
        self.reads
            .iter()
            .filter(|s| {
                s.pending_outcome.is_none()
                    && s.array == place.root
                    && s.index.column == column
                    && self.separate_index(&s.index, written)
            })
            .cloned()
            .collect()
    }

    fn known_element(&self, array: usize, index: &ReadIndex) -> Option<&Value> {
        // The entry length at a second append can be a snapshot whose
        // range was refined by the first call. A literal subscript can
        // recover that sample only with a proof of equal coordinates.
        // Several independent samples can become provably equal after a
        // branch. Prefer the exact coordinate so an old-value identity
        // is not accidentally replaced by a less precise alias.
        let mut samples = self.reads.iter().rev().filter(|s| {
            s.pending_outcome.is_none() && s.array == array && s.index.column == index.column
        });
        let sample = samples.clone().find(|s| &s.index == index).or_else(|| {
            samples.find(|s| {
                compare_numbers(
                    self,
                    BinOp::Eq,
                    self.narrowed(&s.index.coordinate()),
                    self.narrowed(&index.coordinate()),
                ) == Some(Some(true))
            })
        })?;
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
            pending_outcome: None,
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
                if s.pending_outcome.is_some()
                    || s.array != array
                    || s.index.column != index.column
                    || &s.index == index
                {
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

    pub(super) fn forget_elements(&mut self, place: &Place) {
        // A mutable entry reference can denote externally visible storage.
        // Do not rely on the distinct roots assigned to incoming references.
        let written = place.root;
        let external =
            self.roots[written].may_alias_external || self.statics.definition(written).is_some();
        let metadata = matches!(self.roots[written].initialization,
            prefix::Initialization::Inline(data) if place.selectors.first()
                .and_then(|s| s.exact()).is_some_and(|field| field != data));
        self.reads.retain(|read| {
            !self.roots[read.array].track_elements
                || (!external && read.array != written)
                || read.array == written
                    && (metadata
                        || read.index.column.is_some_and(|(child, data)| {
                            place
                                .selectors
                                .iter()
                                .zip([child, data])
                                .any(|(s, expected)| {
                                    s.exact().is_some_and(|field| field != expected)
                                })
                        }))
        });
    }
}

// These shapes are produced by the contract type checker. A record field
// has a fixed physical extent and a distinct, mutable live extent.
pub(super) fn backing(expr: &Expr) -> Option<(&Expr, Option<crate::ir::PrefixPath>)> {
    if matches!(expr.kind, E::Local(_)) {
        return Some((expr, None));
    }
    let (pointer, prefix) = expr.prefix_data()?;
    Some((pointer, Some(prefix)))
}

pub(super) fn view_place(
    state: &State,
    pointer: &Pointer,
    prefix: Option<crate::ir::PrefixPath>,
) -> Option<Place> {
    let mut place = pointer.place.clone();
    if let Some(path) = prefix {
        let p = path.prefix;
        place.selectors.extend(path.child.map(Selector::at));
        if !inline_prefix::matches_backing(state, &place, p) {
            return None;
        }
        let Value::Record(fields) = peek_place(state, &place)? else {
            return None;
        };
        let Value::Int(len) = fields.get(p.len)? else {
            return None;
        };
        place.selectors.push(Selector::at(p.data));
        place.window = Some(Box::new(SliceWindow {
            start: Number::exact(0),
            len: state.narrowed(len).clone(),
        }));
    }
    Some(place)
}

// Reconstruct only an already evaluated, effect-free contract subscript.
// At a call this uses the original argument bindings, before any havoc.
pub(super) fn coordinate(state: &State, expr: &Expr, destination: bool) -> Option<(Place, Number)> {
    let E::Index(base, index) = &expr.kind else {
        return None;
    };
    let (parameter, prefix) = backing(base)?;
    let Value::Pointer(view) = peek_value(state, parameter)? else {
        return None;
    };
    let mut place = view_place(state, view, prefix)?;
    let E::Local(owner) = parameter.kind else {
        return None;
    };
    // Only this postcondition destination can designate a slot outside
    // the entry prefix. The callee must prove the ordinary exit read.
    let bound = if let Some(p) = prefix
        && destination
        && index.entry_frontier(owner, prefix)
    {
        Number::exact(p.prefix.capacity as i128)
    } else {
        place.array_len(state)?
    };
    let index = peek_number(state, index)?;
    if index.min < 0 || !state.strictly_less(&index, &bound) {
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
    let (place, index) = coordinate(state, item, false)?;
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

// For a shrinking record, the guarantee about the replacement is only
// useful when the selection is still live after the call. Capture the
// argument value, never the pre-call length, for this disjunction.
struct ExitBound {
    index: Number,
    length: Place,
}

impl ExitBound {
    fn capture(state: &State, expr: &Expr, visible: usize) -> Option<Self> {
        let E::Binary(BinOp::Ge, index, len) = &expr.kind else {
            return None;
        };
        // Before the result slot is bound, local_root(usize::MAX) would
        // select the final argument. Never treat a result or proof local
        // as an entry parameter when capturing the guard.
        let entry = |e: &Expr| matches!(e.kind, E::Local(id) if id < state.locals.len());
        if (!entry(index) && !matches!(index.kind, E::Int(_))) || index.ty != Type::USIZE {
            return None;
        }
        let E::Field(record, field) = &len.kind else {
            return None;
        };
        let (parameter, path) = record.prefix_owner()?;
        let prefix = path.prefix;
        if *field != prefix.len {
            return None;
        }
        if !entry(parameter) {
            return None;
        }
        let Value::Pointer(view) = peek_value(state, parameter)? else {
            return None;
        };
        let mut length = view.place.clone();
        length.selectors.extend(path.child.map(Selector::at));
        if length.root >= visible || !inline_prefix::matches_backing(state, &length, prefix) {
            return None;
        }
        length.selectors.push(Selector::at(*field));
        let index = peek_number(state, index)?;
        if index
            .symbol
            .as_ref()
            .is_some_and(|s| !symbol_is_visible(s, visible))
        {
            return None;
        }
        Some(Self { index, length })
    }

    fn established(&self, state: &State) -> bool {
        matches!(peek_place(state, &self.length), Some(Value::Int(len))
            if state.strictly_less(state.narrowed(&self.index), state.narrowed(len)))
    }
}

// A scalar repair at a captured entry coordinate is also a copy. Limit
// this rule to the same record, an initialized inline array and a direct
// input or literal. In particular, a result must never be interpreted as
// the last argument while the return slot is still unbound.
fn scalar_repair(expr: &Expr) -> Option<(&Expr, &Expr)> {
    let E::Binary(BinOp::Eq, destination, source) = &expr.kind else {
        return None;
    };
    let E::Index(base, index) = &destination.kind else {
        return None;
    };
    let (owner, _) = base.prefix_data()?;
    let E::Local(id) = owner.kind else {
        return None;
    };
    if destination.ty != Type::USIZE
        || source.ty != Type::USIZE
        || !matches!(&index.kind, E::Old {parameter, fields, element:Some(_), ..}
            if *parameter == id && fields.len()==1)
        || !matches!(source.kind, E::Int(_) | E::Local(_))
        || matches!(source.kind, E::Local(usize::MAX))
    {
        return None;
    }
    Some((destination, source))
}

pub(super) fn copy_clause(expr: &Expr) -> bool {
    let candidate = match &expr.kind {
        E::Binary(BinOp::Or, _, right) => right.as_ref(),
        _ => expr,
    };
    matches!(
        candidate.kind,
        E::MemoryPredicate(MemoryPredicate::CopiedFrom, _)
    ) || scalar_repair(candidate).is_some()
}

// Reapply only the cells named by a verified clause whose guard, if
// present, has been discharged in the caller's post-state.
pub(super) struct Transfer {
    destination: Option<(Place, Option<ReadIndex>)>,
    guard: Option<ExitBound>,
    value: Value,
}

impl Transfer {
    pub(super) fn capture(state: &State, clause: &Expr, visible: usize) -> Option<Self> {
        let (clause, guard) = match &clause.kind {
            E::Binary(BinOp::Or, guard, right) => (
                right.as_ref(),
                Some(ExitBound::capture(state, guard, visible)?),
            ),
            _ => (clause, None),
        };
        let (dest, value) = if let Some((dest, source)) = scalar_repair(clause) {
            if matches!(source.kind, E::Local(id) if id >= state.locals.len()) {
                return None;
            }
            (dest, Value::Int(peek_number(state, source)?))
        } else {
            let E::MemoryPredicate(MemoryPredicate::CopiedFrom, args) = &clause.kind else {
                return None;
            };
            let [dest, old] = args.as_slice() else {
                return None;
            };
            let value = match &old.kind {
                // The captured old value can be a scalar projection of a
                // record row. Only its declared projection can be transferred.
                E::Old {
                    element: Some(_), ..
                } => peek_value(state, old)?,
                E::Old {
                    deref: false,
                    fields,
                    element: None,
                    ..
                } if fields.is_empty() => peek_value(state, old)?,
                _ => return None,
            }
            .clone();
            (dest, value)
        };
        let mut roots = Vec::new();
        referenced_roots(&value, &mut roots);
        if roots.iter().any(|&root| root >= visible) {
            return None;
        }
        let destination = if matches!(dest.kind, E::Local(usize::MAX)) {
            None
        } else {
            // Mutable lengths and inverse lookups denote exit coordinates.
            // Never capture their pre-call values as copy destinations.
            if let E::Index(base, index) = &dest.kind
                && inline_prefix::data(base).is_some()
                && !matches!(index.kind, E::Local(_) | E::Int(_) | E::Old { .. })
            {
                return None;
            }
            let (place, index) = coordinate(state, dest, true)?;
            if place.root >= visible {
                return None;
            }
            let sample = key(state, &place, &index);
            if matches!(&sample, Some(ReadIndex { position: ReadPosition::Symbol(s), .. }) if !symbol_is_visible(s, visible))
            {
                return None;
            }
            Some((place, sample))
        };
        Some(Self {
            destination,
            guard,
            value,
        })
    }

    pub(super) fn apply(self, state: &mut State, result: &mut Value, span: Span) {
        if self.guard.is_some_and(|g| !g.established(state)) {
            return;
        }
        match self.destination {
            None => *result = self.value,
            Some((place, Some(key))) => {
                if cell(state, &place).is_some() {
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


// A verified, allocation- and write-free routine returning CopiedFrom a
// directly borrowed stable scalar cell can use the same identity token as
// a checked index read. No proof-local storage or address escapes the call.
pub(super) struct StableScalarCopy {
    array: usize,
    index: ReadIndex,
}

fn stable_scalar_backing(state: &State, array: usize) -> bool {
    let root = &state.roots[array];
    root.stable_reads && !root.track_elements
        && root.initialization == prefix::Initialization::Ordinary
        && matches!(&root.contents, Contents::Live(Value::AbstractArray(Number {
            symbol: Some(Symbol::Length(id)), ..
        })) if *id == array)
}

impl StableScalarCopy {
    pub(super) fn capture(
        state: &State, sig: &Signature, clause: &Expr, visible: usize,
    ) -> Option<Self> {
        let E::MemoryPredicate(MemoryPredicate::CopiedFrom, args) = &clause.kind else {
            return None;
        };
        let [dest, old] = args.as_slice() else { return None; };
        if !matches!(dest.kind, E::Local(usize::MAX))
            || dest.ty != old.ty || !matches!(old.ty, Type::Int(_))
            || peek_value(state, old).is_some()
        { return None; }
        let E::Old { parameter, fields, element: Some(item), .. } = &old.kind else {
            return None;
        };
        if !fields.is_empty() || !matches!(&sig.params.get(*parameter)?.ty,
            Type::Ptr { mutable: false, inner }
                if matches!(inner.as_ref(), Type::Slice(element) if **element == old.ty))
        { return None; }
        let E::Index(base, expression) = &item.kind else { return None; };
        if !matches!(base.kind, E::Local(id) if id == *parameter)
            || !matches!(expression.kind, E::Local(_) | E::Int(_))
        { return None; }
        let (place, index) = coordinate(state, item, false)?;
        if place.root >= visible || place.selectors.len() != 1
            || !stable_scalar_backing(state, place.root)
        { return None; }
        let position = index.singleton().map(ReadPosition::Exact)
            .or_else(|| index.symbol.filter(|s| symbol_is_visible(s, visible)).map(ReadPosition::Symbol))?;
        Some(Self { array: place.root, index: ReadIndex { column: None, position } })
    }

    pub(super) fn apply(self, state: &mut State, result: &mut Value, span: Span) {
        let Value::Int(number) = result else { return; };
        if !stable_scalar_backing(state, self.array) { return; }
        let id = if let Some(sample) = state.reads.iter().find(|sample|
            sample.array == self.array && sample.index == self.index && sample.pending_outcome.is_none())
        {
            sample.value
        } else {
            if state.reads.len() >= 64 { return; }
            let id = state.allocate(span, Contents::Live(Value::Unit));
            state.reads.push(SliceRead {
                array: self.array, index: self.index, value: id, pending_outcome: None,
            });
            id
        };
        number.symbol = Some(Symbol::Snapshot(id));
    }
}