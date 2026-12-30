use super::{
    Checked, Checker, Contents, Number, Place, Pointer, State, Value, add_offsets, assume_less,
    describe_number, expression_name, peek_number, peek_value,
};
use crate::{
    diag::{Related, Span},
    ir::{Expr, ExprKind, Local, MemoryPredicate as Predicate, Type},
};

impl Checker<'_> {
    pub(super) fn memory_predicate(
        &mut self,
        state: &mut State,
        predicate: Predicate,
        operands: &[Expr],
        at: Span,
    ) -> Checked<Value> {
        if !self.proving_assertion {
            self.unsupported(state, at, "Memory predicates require a proof context.");
            return Err(());
        }
        // An effect clause names entry storage. Evaluating a whole inline
        // field here would attempt to read its uninitialized tail.
        if predicate == Predicate::WritesOnly {
            return Ok(Value::Bool(self.checked_write_limit(at).then_some(true)));
        }
        let values: Vec<_> = operands
            .iter()
            .map(|operand| self.eval(state, operand))
            .collect::<Checked<_>>()?;
        // Guarded union projections can overlap other logical fields. The proof-only address predicates remain conservative.
        if values.iter().filter_map(pointer).any(|p| p.place.variant_guard().is_some()) { return Ok(Value::Bool(None)); }
        let zero = Number::exact(0);
        let range = |address: usize, start: Option<usize>, count: usize| {
            let start = start
                .map(|i: usize| number(state, &values[i]))
                .unwrap_or(&zero);
            tracked_range(
                state,
                &operands[address].ty,
                &values[address],
                start,
                number(state, &values[count]),
            )
        };
        let result = match predicate {
            Predicate::WritesOnly => unreachable!("checked before operand evaluation"),
            Predicate::CopiedFrom => {
                super::element_copies::same_value(state, &operands[0].ty, &values[0], &values[1])
            }
            Predicate::Allocated | Predicate::Aligned => pointer(&values[0]).map(|pointer| {
                // Typed local/borrowed provenance supplies alignment. The
                // assertion also requires storage to be live at this point.
                !matches!(
                    state.roots[pointer.place.root].contents,
                    Contents::Invalid(..)
                )
            }),
            Predicate::Readable
            | Predicate::Writable
            | Predicate::Initialized
            | Predicate::Uninitialized => {
                // A pre-existing raw address of the whole array is not a
                // certificate for its tail. Keep an undecidable predicate
                // unknown (including its negation) rather than granting it.
                if matches!(&operands[0].ty, Type::Ptr {inner, ..} | Type::RawPtr {inner, ..} if super::inline_prefix::in_place(inner))
                {
                    return Ok(Value::Bool(None));
                }
                if let Some(p) = pointer(&values[0])
                    && p.place.selectors.is_empty()
                    && p.place.window.is_none()
                    && state.roots[p.place.root].initialization
                        == super::prefix::Initialization::Prefix
                    && predicate != Predicate::Writable
                {
                    let requested = number(state, &values[1]);
                    if let Contents::Live(Value::AbstractArray(prefix)) =
                        &state.roots[p.place.root].contents
                        && state.less_or_equal(requested, state.narrowed(prefix))
                    {
                        return Ok(Value::Bool(match predicate {
                            Predicate::Uninitialized if requested.max == 0 => Some(true),
                            Predicate::Uninitialized if requested.min > 0 => Some(false),
                            Predicate::Uninitialized => None,
                            _ => Some(true),
                        }));
                    }
                    return Ok(Value::Bool(None));
                }
                let range = range(0, None, 1);
                if let Some(range) = range {
                    let has_property = match predicate {
                        Predicate::Readable | Predicate::Initialized => range.initialized,
                        Predicate::Writable => range.mutable,
                        Predicate::Uninitialized => range.uninitialized,
                        _ => unreachable!(),
                    };
                    match (
                        range.in_bounds,
                        has_property,
                        range.count.min,
                        range.count.max,
                    ) {
                        (Some(false), _, _, _) => Some(false),
                        (bounds, true, _, _) | (bounds, _, _, 0) => bounds,
                        (_, false, min, _) if min > 0 => Some(false),
                        _ => None,
                    }
                } else {
                    None
                }
            }
            Predicate::SamePlace => pointer(&values[0])
                .zip(pointer(&values[1]))
                .and_then(|(a, b)| super::identity::same_place(state, a, b)),
            Predicate::SameInstance => pointer(&values[0])
                .zip(pointer(&values[1]))
                .and_then(|(a, b)| super::identity::same_instance(state, a, b)),
            Predicate::Disjoint => {
                let (left, right) = if operands.len() == 4 {
                    (range(0, None, 1), range(2, None, 3))
                } else {
                    (range(0, Some(1), 2), range(3, Some(4), 5))
                };
                disjoint(state, left, right)
            }
        };
        Ok(Value::Bool(result))
    }
}

pub(super) fn assume_range(state: &mut State, address: &Expr, count: &Expr) -> bool {
    let Some(pointer) = peek_value(state, address).and_then(pointer) else {
        return true;
    };
    let Some(length) = extent(state, &address.ty, &pointer.place).0 else {
        return true;
    };
    let Some(count) = peek_number(state, count) else {
        return true;
    };
    // A satisfied requirement supplies a bound over the existing backing
    // extent. It never introduces storage, initialization, or permissions.
    assume_less(state, &count, &length, 0)
}

pub(super) fn describe(
    state: &State,
    condition: &Expr,
    locals: &[Local],
) -> Option<(String, Vec<Related>)> {
    let ExprKind::MemoryPredicate(predicate, operands) = &condition.kind else {
        return None;
    };
    let mut facts = Vec::new();
    match predicate {
        Predicate::CopiedFrom => {
            return Some(("the destination must carry the value of the selected element at function entry".into(), vec![]));
        }
        Predicate::SameInstance => facts.push("both references must name the same current object. Replacing it or an enclosing value requires a fresh reference".into()),
        Predicate::SamePlace => facts.push("both references must name the same live storage and exact projection".into()),
        _ => {}
    }
    let mut related = Vec::new();
    for arg in operands {
        let name = expression_name(arg, locals);
        if arg.ty == Type::USIZE {
            if let Some(number) = peek_number(state, arg) {
                facts.push(describe_number(&name, &number));
            }
            continue;
        }
        let Some(pointer) = peek_value(state, arg).and_then(pointer) else {
            facts.push(format!("no established storage identity for {name}"));
            continue;
        };
        let storage = &state.roots[pointer.place.root];
        let life = match storage.contents {
            Contents::Live(_)
                if storage.initialization == super::prefix::Initialization::Output =>
            {
                "live output awaiting initialization"
            }
            Contents::Live(_)
                if storage.initialization == super::prefix::Initialization::Prefix =>
            {
                "live with an initialized prefix"
            }
            Contents::Live(_) => "live and initialized",
            Contents::Uninitialized(_) => "live and uninitialized",
            Contents::Invalid(span, reason) => {
                related.push(Related {
                    span,
                    message: reason.into(),
                });
                "invalidated"
            }
        };
        let permission = if pointer.mutable {
            "writable"
        } else {
            "read-only"
        };
        facts.push(format!("{name} targets {life}, {permission} storage"));
        if !matches!(storage.contents, Contents::Invalid(..))
            && let (Some(length), _) = extent(state, &arg.ty, &pointer.place)
        {
            facts.push(describe_number(
                &format!("available elements through {name}"),
                &length,
            ));
        }
        related.push(Related {
            span: pointer.created,
            message: format!("Pointer for {name} created here"),
        });
        if storage.created != pointer.created {
            related.push(Related {
                span: storage.created,
                message: format!("Storage for {name} originated here"),
            });
        }
    }
    Some((facts.join(". "), related))
}

fn pointer(value: &Value) -> Option<&Pointer> {
    match value {
        Value::Pointer(pointer) | Value::RawPointer(Some(pointer)) => Some(pointer),
        _ => None,
    }
}

fn number<'a>(state: &'a State, value: &'a Value) -> &'a Number {
    let Value::Int(number) = value else {
        unreachable!("memory count is a checked usize")
    };
    state.narrowed(number)
}

struct Range<'a> {
    place: &'a Place,
    start: Number,
    count: &'a Number,
    end: Number,
    in_bounds: Option<bool>,
    mutable: bool,
    initialized: bool,
    uninitialized: bool,
    nonzero_element: bool,
}

fn tracked_range<'a>(
    state: &'a State,
    ty: &Type,
    value: &'a Value,
    start: &Number,
    count: &'a Number,
) -> Option<Range<'a>> {
    let pointer = pointer(value)?;
    if pointer.place.variant_guard().is_some() || state.roots[pointer.place.root].text_origin_only { return None; }
    let contents = &state.roots[pointer.place.root].contents;
    let output =
        state.roots[pointer.place.root].initialization == super::prefix::Initialization::Output;
    let live_backing = super::text::backing_is_live(state, &pointer.place);
    let initialized = !output && matches!(contents, Contents::Live(_)) && live_backing;
    let uninitialized = (output || matches!(contents, Contents::Uninitialized(_)))
        && pointer.place.selectors.is_empty()
        && pointer.place.window.is_none();
    let end = if start.singleton() == Some(0) {
        count.clone()
    } else if count.singleton() == Some(0) {
        start.clone()
    } else {
        // Both operands are typed usize. The mathematical sum fits i128.
        Number {
            min: start.min + count.min,
            max: start.max + count.max,
            symbol: None,
        }
    };
    let (length, nonzero_element) = extent(state, ty, &pointer.place);
    let in_bounds = if matches!(contents, Contents::Invalid(..)) || !live_backing {
        Some(false)
    } else if let Some(length) = length {
        if state.less_or_equal(&end, &length) {
            Some(true)
        } else if state.strictly_less(&length, &end) {
            Some(false)
        } else {
            None
        }
    } else {
        None
    };
    // Bounds use view-relative coordinates. Alias comparisons use the
    // coordinates of the selected backing array shared by those views.
    let (start, end) = match &pointer.place.window {
        Some(window) => {
            let offset = state.narrowed(&window.start);
            (add_offsets(offset, start), add_offsets(offset, &end))
        }
        None => (start.clone(), end),
    };
    Some(Range {
        place: &pointer.place,
        start,
        count,
        end,
        in_bounds,
        mutable: pointer.mutable,
        initialized,
        uninitialized,
        nonzero_element,
    })
}

fn extent(state: &State, ty: &Type, place: &Place) -> (Option<Number>, bool) {
    let (Type::Ptr { inner, .. } | Type::RawPtr { inner, .. }) = ty else {
        return (None, false);
    };
    match inner.as_ref() {
        Type::Inline(element, length) => {
            (Some(Number::exact(*length as i128)), nonzero_size(element))
        }
        Type::Slice(element) => (place.array_len(state), nonzero_size(element)),
        Type::Str | Type::CStr => (None, false),
        element => (Some(Number::exact(1)), nonzero_size(element)),
    }
}

pub(super) fn disjoint_views(
    state: &State,
    left: (&Type, &Value),
    right: (&Type, &Value),
) -> Option<bool> {
    let left_len = pointer(left.1)?.place.array_len(state)?;
    let right_len = pointer(right.1)?.place.array_len(state)?;
    let zero = Number::exact(0);
    disjoint(
        state,
        tracked_range(state, left.0, left.1, &zero, &left_len),
        tracked_range(state, right.0, right.1, &zero, &right_len),
    )
}

pub(super) fn nonzero_size(ty: &Type) -> bool {
    match ty {
        Type::Int(_)
        | Type::Bool
        | Type::Char
        | Type::CFloat(_)
        | Type::Ptr { .. }
        | Type::RawPtr { .. } => true,
        Type::Inline(element, length) => *length > 0 && nonzero_size(element),
        Type::Record(record) => record.fields.iter().any(|field| nonzero_size(&field.ty)),
        _ => false,
    }
}

fn disjoint(state: &State, left: Option<Range<'_>>, right: Option<Range<'_>>) -> Option<bool> {
    if [&left, &right]
        .into_iter()
        .flatten()
        .any(|range| range.in_bounds == Some(false))
    {
        return Some(false);
    }
    let (left, right) = (left?, right?);
    if left.in_bounds != Some(true) || right.in_bounds != Some(true) {
        return None;
    }
    if left.count.singleton() == Some(0) || right.count.singleton() == Some(0) {
        return Some(true);
    }
    if state.roots[left.place.root].text_backing.is_some()
        || state.roots[right.place.root].text_backing.is_some()
    {
        // A literal has no expiring origins. Its bytes can still alias another
        // read-only argument or a pooled literal, including on fallback paths.
        let may_share_literal = |a: &Range<'_>, b: &Range<'_>| {
            let other = &state.roots[b.place.root];
            state.roots[a.place.root].may_be_literal
                && (other.may_be_literal || (!b.mutable && other.may_alias_external))
        };
        if may_share_literal(&left, &right) || may_share_literal(&right, &left) {
            return None;
        }
        return super::text::separate_backing(state, left.place, right.place).then_some(true);
    }
    if left.place.root != right.place.root {
        // Distinct synthetic roots for incoming references do not establish
        // disjointness. Each can denote part of the same caller allocation.
        let left = &state.roots[left.place.root];
        let right = &state.roots[right.place.root];
        let might_alias = left.may_alias_external && right.may_alias_external;
        let disjoint_entry = state.disjoint_entry_views.iter().any(|&(a, b)| {
            let left = left.entry_parameter.map(|id| id.get() - 1);
            let right = right.entry_parameter.map(|id| id.get() - 1);
            (left == Some(a) && right == Some(b)) || (left == Some(b) && right == Some(a))
        });
        return (!might_alias || disjoint_entry).then_some(true);
    }
    for (left, right) in left.place.selectors.iter().zip(&right.place.selectors) {
        if left.last < right.first || right.last < left.first {
            return Some(true);
        }
        if left.exact().is_none() || right.exact().is_none() {
            return None;
        }
    }
    if left.place.selectors.len() != right.place.selectors.len() {
        return None;
    }
    if state.less_or_equal(&left.end, &right.start) || state.less_or_equal(&right.end, &left.start)
    {
        Some(true)
    } else if left.nonzero_element
        && right.nonzero_element
        && left.count.min > 0
        && right.count.min > 0
        && state.strictly_less(&left.start, &right.end)
        && state.strictly_less(&right.start, &left.end)
    {
        Some(false)
    } else {
        None
    }
}
