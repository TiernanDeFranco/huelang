//! Forward checked, guarded copies through one optional delegated update.
//! Coordinates in the summary are field numbers, never proof-local symbols.
use super::*;
use crate::ir::{EntryMatch, ExprKind as E, ForwardedAction as Action, ForwardedCopy as Rule};

#[derive(Default)]
pub(super) struct Guarantees {
    pub(super) copies: Vec<Rule>,
    pub(super) required_match: Option<Box<EntryMatch>>,
}

fn length(expr: &Expr) -> Option<[usize; 2]> {
    let E::Field(record, field) = &expr.kind else {
        return None;
    };
    let (owner, path) = record.prefix_owner()?;
    if !matches!(owner.kind, E::Local(0)) || *field != path.prefix.len {
        return None;
    }
    Some([path.child?, *field])
}

fn column(expr: &Expr) -> Option<[usize; 2]> {
    let (owner, path) = expr.prefix_data()?;
    if !matches!(owner.kind, E::Local(0)) {
        return None;
    }
    Some([path.child?, path.prefix.data])
}

fn entry_tail(expr: &Expr) -> Option<([usize; 2], usize, &[usize])> {
    let E::Old {
        parameter: 0,
        element: Some(item),
        fields,
        ..
    } = &expr.kind
    else {
        return None;
    };
    let E::Index(base, index) = &item.kind else {
        return None;
    };
    let E::Binary(BinOp::Sub, len, one) = &index.kind else {
        return None;
    };
    let data = column(base)?;
    let [child, len] = length(len)?;
    if !matches!(one.kind, E::Int(1)) || data[0] != child {
        return None;
    }
    Some((data, len, fields))
}

// Match only the verified helper's actual contract. A write limit alone
// never specifies the replacement value, or even that a store occurred.
fn rule(expr: &Expr, selector: [usize; 2], field: usize) -> Option<Rule> {
    let E::Binary(BinOp::Or, guard, post) = &expr.kind else {
        return None;
    };
    let E::Binary(BinOp::Ge, index, bound) = &guard.kind else {
        return None;
    };
    if !matches!(index.kind, E::Local(1)) {
        return None;
    }
    let exit_length = length(bound)?;
    let action = match &post.kind {
        E::MemoryPredicate(MemoryPredicate::CopiedFrom, args) => {
            let [dest, source] = args.as_slice() else {
                return None;
            };
            let E::Index(base, index) = &dest.kind else {
                return None;
            };
            let (data, len, []) = entry_tail(source)? else {
                return None;
            };
            if column(base)? != data || !matches!(index.kind, E::Local(1)) {
                return None;
            }
            Action::Tail { data, len }
        }
        E::Binary(BinOp::Eq, dest, value) if matches!(value.kind, E::Local(1)) => {
            let E::Index(base, index) = &dest.kind else {
                return None;
            };
            let (rows, len, [slot]) = entry_tail(index)? else {
                return None;
            };
            Action::Repair {
                data: column(base)?,
                rows,
                len,
                field: *slot,
            }
        }
        _ => return None,
    };
    Some(Rule {
        selector,
        field,
        exit_length,
        action,
    })
}

impl Paths {
    pub(in crate::verify) fn delegation(
        &mut self,
        state: &State,
        locals: &[Local],
        helper: &Signature,
        args: &[Value],
        eligible: bool,
    ) {
        // A boolean result carries no optional copy or match evidence.
        if self.boolean {
            return;
        }
        if self
            .forwarded
            .as_ref()
            .is_some_and(|g| g.copies.is_empty() && g.required_match.is_none())
        {
            return;
        }
        let rules = if eligible && !state.wrote_parameter && self.indexed.is_some() {
            delegated(state, &locals[..self.parameters], helper, args).unwrap_or_default()
        } else {
            Guarantees::default()
        };
        match &mut self.forwarded {
            Some(common) => {
                common.copies.retain(|r| rules.copies.contains(r));
                if common.required_match != rules.required_match {
                    common.required_match = None;
                }
            }
            None => self.forwarded = Some(rules),
        }
    }
}

fn delegated(
    state: &State,
    params: &[Local],
    helper: &Signature,
    args: &[Value],
) -> Option<Guarantees> {
    let [receiver, key] = params else { return None };
    let [target, coordinate] = helper.params.as_slice() else {
        return None;
    };
    let [Value::Pointer(view), Value::Int(index)] = args else {
        return None;
    };
    let Type::Record(record) = &key.ty else {
        return None;
    };
    if receiver.ty != target.ty
        || key.mutable
        || !lookup::key_type(&key.ty)
        || coordinate.ty != Type::USIZE
        || coordinate.mutable
        || target.mutable
        || state.roots[view.place.root].entry_parameter?.get() != 1
        || state.write_alias.is_some()
    {
        return None;
    }
    let input = live(state, local_root(state, 1)?)?;
    let reads = capture(state, &view.place);
    for sample in &reads {
        let Some((i, j)) = sample.index.column else {
            continue;
        };
        if !integer(live(state, sample.value)?, None).is_some_and(|v| equal(state, v, index)) {
            continue;
        }
        for (field, f) in record.fields.iter().enumerate() {
            if f.ty == Type::USIZE
                && equal(
                    state,
                    integer(input, Some(field))?,
                    &sample.index.coordinate(),
                )
            {
                let required_match = reads.iter().find_map(|row| {
                    let (a, b) = row.index.column?;
                    let rule = EntryMatch {
                        selector: [i, j],
                        field,
                        rows: [a, b],
                    };
                    let [slots, count] = rule.lengths(params)?;
                    let backing = live(state, view.place.root)?;
                    let slot = integer(input, Some(field))?;
                    let slot_count = integer(super::field(backing, i)?, Some(slots))?;
                    let row_count = integer(super::field(backing, a)?, Some(count))?;
                    // The selected entry must be the actual delegated
                    // coordinate. A one-sided bound is insufficient.
                    (equal(state, &row.index.coordinate(), index)
                        && state.strictly_less(state.narrowed(slot), state.narrowed(slot_count))
                        && state.strictly_less(state.narrowed(index), state.narrowed(row_count))
                        && equal_product(state, &key.ty, live(state, row.value)?, input)
                            == Some(true))
                    .then(|| Box::new(rule))
                });
                return Some(Guarantees {
                    required_match,
                    copies: helper
                        .ensures
                        .iter()
                        .filter_map(|e| rule(e, [i, j], field))
                        .take(WriteFootprint::MAX_WRITES)
                        .collect(),
                });
            }
        }
    }
    None
}

// Refute a necessary condition for success. A matching key is never
// sufficient: a later check may still reject the update.
pub(in crate::verify) fn contradicted(
    state: &State,
    place: &Place,
    params: &[Local],
    args: &[Value],
    summary: &WriteFootprint,
) -> bool {
    let (rule, vacancy) = match (&summary.required_match, &summary.required_vacancy) {
        (Some(rule), None) if summary.only_on_some => (rule, false),
        (None, Some(rule)) => (rule, true),
        _ => return false,
    };
    let Some([slots, count]) = params.get(..2).and_then(|p| rule.lengths(p)) else {
        return false;
    };
    if !place.selectors.is_empty()
        || place.window.is_some()
        || state.roots[place.root].initialization != prefix::Initialization::Nested
    {
        return false;
    }
    let Some(owner) = live(state, place.root) else {
        return false;
    };
    let Some(slot) = integer(&args[1], Some(rule.field)) else {
        return false;
    };
    let outside = |child, len, index: &Number| {
        field(owner, child)
            .and_then(|c| integer(c, Some(len)))
            .is_some_and(|limit| state.less_or_equal(state.narrowed(limit), state.narrowed(index)))
    };
    if outside(rule.selector[0], slots, slot) {
        return true;
    }
    let reads = capture(state, place);
    let find = |[a, b]: [usize; 2], index: &Number| {
        reads
            .iter()
            .find(|read| {
                read.index.column == Some((a, b)) && equal(state, &read.index.coordinate(), index)
            })
            .and_then(|read| live(state, read.value))
    };
    let Some(Value::Int(row)) = find(rule.selector, slot) else {
        return false;
    };
    if vacancy {
        return field(owner, rule.rows[0])
            .and_then(|c| integer(c, Some(count)))
            .is_some_and(|len| state.strictly_less(state.narrowed(row), state.narrowed(len)));
    }
    outside(rule.rows[0], count, row)
        || find(rule.rows, row).is_some_and(|actual| {
            equal_product(state, &params[1].ty, actual, &args[1]) == Some(false)
        })
}

pub(in crate::verify) struct Pending {
    sample: SliceRead,
    index: Number,
    exit_length: [usize; 2],
}

fn position(n: &Number) -> Option<ReadPosition> {
    n.symbol
        .clone()
        .map(ReadPosition::Symbol)
        .or_else(|| n.singleton().map(ReadPosition::Exact))
}

// Resolve the caller's observations before havoc. The inverse, tail,
// and key field all refer to the original inputs, even for aliased locals.
pub(in crate::verify) fn pending(
    state: &State,
    place: &Place,
    args: &[Value],
    rules: &[Rule],
) -> Vec<Pending> {
    if rules.is_empty() {
        return Vec::new();
    }
    let reads = capture(state, place);
    let find = |[a, b]: [usize; 2], n: &Number| {
        reads
            .iter()
            .find(|s| s.index.column == Some((a, b)) && equal(state, &s.index.coordinate(), n))
    };
    let tail = |data: [usize; 2], len: usize| {
        let n = integer(field(live(state, place.root)?, data[0])?, Some(len))?;
        find(data, &predecessor(state, n)?)
    };
    rules
        .iter()
        .filter_map(|r| {
            let slot = integer(args.get(1)?, Some(r.field))?;
            let victim = find(r.selector, slot)?;
            let index = integer(live(state, victim.value)?, None)?.clone();
            let ([a, b], position, value) = match r.action {
                Action::Tail { data, len } => (data, position(&index)?, tail(data, len)?.value),
                Action::Repair {
                    data,
                    rows,
                    len,
                    field,
                } => {
                    let key = live(state, tail(rows, len)?.value)?;
                    (data, position(integer(key, Some(field))?)?, victim.value)
                }
            };
            Some(Pending {
                sample: SliceRead {
                    array: place.root,
                    index: ReadIndex {
                        column: Some((a, b)),
                        position,
                    },
                    value,
                    pending_outcome: None,
                },
                index,
                exit_length: r.exit_length,
            })
        })
        .collect()
}

// Check the helper's guard with the exit lengths and the present-only
// bounds. Leave the samples subject to normal write invalidation until
// the caller actually takes that outcome.
pub(in crate::verify) fn apply(state: &mut State, result: &Value, pending: Vec<Pending>) {
    let mut present;
    let (proof, token) = match result {
        Value::Some(_) => (&*state, None),
        Value::Maybe(Some(payload)) if payload.outcome_token.is_some() => {
            present = state.clone();
            present.add_bounds(payload.bounds.clone());
            (&present, payload.outcome_token)
        }
        _ => return,
    };
    let accepted: Vec<_> = pending
        .into_iter()
        .filter_map(|mut p| {
            let [i, j] = p.exit_length;
            let len = integer(field(live(proof, p.sample.array)?, i)?, Some(j))?;
            if !proof.strictly_less(proof.narrowed(&p.index), proof.narrowed(len)) {
                return None;
            }
            p.sample.pending_outcome = token.map(|token| {
                Box::new(lookup::Guard::Outcome {
                    token,
                    present: true,
                })
            });
            Some(p.sample)
        })
        .collect();
    state.reads.extend(
        accepted
            .into_iter()
            .take(64usize.saturating_sub(state.reads.len())),
    );
}
