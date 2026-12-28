//! Bound writes of optional and boolean updates using checked control flow and
//! entry observations. Never re-evaluate a caller argument.
use super::*;
use crate::ir::{EntryMatch, EntryNumber, IndexedWrite, Local};
pub(super) mod forwarding;

#[derive(Default)]
enum Vacancy {
    #[default]
    Unseen,
    Required(Box<EntryMatch>),
    Unknown,
}

pub(super) struct Paths {
    pub(super) block: usize,
    writes: Vec<bool>,
    may_refuse: Vec<bool>,
    // Every projected effect of a single call refers to the same entry
    // state. A later call cannot describe its writes using those samples.
    pub(super) entry_batch: bool,
    parameters: usize,
    boolean: bool,
    vacancy: Vacancy,
    indexed: Option<Vec<IndexedWrite>>,
    forwarded: Option<forwarding::Guarantees>,
}

impl Paths {
    pub(super) fn new(function: &Function) -> Option<Box<Self>> {
        (matches!(function.signature.ret, Type::Option(_) | Type::Bool)
            && function.signature.params.iter().any(|p| {
                matches!(&p.ty,
                Type::Ptr { mutable: true, inner } if inner.contains_inline_prefix())
            }))
        .then(|| {
            Box::new(Self {
                block: 0,
                writes: vec![false; function.blocks.len()],
                may_refuse: vec![false; function.blocks.len()],
                entry_batch: false,
                parameters: function.signature.params.len(),
                boolean: matches!(function.signature.ret, Type::Bool),
                indexed: Some(Vec::new()),
                vacancy: Vacancy::Unseen,
                forwarded: None,
            })
        })
    }

    pub(super) fn record_write(
        &mut self,
        state: &State,
        place: &Place,
        index: Option<&Number>,
        locals: &[Local],
    ) {
        self.writes[self.block] = true;
        let Some(writes) = &mut self.indexed else {
            return;
        };
        if (!self.boolean && !self.entry_batch)
            || state.write_alias.is_some()
            || state.roots[place.root].entry_parameter.map(|p| p.get()) != Some(1)
            || !matches!(
                state.roots[place.root].initialization,
                prefix::Initialization::Nested
            )
        {
            self.indexed = None;
            return;
        }
        // Inspect the first write before skipping metadata. A write before
        // the guard, even on a false return, must invalidate this rule.
        if self.boolean && !state.wrote_parameter && !matches!(self.vacancy, Vacancy::Unknown) {
            let rule = vacancy(state, place, &locals[..self.parameters]);
            self.vacancy = match (&self.vacancy, rule) {
                (Vacancy::Unseen, Some(r)) => Vacancy::Required(Box::new(r)),
                (Vacancy::Required(old), Some(r)) if **old == r => Vacancy::Required(Box::new(r)),
                _ => Vacancy::Unknown,
            };
        }
        // Only scalar metadata can be ignored. A wider store may overlap
        // every observation, even if another path has a precise witness.
        if let [a, b] = place.selectors.as_slice()
            && let (Some(i), Some(j)) = (a.exact(), b.exact())
            && matches!(
                (crate::ir::WritePath {
                    parameter: 0,
                    projections: vec![i, j]
                })
                .type_in(locals),
                Some(Type::Int(_))
            )
        {
            return;
        }
        if let Some(witness) = index.and_then(|index| {
            infer(
                state,
                place,
                index,
                &locals[..self.parameters],
                self.boolean,
            )
        }) && writes.len() < WriteFootprint::MAX_WRITES
        {
            if !writes.contains(&witness) {
                writes.push(witness);
            }
        } else {
            self.indexed = None;
        }
    }

    pub(super) fn publish(mut self, function: &Function, footprint: &mut WriteFootprint) {
        let indexed = self.indexed.take();
        let forwarded = self.forwarded.take();
        // The indexed limits hold on both outcomes. A separate proof can
        // additionally rule out every parameter write and a true result.
        if self.boolean {
            if let Some(writes) = indexed
                && writes.iter().all(|w| w.valid_for(&function.signature))
            {
                if !writes.is_empty()
                    && let Vacancy::Required(rule) = self.vacancy
                {
                    footprint.required_vacancy = Some(rule);
                }
                footprint.indexed = writes;
            }
            return;
        }
        if self.only_on_some(function) {
            footprint.only_on_some = true;
            if let Some(writes) = indexed
                && writes.iter().all(|w| w.valid_for(&function.signature))
            {
                footprint.indexed = writes;
                if !footprint.indexed.is_empty() {
                    let guarantees = forwarded.unwrap_or_default();
                    footprint.required_match = guarantees.required_match;
                    footprint.forwarded = guarantees
                        .copies
                        .into_iter()
                        .filter(|r| r.valid_for(&function.signature))
                        .collect();
                }
            }
        }
    }

    pub(super) fn record_return(&mut self, state: &State, value: &Value) {
        if self.boolean {
            if !state.wrote_parameter && !matches!(value, Value::Bool(Some(false))) {
                self.vacancy = Vacancy::Unknown;
            }
            return;
        }
        if !matches!(value, Value::Some(_)) {
            self.may_refuse[self.block] = true;
        }
        // No writes on None does not imply that every Some performed
        // the delegated update. Unknown outcomes may also be present.
        if !matches!(value, Value::None) && !state.wrote_parameter {
            self.forwarded = Some(Default::default());
        }
    }

    // Follow both successors even when one was infeasible for the write.
    // A shared return block therefore loses precision, never an effect.
    fn only_on_some(mut self, function: &Function) -> bool {
        let mut pending: Vec<_> = self
            .writes
            .iter()
            .enumerate()
            .filter_map(|(id, &written)| written.then_some(id))
            .collect();
        if pending.is_empty() {
            return false;
        }
        while let Some(id) = pending.pop() {
            if self.may_refuse[id] {
                return false;
            }
            let mut visit = |next| {
                if !std::mem::replace(&mut self.writes[next], true) {
                    pending.push(next);
                }
            };
            match function.blocks[id].end {
                Terminator::Goto(next) => visit(next),
                Terminator::Branch { yes, no, .. } => {
                    visit(yes);
                    visit(no);
                }
                Terminator::Return(_) | Terminator::Unreachable | Terminator::RequirementFailed => {
                }
            }
        }
        true
    }
}

fn field(value: &Value, i: usize) -> Option<&Value> {
    let Value::Record(fields) = value else {
        return None;
    };
    fields.get(i)
}

fn integer(value: &Value, i: Option<usize>) -> Option<&Number> {
    let value = match i {
        Some(i) => field(value, i)?,
        None => value,
    };
    let Value::Int(n) = value else { return None };
    Some(n)
}

fn live(state: &State, root: usize) -> Option<&Value> {
    let Contents::Live(value) = &state.roots.get(root)?.contents else {
        return None;
    };
    Some(value)
}

fn predecessor(state: &State, base: &Number) -> Option<Number> {
    if let Some(n) = base.singleton() {
        return (n > 0).then(|| Number::exact(n - 1));
    }
    let Type::Int(ty) = Type::USIZE else {
        unreachable!()
    };
    let key = ArithmeticKey::from_numbers(BinOp::Sub, ty, base, &Number::exact(1))?;
    Some(Number {
        min: 0,
        max: u64::MAX as i128,
        symbol: Some(state.arithmetic_result(&key)?),
    })
}

fn equal(state: &State, a: &Number, b: &Number) -> bool {
    compare_numbers(state, BinOp::Eq, state.narrowed(a), state.narrowed(b)) == Some(Some(true))
}

// Find an active inverse lookup by an immutable key field. Both limits
// and the inverse still describe entry storage at the first write.
fn vacancy(state: &State, place: &Place, params: &[Local]) -> Option<EntryMatch> {
    let params = params.get(..2)?;
    let [child, data, _] = place.selectors.as_slice() else {
        return None;
    };
    let rows = [child.exact()?, data.exact()?];
    let owner = live(state, place.root)?;
    let key = live(state, local_root(state, 1)?)?;
    let Value::Record(fields) = key else {
        return None;
    };
    for read in &state.reads {
        if read.array != place.root || read.pending_outcome.is_some() {
            continue;
        }
        let Some((i, j)) = read.index.column else {
            continue;
        };
        let Some(Value::Int(row)) = live(state, read.value) else {
            continue;
        };
        for (k, value) in fields.iter().enumerate() {
            let Value::Int(slot) = value else { continue };
            let rule = EntryMatch {
                selector: [i, j],
                field: k,
                rows,
            };
            let Some([slots, count]) = rule.lengths(params) else {
                continue;
            };
            let limit = integer(field(owner, i)?, Some(slots))?;
            let len = integer(field(owner, rows[0])?, Some(count))?;
            if equal(state, slot, &read.index.coordinate())
                && state.strictly_less(state.narrowed(slot), state.narrowed(limit))
                && state.less_or_equal(state.narrowed(len), state.narrowed(row))
            {
                return Some(rule);
            }
        }
    }
    None
}

// A delegated write can be identified by the coordinate itself or by
// a value observed at that coordinate before the first mutation.
fn infer(
    state: &State,
    place: &Place,
    index: &Number,
    params: &[Local],
    boolean: bool,
) -> Option<IndexedWrite> {
    let [child, data, _] = place.selectors.as_slice() else {
        return None;
    };
    let target = [child.exact()?, data.exact()?];
    let Type::Ptr { inner, .. } = &params.first()?.ty else {
        return None;
    };
    let Type::Record(owner) = inner.as_ref() else {
        return None;
    };
    let expected = |number: &Number| {
        for (p, param) in params.iter().enumerate() {
            let Type::Record(record) = &param.ty else {
                continue;
            };
            if param.mutable || !lookup::key_type(&param.ty) {
                continue;
            }
            let Some(value) = local_root(state, p).and_then(|id| live(state, id)) else {
                continue;
            };
            for (i, f) in record.fields.iter().enumerate() {
                if f.ty == Type::USIZE
                    && integer(value, Some(i)).is_some_and(|n| equal(state, n, number))
                {
                    return Some(EntryNumber::ArgumentField(p, i));
                }
            }
        }
        if boolean {
            // Later stores may see a changed length. Compare with the
            // checked old() snapshot, never the current counter.
            let Type::Record(column) = &owner.fields.get(target[0])?.ty else {
                return None;
            };
            let prefix = column.prefix?;
            let path = [target[0], prefix.len];
            let Value::Int(entry) = ghost::peek_old(state, 0, true, &path, None)? else {
                return None;
            };
            return (prefix.data == target[1] && equal(state, entry, number))
                .then_some(EntryNumber::Length(path));
        }
        for (i, f) in owner.fields.iter().enumerate() {
            let Type::Record(record) = &f.ty else {
                continue;
            };
            let Some(prefix) = record.prefix else {
                continue;
            };
            let len = integer(field(live(state, place.root)?, i)?, Some(prefix.len))?;
            if predecessor(state, len).is_some_and(|n| equal(state, &n, number)) {
                return Some(EntryNumber::Predecessor([i, prefix.len]));
            }
        }
        None
    };
    if let Some(expected) = expected(index) {
        return Some(IndexedWrite {
            target,
            observed: None,
            expected,
        });
    }
    // Observations after a prior write need not describe entry storage.
    if boolean {
        return None;
    }
    for read in &state.reads {
        if read.array != place.root
            || read.pending_outcome.is_some()
            || !equal(state, &read.index.coordinate(), index)
        {
            continue;
        }
        let Some((i, j)) = read.index.column else {
            continue;
        };
        let Type::Record(column) = &owner.fields.get(i)?.ty else {
            continue;
        };
        let Type::Inline(element, _) = &column.fields.get(j)?.ty else {
            continue;
        };
        if !lookup::key_type(element) {
            continue;
        }
        let value = live(state, read.value)?;
        let witness = |field| {
            Some(IndexedWrite {
                target,
                observed: Some(([i, j], field)),
                expected: expected(integer(value, field)?)?,
            })
        };
        let found = match value {
            Value::Record(parts) => (0..parts.len()).find_map(|k| witness(Some(k))),
            _ => witness(None),
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

// A sample survives only if every write to that column is impossible at
// its entry coordinate. Missing evidence falls back to ordinary havoc.
pub(super) fn preserved(
    state: &State,
    place: &Place,
    args: &[Value],
    writes: &[IndexedWrite],
) -> Vec<SliceRead> {
    let reads = capture(state, place);
    let separate = |sample: &SliceRead, effect: &IndexedWrite| -> Option<bool> {
        let expected = match effect.expected {
            EntryNumber::ArgumentField(p, i) => integer(args.get(p)?, Some(i))?.clone(),
            EntryNumber::Length([i, j]) => {
                integer(field(live(state, place.root)?, i)?, Some(j))?.clone()
            }
            EntryNumber::Predecessor([i, j]) => predecessor(
                state,
                integer(field(live(state, place.root)?, i)?, Some(j))?,
            )?,
        };
        let index = sample.index.coordinate();
        let observed = if let Some(([i, j], field)) = effect.observed {
            let matching = reads.iter().find(|r| {
                r.index.column == Some((i, j)) && equal(state, &r.index.coordinate(), &index)
            })?;
            integer(live(state, matching.value)?, field)?
        } else {
            &index
        };
        compare_numbers(
            state,
            BinOp::Eq,
            state.narrowed(observed),
            state.narrowed(&expected),
        )
        .map(|r| r == Some(false))
    };
    reads
        .iter()
        .filter(|sample| {
            let Some((i, j)) = sample.index.column else {
                return false;
            };
            let mut affected = writes.iter().filter(|w| w.target == [i, j]).peekable();
            affected.peek().is_some() && affected.all(|w| separate(sample, w) == Some(true))
        })
        .cloned()
        .collect()
}

pub(super) fn capture(state: &State, place: &Place) -> Vec<SliceRead> {
    let root = &state.roots[place.root];
    if !place.selectors.is_empty()
        || place.window.is_some()
        || !root.track_elements
        || !matches!(
            root.initialization,
            prefix::Initialization::Inline(_) | prefix::Initialization::Nested
        )
    {
        return Vec::new();
    }
    state
        .reads
        .iter()
        .filter(|sample| sample.array == place.root && sample.pending_outcome.is_none())
        .cloned()
        .collect()
}

// Keep conditional samples with the ordinary reads so every later write,
// including through aliases and calls, applies the same invalidation rules.
// Neither initialization nor a bound can be established by a saved sample.
pub(super) fn defer(state: &mut State, result: &mut Value, samples: Vec<SliceRead>, span: Span) {
    if samples.is_empty() {
        return;
    }
    let token = match result {
        Value::None => None,
        Value::Maybe(Some(payload)) => {
            let id = state.allocate(span, Contents::Live(Value::Unit));
            payload.outcome_token = Some(id);
            Some(id)
        }
        _ => return,
    };
    for mut sample in samples {
        if state.reads.len() >= 64 {
            break;
        }
        if !state.reads.contains(&sample) {
            sample.pending_outcome = token.map(|id| {
                Box::new(lookup::Guard::Outcome {
                    token: id,
                    present: false,
                })
            });
            state.reads.push(sample);
        }
    }
}

impl State {
    pub(super) fn activate_outcome(&mut self, token: usize, present: bool) {
        for sample in &mut self.reads {
            if matches!(sample.pending_outcome.as_deref(), Some(lookup::Guard::Outcome {token:id, present:branch}) if *id == token && *branch == present)
            {
                sample.pending_outcome = None;
            }
        }
    }
}
