use super::{BinOp, Expr, ExprKind, Number, State, Symbol, Type, peek_number};

// A discriminant snapshot shares the same identity as its scalar range. Store
// explicit masks only when the allowed tags have holes inside that range.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct VariantFacts(Vec<(usize, u128)>);

impl VariantFacts {
    pub(super) fn mask(&self, symbol: &Symbol) -> Option<u128> {
        let Symbol::Snapshot(id) = symbol else {
            return None;
        };
        let index = self.0.binary_search_by_key(id, |(key, _)| *key).ok()?;
        Some(self.0[index].1)
    }

    pub(super) fn set(&mut self, symbol: &Symbol, mask: u128) {
        let Symbol::Snapshot(id) = symbol else {
            return;
        };
        let bounds = bounds(mask);
        let contiguous = interval_mask(bounds.0, bounds.1) == mask;
        match self.0.binary_search_by_key(id, |(key, _)| *key) {
            Ok(index) if contiguous => {
                self.0.remove(index);
            }
            Ok(index) => self.0[index].1 = mask,
            Err(index) if !contiguous => self.0.insert(index, (*id, mask)),
            Err(_) => {}
        }
    }

    pub(super) fn restrict_bounds(
        &mut self,
        symbol: &Symbol,
        min: i128,
        max: i128,
    ) -> Option<(i128, i128)> {
        let Some(mask) = self.mask(symbol) else {
            return Some((min, max));
        };
        let mask = mask & interval_mask(min, max);
        if mask == 0 {
            return None;
        }
        self.set(symbol, mask);
        Some(bounds(mask))
    }

    pub(super) fn remap_roots(&mut self, remap: &[Option<usize>]) {
        self.0.retain_mut(|(id, _)| {
            if let Some(next) = remap[*id] {
                *id = next;
                true
            } else {
                false
            }
        });
    }

    pub(super) fn disjoint(&self, left: &Number, right: &Number) -> bool {
        let left_mask = left.symbol.as_ref().and_then(|symbol| self.mask(symbol));
        let right_mask = right.symbol.as_ref().and_then(|symbol| self.mask(symbol));
        if left_mask.is_none() && right_mask.is_none() {
            return false;
        }
        let left_mask = left_mask.unwrap_or_else(|| interval_mask(left.min, left.max));
        let right_mask = right_mask.unwrap_or_else(|| interval_mask(right.min, right.max));
        left_mask & right_mask == 0
    }

    /// The exact conservative possible discriminant set. Do not truncate a
    /// wider interval: this helper is only valid for the bounded enum domain.
    pub(super) fn possible(&self, number:&Number)->Option<u128>{
        if number.min<0||number.max>=128||number.min>number.max{return None;}
        let interval=interval_mask(number.min,number.max);
        let mask=number.symbol.as_ref().and_then(|symbol|self.mask(symbol)).unwrap_or(interval)&interval;
        (mask!=0).then_some(mask)
    }

    pub(super) fn describe(&self, number: &Number) -> Option<String> {
        let mask = self.mask(number.symbol.as_ref()?)?;
        let tags: Vec<_> = (0..u128::BITS)
            .filter(|tag| mask & (1_u128 << tag) != 0)
            .collect();
        Some(format!("possible discriminants {tags:?}"))
    }
}

fn interval_mask(min: i128, max: i128) -> u128 {
    let min = min.max(0);
    let max = max.min(i128::from(u128::BITS - 1));
    if min > max {
        0
    } else {
        (u128::MAX << min) & (u128::MAX >> (i128::from(u128::BITS - 1) - max))
    }
}

pub(super) fn bounds(mask: u128) -> (i128, i128) {
    debug_assert_ne!(mask, 0);
    (
        i128::from(mask.trailing_zeros()),
        i128::from(u128::BITS - 1 - mask.leading_zeros()),
    )
}

struct TagTest {
    number: Number,
    domain: u128,
    yes: u128,
}

fn tag_test(state: &State, condition: &Expr) -> Option<TagTest> {
    let ExprKind::Binary(op @ (BinOp::Eq | BinOp::Ne), left, right) = &condition.kind else {
        return None;
    };
    let (tag, literal) = if matches!(left.kind, ExprKind::Int(_)) {
        (right, left)
    } else {
        (left, right)
    };
    let ExprKind::Field(base, 0) = &tag.kind else {
        return None;
    };
    let Type::Record(record) = &base.ty else {
        return None;
    };
    let count = record.enum_payloads.as_ref()?.len();
    if count == 0 || count > u128::BITS as usize {
        // Large enums continue to use the existing scalar interval refinement.
        return None;
    }
    let ExprKind::Int(literal) = literal.kind else {
        return None;
    };
    let tag_mask = u32::try_from(literal)
        .ok()
        .and_then(|tag| 1_u128.checked_shl(tag))
        .unwrap_or(0);
    let domain = record.enum_subset().map_or_else(||interval_mask(0,count as i128-1),|set|set.mask);
    Some(TagTest {
        number: peek_number(state, tag)?,
        domain,
        yes: if *op == BinOp::Eq {
            tag_mask
        } else {
            !tag_mask
        } & domain,
    })
}

fn tag_disjunction(state: &State, condition: &Expr) -> Option<TagTest> {
    if let ExprKind::Binary(BinOp::Or, left, right) = &condition.kind {
        let mut left = tag_disjunction(state, left)?;
        let right = tag_disjunction(state, right)?;
        if !matches!(left.number.symbol, Some(Symbol::Snapshot(_)))
            || left.number.symbol != right.number.symbol
            || left.domain != right.domain
        {
            return None;
        }
        left.yes |= right.yes;
        return Some(left);
    }
    let ExprKind::Binary(BinOp::Eq, ..) = &condition.kind else {
        return None;
    };
    tag_test(state, condition)
}

/// Apply a discriminant predicate, returning `None` for other predicates.
pub(super) fn assume(state: &mut State, condition: &Expr, truth: bool) -> Option<bool> {
    let test = if truth && matches!(condition.kind, ExprKind::Binary(BinOp::Or, ..)) {
        tag_disjunction(state, condition)?
    } else {
        tag_test(state, condition)?
    };
    let number = test.number;
    let mask = number
        .symbol
        .as_ref()
        .and_then(|symbol| state.variant_facts.mask(symbol))
        .unwrap_or(test.domain)
        & test.domain & interval_mask(number.min, number.max)
        & if truth { test.yes } else { !test.yes };
    if mask == 0 {
        return Some(false);
    }
    if let Some(symbol) = &number.symbol {
        state.variant_facts.set(symbol, mask);
    }
    let (min, max) = bounds(mask);
    Some(state.narrow(&number, min, max))
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, path::Path};

    use crate::{Check, Session, Settings};

    fn check(source: &str) -> Check {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/valid/checked_lookup.hue");
        Session::check_entry_text(
            &path,
            Settings::default(),
            &BTreeMap::new(),
            format!("enum Event {{ Read(u32), Hangup, Write(u32), Idle }}\n{source}"),
        )
    }

    #[test]
    fn disjunctive_variant_facts_survive_control_flow_and_compact_to_singletons() {
        let check = check(
            r"
                fn work(event: Event) -> u32 {
                    if event is Event::Read || event is Event::Write {
                        #[assert(!(event is Event::Hangup))];
                        #[assert(!(event is Event::Idle))];
                        if !(event is Event::Read) {
                            let write: Event::Write = event;
                            return write.0;
                        }
                        let read: Event::Read = event;
                        return read.0;
                    }
                    0
                }
            ",
        );
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    }

    #[test]
    fn imports_disjunctive_variant_guarantees_from_a_call() {
        let check = check(
            r"
                fn choose(write: bool) -> Event
                    ens: [result is Event::Read || result is Event::Write]
                {
                    if write { return Event::Write(7); }
                    Event::Read(3)
                }
                fn use_result(flag: bool) -> u32 {
                    let event = choose(flag);
                    #[assert(!(event is Event::Hangup))];
                    if !(event is Event::Read) {
                        let write: Event::Write = event;
                        return write.0;
                    }
                    0
                }
            ",
        );
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    }

    #[test]
    fn write_through_an_alias_replaces_the_discriminant_snapshot() {
        let check = check(
            r"
                fn work(mut event: Event, replacement: Event) -> u32 {
                    if event is Event::Read || event is Event::Write {
                        let copy = event;
                        let alias = &mut event;
                        *alias = replacement;
                        #[assert(!(copy is Event::Hangup))];
                        if !(event is Event::Read) {
                            let write: Event::Write = event;
                            return write.0;
                        }
                    }
                    0
                }
            ",
        );
        assert_eq!(check.diagnostics.len(), 1, "{:#?}", check.diagnostics);
        assert_eq!(check.diagnostics[0].code, "HUE-M099");
    }

    #[test]
    fn rejected_narrowing_reports_the_remaining_tags() {
        let check = check(
            r"
                fn wrong(event: Event) {
                    if event is Event::Read || event is Event::Write {
                        let hangup: Event::Hangup = event;
                    }
                }
            ",
        );
        let [diagnostic] = check.diagnostics.as_slice() else {
            panic!("expected one narrowing error, got {:#?}", check.diagnostics);
        };
        assert_eq!(diagnostic.code, "HUE-M099");
        assert!(diagnostic.contradiction);
        assert!(diagnostic.known.iter().any(|fact| fact.contains("[0, 2]")));
    }
}
