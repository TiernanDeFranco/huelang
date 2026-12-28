//! Transfer checked indexed facts through integer options. A successful
//! lookup can constrain both the chosen element and an inverse index.
//! These are facts about evaluated arguments, never new read permissions.
use super::*;
use crate::ir::ExprKind as E;

pub(super) fn key_type(ty: &Type) -> bool {
    matches!(ty, Type::Int(_))
        || matches!(ty, Type::Record(r)
        if ty.is_copy() && !r.is_enum_type() && !r.fields.is_empty()
        && r.fields.iter().all(|f| matches!(f.ty, Type::Int(_))))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Guard {
    Present {
        payload: Symbol,
        access: Option<(Number, Number)>,
    },
    Outcome {
        token: usize,
        present: bool,
    },
}

impl Guard {
    pub(super) fn remap(&mut self, remap: &[Option<usize>]) {
        let (payload, access) = match self {
            Self::Present { payload, access } => (payload, access),
            Self::Outcome { token, .. } => {
                *token = remap[*token].expect("retained absence guard");
                return;
            }
        };
        assert!(remap_symbol(payload, remap));
        if access.as_mut().is_some_and(|(slot, len)| {
            [slot, len]
                .into_iter()
                .any(|n| n.symbol.as_mut().is_some_and(|s| !remap_symbol(s, remap)))
        }) {
            *access = None;
        }
    }
}

enum Fact {
    // dense[result.inner()] == wanted
    Element(Value, Number),
    // sparse[wanted.slot] == result.inner()
    Coordinate(Number, Number),
    // An already bounded absolute index in a writable slice.
    Stored(ReadPosition),
}

pub(super) struct Sample {
    array: usize,
    column: Option<(usize, usize)>,
    fact: Fact,
}

pub(super) fn returned_row(e: &Expr) -> bool {
    matches!(&e.kind, E::Inner(option) if matches!(option.kind,E::Local(usize::MAX)))
}

pub(super) fn absent_result(guard: &Expr) -> bool {
    // The parser lowers "present implies condition" to "!present || condition".
    let (test, expected) = match &guard.kind {
        E::Not(inner) => (inner.as_ref(), BinOp::Ne),
        _ => (guard, BinOp::Eq),
    };
    matches!(&test.kind, E::Binary(op, a, b) if *op == expected &&
        matches!((&a.kind, &b.kind),
            (E::Local(usize::MAX), E::None) | (E::None, E::Local(usize::MAX))))
}

fn input_index(args: &[Value], index: &Expr) -> Option<Number> {
    let val = match &index.kind {
        E::Local(id) => args.get(*id)?,
        E::Field(input, field) if key_type(&input.ty) => {
            let E::Local(id) = input.kind else {
                return None;
            };
            let Value::Record(fields) = args.get(id)? else {
                return None;
            };
            fields.get(*field)?
        }
        _ => return None,
    };
    let Value::Int(n) = val else { return None };
    (n.symbol.is_some() || n.singleton().is_some()).then(|| n.clone())
}

// Capture only checked single-guard equalities with immutable parameter
// bindings. Entry contradictions refine the tag, never the write footprint.
#[derive(Default)]
pub(super) struct Update {
    impossible: bool,
    stored: Option<Sample>,
    unchanged: Option<SliceRead>,
}

impl Update {
    pub(super) fn capture(&mut self, state: &State, clause: &Expr, visible: usize) {
        let E::Binary(BinOp::Or, guard, eq) = &clause.kind else {
            return;
        };
        let E::Binary(BinOp::Eq, left, right) = &eq.kind else {
            return;
        };
        if !matches!(left.ty, Type::Int(_)) || left.ty != right.ty {
            return;
        }
        let success = absent_result(guard);
        if success
            && matches!(
                left.kind,
                E::Old {
                    element: Some(_),
                    ..
                }
            )
            && matches!(right.kind, E::Local(id) if id < state.locals.len())
            && let (Some(a), Some(b)) = (peek_number(state, left), peek_number(state, right))
        {
            self.impossible |= compare_numbers(state, BinOp::Eq, &a, &b) == Some(Some(false));
        }
        let refusal = matches!(&guard.kind, E::Binary(BinOp::Ne, a, b)
            if matches!((&a.kind, &b.kind), (E::Local(usize::MAX), E::None)));
        if !(success && returned_row(right) && self.stored.is_none()
            || refusal && self.unchanged.is_none())
        {
            return;
        }
        let E::Index(view, index) = &left.kind else {
            return;
        };
        if !matches!(view.kind, E::Local(_))
            || !matches!(&view.ty, Type::Ptr {mutable:true, inner} if matches!(inner.as_ref(), Type::Slice(_)))
            || !matches!(index.kind, E::Local(_) | E::Int(_))
        {
            return;
        }
        let Some((place, index)) = element_copies::coordinate(state, left, false) else {
            return;
        };
        let storage = &state.roots[place.root];
        if place.root >= visible
            || place.selectors.len() != 1
            || storage.initialization != prefix::Initialization::Ordinary
            || storage.heap
            || storage.growable_capacity.is_some()
            || !matches!(
                storage.contents,
                Contents::Live(Value::Array(_) | Value::AbstractArray(_))
            )
        {
            return;
        }
        let position = match index.symbol {
            Some(s) if symbol_is_visible(&s, visible) => ReadPosition::Symbol(s),
            _ => match index.singleton() {
                Some(i) => ReadPosition::Exact(i),
                None => return,
            },
        };
        if refusal {
            // Restore only this exact sampled cell, never the whole array.
            // Matching absolute positions also handles offset windows.
            let E::Old {
                element: Some(item),
                fields,
                ..
            } = &right.kind
            else {
                return;
            };
            if !fields.is_empty() || !storage.track_elements {
                return;
            }
            let Some((old, offset)) = element_copies::coordinate(state, item, false) else {
                return;
            };
            let key = ReadIndex {
                column: None,
                position,
            };
            if old.root == place.root
                && element_copies::key(state, &old, &offset).as_ref() == Some(&key)
            {
                self.unchanged = state
                    .reads
                    .iter()
                    .rev()
                    .find(|s| {
                        s.array == place.root
                            && s.index == key
                            && s.value < visible
                            && s.pending_outcome.is_none()
                    })
                    .cloned();
            }
            return;
        }
        self.stored = Some(Sample {
            array: place.root,
            column: None,
            fact: Fact::Stored(position),
        });
    }

    pub(super) fn apply(
        self,
        state: &mut State,
        result: &mut Value,
        span: Span,
        on_absence: &mut Vec<SliceRead>,
    ) {
        on_absence.extend(self.unchanged);
        if self.impossible {
            *result = Value::None;
        } else if let Some(sample) = self.stored {
            sample.apply(state, result, span);
        }
    }
}

impl Sample {
    // Only the exact, verified disjunction ties both sides of the equality
    // to presence. An unrelated boolean guard cannot establish a match.
    pub(super) fn capture(state: &State, clause: &Expr, args: &[Value]) -> Option<Self> {
        let E::Binary(BinOp::Or, guard, equality) = &clause.kind else {
            return None;
        };
        if !absent_result(guard) {
            return None;
        }
        let E::Binary(BinOp::Eq, element, expected) = &equality.kind else {
            return None;
        };
        let E::Index(view, index) = &element.kind else {
            return None;
        };
        let (owner, prefix) = element_copies::backing(view)?;
        let E::Local(id) = owner.kind else {
            return None;
        };
        let Type::Ptr {
            mutable: false,
            inner,
        } = &owner.ty
        else {
            return None;
        };
        if prefix.is_none() && !matches!(inner.as_ref(), Type::Slice(_)) {
            return None;
        }
        let Value::Pointer(pointer) = args.get(id)? else {
            return None;
        };
        let place = element_copies::view_place(state, pointer, prefix)?;
        // A symbolic relative row cannot stand in for an absolute offset.
        if place
            .window
            .as_ref()
            .is_some_and(|w| state.narrowed(&w.start).singleton() != Some(0))
        {
            return None;
        }
        let array = place.root;
        let storage = &state.roots[array];
        let column = match (storage.initialization, place.selectors.as_slice()) {
            (prefix::Initialization::Ordinary, [])
                if !storage.heap
                    && storage.growable_capacity.is_none()
                    && matches!(
                        &storage.contents,
                        Contents::Live(Value::Array(_) | Value::AbstractArray(_))
                    ) =>
            {
                None
            }
            (prefix::Initialization::Inline(data), [field]) if field.exact() == Some(data) => None,
            (prefix::Initialization::Nested, [child, data]) => {
                Some((child.exact()?, data.exact()?))
            }
            _ => return None,
        };
        let fact = if returned_row(index) && element.ty == expected.ty && key_type(&element.ty) {
            let E::Local(key) = expected.kind else {
                return None;
            };
            Fact::Element(args.get(key)?.clone(), place.array_len(state)?)
        } else if returned_row(expected) && index.ty == Type::USIZE && element.ty == Type::USIZE {
            // A verified postcondition read proves this bound on the
            // present path. Save the length now, before a possible rebind.
            Fact::Coordinate(input_index(args, index)?, place.array_len(state)?)
        } else {
            return None;
        };
        Some(Self {
            array,
            column,
            fact,
        })
    }

    pub(super) fn apply(self, state: &mut State, result: &mut Value, span: Span) {
        let (value, pending) = match result {
            Value::Maybe(Some(payload)) => (&mut payload.value, true),
            Value::Some(payload) => (payload.as_mut(), false),
            _ => return,
        };
        let Value::Int(row) = value else { return };
        if state.reads.len() >= 64 {
            return;
        }
        // Rehoming assigns a fresh result symbol. Also allocate one for
        // constant and interval-only results so separate calls stay apart.
        let payload = row
            .symbol
            .get_or_insert_with(|| {
                Symbol::Snapshot(state.allocate(span, Contents::Live(Value::Unit)))
            })
            .clone();
        let (position, mut observed, access) = match self.fact {
            Fact::Stored(position) => (position, Value::Int(row.clone()), None),
            Fact::Element(wanted, len) => (
                ReadPosition::Symbol(payload.clone()),
                wanted,
                Some((row.clone(), len)),
            ),
            Fact::Coordinate(slot, len) => {
                let position = match &slot.symbol {
                    Some(s) => ReadPosition::Symbol(s.clone()),
                    None => {
                        ReadPosition::Exact(slot.singleton().expect("checked input coordinate"))
                    }
                };
                (position, Value::Int(row.clone()), Some((slot, len)))
            }
        };
        if !state.roots[self.array].track_elements {
            // The earlier lightweight scalar reads stored tokens, not values.
            state.reads.retain(|read| read.array != self.array);
            state.roots[self.array].track_elements = true;
        }
        if !pending && let Some((slot, len)) = &access {
            assume_less(state, slot, len, 1);
        }
        state.track_number(span, &mut observed);
        let value = state.allocate(span, Contents::Live(observed));
        state.reads.push(SliceRead {
            array: self.array,
            index: ReadIndex {
                column: self.column,
                position,
            },
            value,
            pending_outcome: pending.then(|| Box::new(Guard::Present { payload, access })),
        });
    }
}

impl State {
    pub(super) fn activate_lookup(&mut self, payload: &Value) -> bool {
        let Value::Int(Number {
            symbol: Some(symbol),
            ..
        }) = payload
        else {
            return true;
        };
        let first = self.distinct.len();
        for i in 0..self.reads.len() {
            let guard = &mut self.reads[i].pending_outcome;
            if matches!(guard.as_deref(), Some(Guard::Present {payload, ..}) if payload == symbol)
                && let Guard::Present {
                    access: Some((slot, len)),
                    ..
                } = *guard.take().unwrap()
            {
                assume_less(self, &slot, &len, 1);
                self.separate_observed_rows(Some(i));
            }
        }
        // A different key forces different rows. The inverse contract
        // can also equate both rows to the same sampled integer. Only
        // mutual non-strict bounds establish each link to that witness.
        self.distinct[first..].iter().all(|(x, y)| {
            !self.upper_bounds.iter().any(|edge| {
                !edge.strict
                    && &edge.left == x
                    && self.same_symbol(x, &edge.right)
                    && self.same_symbol(y, &edge.right)
            })
        })
    }
}
