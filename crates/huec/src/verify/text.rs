use super::{
    Checked, Checker, Contents, Number, Place, Pointer, PresentPayload, Selector, State, Symbol,
    Value, frames, is_read_only, peek_place,
};
use crate::{
    diag::{Related, Span},
    ir::{Expr, Signature, TextExtent, TextReturn, TextSource, Type},
};

pub(super) fn is_text(ty: &Type) -> bool {
    *ty == Type::String || matches!(ty, Type::Option(inner) if **inner == Type::String)
}

pub(super) fn present(value: &Value) -> Option<&Value> {
    match value {
        Value::Pointer(_) => Some(value),
        Value::Some(value) => Some(value),
        Value::Maybe(Some(payload)) => Some(&payload.value),
        _ => None,
    }
}

fn optional(value: Value, maybe: bool) -> Value {
    if maybe {
        Value::Maybe(Some(Box::new(PresentPayload {
            value,
            bounds: Vec::new(),
            absent_bounds: Vec::new(),
            present_key: None,
            outcome_token: None,
        })))
    } else {
        Value::Some(Box::new(value))
    }
}

fn pointer(root: usize, span: Span) -> Value {
    Value::Pointer(Pointer {
        place: Place::root(root),
        instance: None,
        mutable: false,
        created: span,
    })
}

pub(super) fn literal(state: &mut State, text: &str, span: Span) -> Value {
    let bytes = text
        .bytes()
        .map(|byte| Value::Int(Number::exact(byte.into())))
        .collect();
    let root = state.allocate(span, Contents::Live(Value::Array(bytes)));
    state.roots[root].text_backing = Some(Box::default());
    state.roots[root].may_be_literal = true;
    pointer(root, span)
}

pub(super) fn entry(state: &mut State, parameter: usize, span: Span) -> Value {
    let root = state.roots.len();
    let length = Number {
        min: 0,
        max: i128::from(u64::MAX),
        symbol: Some(Symbol::Length(root)),
    };
    let root = state.allocate(span, Contents::Live(Value::AbstractArray(length)));
    state.roots[root].entry_parameter = std::num::NonZeroUsize::new(parameter + 1);
    state.roots[root].stable_reads = true;
    state.roots[root].may_alias_external = true;
    state.roots[root].text_entry = true;
    pointer(root, span)
}

fn backing<'a>(state: &'a State, place: &'a Place) -> &'a [Place] {
    state.roots[place.root]
        .text_backing
        .as_deref()
        .unwrap_or_else(|| std::slice::from_ref(place))
}

pub(super) fn backing_is_live(state: &State, place: &Place) -> bool {
    place.variant_is_live(state) && state.roots[place.root]
        .text_backing
        .as_ref()
        .is_none_or(|sources| {
            sources
                .iter()
                .all(|origin| matches!(state.roots[origin.root].contents, Contents::Live(_)) && origin.variant_is_live(state))
        })
}

fn checked_length(state: &State, place: &Place) -> Option<Number> {
    // A verified slice window has exact runtime extent even when the verifier
    // cannot identify which element of an outer array owns that window.
    place
        .window
        .as_ref()
        .map(|window| state.narrowed(&window.len).clone())
        .or_else(|| place.array_len(state))
}

pub(super) fn known_bytes(state: &State, place: &Place) -> Option<Vec<u8>> {
    let Value::Array(bytes) = peek_place(state, place)? else {
        return None;
    };
    let bytes = if let Some(window) = &place.window {
        let first = usize::try_from(state.narrowed(&window.start).singleton()?).ok()?;
        let length = usize::try_from(state.narrowed(&window.len).singleton()?).ok()?;
        bytes.get(first..first.checked_add(length)?)?
    } else {
        bytes
    };
    bytes
        .iter()
        .map(|byte| {
            let Value::Int(number) = byte else {
                return None;
            };
            u8::try_from(state.narrowed(number).singleton()?).ok()
        })
        .collect()
}

fn byte_selector(state: &State, place: &Place) -> Option<Selector> {
    let window = place.window.as_ref()?;
    let start = state.narrowed(&window.start);
    let len = state.narrowed(&window.len);
    // Reserve empty windows at their own offset so replacement of an enclosing
    // object also ends the lifetime of a zero-length descriptor.
    Some(Selector {
        first: usize::try_from(start.min).unwrap_or(0),
        last: usize::try_from(start.max + (len.max - 1).max(0)).unwrap_or(usize::MAX),
        tag: None,
    })
}

fn separated(state: &State, left: &Place, right: &Place) -> bool {
    if left.root != right.root {
        let left = &state.roots[left.root];
        let right = &state.roots[right.root];
        if !left.may_alias_external || !right.may_alias_external {
            return true;
        }
        let left = left.owned_parameter.or_else(|| left.entry_parameter.map(|id| id.get() - 1));
        let right = right.owned_parameter.or_else(|| right.entry_parameter.map(|id| id.get() - 1));
        return state.disjoint_entry_views.iter().any(|&(a, b)| {
            (left == Some(a) && right == Some(b)) || (left == Some(b) && right == Some(a))
        });
    }
    if left.variant_guard().is_some() || right.variant_guard().is_some() { return false; }
    left.selectors
        .iter()
        .copied()
        .chain(byte_selector(state, left))
        .zip(
            right
                .selectors
                .iter()
                .copied()
                .chain(byte_selector(state, right)),
        )
        .any(|(a, b)| a.last < b.first || b.last < a.first)
}

// Place effects and memory predicates must compare original storage identities,
// not the abstract descriptor objects that carry their lengths.
pub(super) fn separate_backing(state: &State, left: &Place, right: &Place) -> bool {
    if state.roots[left.root].text_origin_only || state.roots[right.root].text_origin_only { return false; }
    backing(state, left).iter().all(|left| {
        backing(state, right)
            .iter()
            .all(|right| separated(state, left, right))
    })
}

impl State {
    pub(super) fn invalidate_written_text(&mut self, written: &Place, span: Span) {
        self.invalidate_written_text_except(written, span, None);
    }

    // An element overwrite changes UTF-8 proof content, not the identity
    // of the independently proven exclusive native-loan owner backing.
    pub(super) fn invalidate_written_text_except(&mut self, written: &Place, span: Span, preserved_owner: Option<usize>) {
        let invalid: Vec<_> = self
            .roots
            .iter()
            .enumerate()
            .filter_map(|(id, storage)| {
                (Some(id) != preserved_owner && matches!(storage.contents, Contents::Live(_))
                    && storage.text_backing.as_ref().is_some_and(|sources| {
                        if storage.text_origin_only && (self.roots[written.root].heap || self.roots[written.root].may_alias_external || self.statics.definition(written.root).is_some()) { return true; }
                        sources
                            .iter()
                            .any(|source| !separated(self, source, written))
                    }))
                .then_some(id)
            })
            .collect();
        for id in invalid {
            self.roots[id].contents = Contents::Invalid(
                span,
                "Writing the backing bytes invalidated this UTF-8 view",
            );
        }
    }

    pub(super) fn invalidate_opaque_text(&mut self, span: Span) {
        for storage in &mut self.roots {
            if matches!(storage.contents, Contents::Live(_))
                && (storage.text_entry
                    || storage
                        .text_backing
                        .as_ref()
                        .is_some_and(|basis| !basis.is_empty()))
            {
                storage.contents = Contents::Invalid(
                    span,
                    "An untracked write invalidated the UTF-8 view's backing proof",
                );
            }
        }
    }
}

impl Checker<'_> {
    pub(super) fn check_string<'a>(
        &mut self,
        state: &State,
        value: &'a Value,
        span: Span,
    ) -> Checked<&'a Pointer> {
        let Value::Pointer(pointer) = value else {
            unreachable!("a validated string has a tracked descriptor");
        };
        self.live_storage(state, &pointer.place, span, Some(pointer.created))?;
        Ok(pointer)
    }

    pub(super) fn string_view(
        &mut self,
        state: &mut State,
        sources: &[Place],
        length: Number,
        span: Span,
    ) -> Value {
        self.make_string_view(state, sources, length, None, span)
    }

    fn make_string_view(
        &mut self,
        state: &mut State,
        sources: &[Place],
        mut length: Number,
        bytes: Option<Vec<u8>>,
        span: Span,
    ) -> Value {
        let may_be_literal = sources.iter().any(|s| state.roots[s.root].may_be_literal);
        let origin_only = sources.iter().any(|s| state.roots[s.root].text_origin_only || s.variant_guard().is_some());
        let mut basis = Vec::new();
        for source in sources {
            for origin in backing(state, source) {
                if !basis.contains(origin) {
                    basis.push(origin.clone());
                }
            }
        }
        let stable = bytes.is_some() || basis.iter().all(|p| state.roots[p.root].stable_reads);
        let externally_visible = basis.iter().any(|p| state.roots[p.root].may_alias_external);
        let root = state.roots.len();
        if length.symbol.is_none() && length.min != length.max {
            length.symbol = Some(Symbol::Length(root));
        }
        let contents = if let Some(bytes) = bytes {
            Value::Array(
                bytes
                    .into_iter()
                    .map(|n| Value::Int(Number::exact(n.into())))
                    .collect(),
            )
        } else {
            Value::AbstractArray(length)
        };
        let root = state.allocate(span, Contents::Live(contents));
        let storage = &mut state.roots[root];
        storage.text_backing = Some(basis.into_boxed_slice());
        storage.text_origin_only = origin_only;
        storage.may_be_literal = may_be_literal;
        storage.may_alias_external = externally_visible;
        storage.stable_reads = stable;
        pointer(root, span)
    }

    pub(super) fn checked_string(
        &mut self,
        state: &mut State,
        pointer: Pointer,
        span: Span,
    ) -> Checked<Value> {
        let source = pointer.place;
        self.live_storage(state, &source, span, Some(pointer.created))?;
        self.record_read(state, &source, span, None)?;
        let Some(length) = checked_length(state, &source) else {
            self.unsupported(
                state,
                span,
                "UTF-8 validation needs a bounded, initialized byte view.",
            );
            return Err(());
        };
        let bytes = known_bytes(state, &source);
        if bytes
            .as_deref()
            .is_some_and(|bytes| std::str::from_utf8(bytes).is_err())
        {
            return Ok(Value::None);
        }
        let maybe = bytes.is_none();
        let value = self.make_string_view(state, &[source], length, bytes, span);
        Ok(optional(value, maybe))
    }

    pub(super) fn coalesce_string(
        &mut self,
        state: &mut State,
        left: &Expr,
        payload: Box<PresentPayload>,
        right: &Expr,
        span: Span,
    ) -> Checked<Value> {
        if !is_read_only(right) {
            self.unsupported(
                state,
                span,
                "A string fallback must preserve ownership and storage.",
            );
            return Err(());
        }
        let mut absent = state.clone();
        absent.feasible = false;
        if !self.assume_absence(&mut absent, left, true) {
            return Ok(payload.value);
        }
        let fallback = self.eval(&mut absent, right)?;
        if self.track_statics {super::forget_conditional_static_writes(state, right, self.signatures, span);}
        let fallback = self.check_string(&absent, &fallback, span)?;
        let source = self.check_string(state, &payload.value, span)?;
        let mut sources = backing(state, &source.place).to_vec();
        let left_len = checked_length(state, &source.place).expect("checked string descriptor");
        let right_len = checked_length(&absent, &fallback.place).expect("checked string fallback");
        for origin in backing(&absent, &fallback.place) {
            if origin.root >= state.roots.len() {
                self.unsupported(
                    state,
                    span,
                    "The fallback borrows storage created only on the absent path.",
                );
                return Err(());
            }
            // Bounds from a proof-local fallback may refer to a snapshot that
            // has no identity in the outer state. Keeping the enclosing place
            // conservatively preserves both its lifetime and write overlap.
            let mut origin = origin.clone();
            if let Some(window) = &mut origin.window {
                window.start.symbol = None;
                window.len.symbol = None;
            }
            if !sources.contains(&origin) {
                sources.push(origin);
            }
        }
        let literal = state.roots[source.place.root].may_be_literal
            || absent.roots[fallback.place.root].may_be_literal;
        let result = self.string_view(
            state,
            &sources,
            Number {
                min: left_len.min.min(right_len.min),
                max: left_len.max.max(right_len.max),
                symbol: None,
            },
            span,
        );
        if let Value::Pointer(pointer) = &result {
            state.roots[pointer.place.root].may_be_literal |= literal;
        }
        Ok(result)
    }

    pub(super) fn check_text_call_alias(
        &mut self,
        state: &State,
        signature: &Signature,
        arguments: &[Value],
        writes: &[Option<(usize, Place, &Type)>],
        span: Span,
    ) -> Checked<()> {
        for (index, value) in arguments.iter().enumerate() {
            let Some(Value::Pointer(read)) = present(value) else {
                continue;
            };
            if !is_text(&signature.params[index].ty)
                && state.roots[read.place.root].text_backing.is_none()
            {
                continue;
            }
            if writes
                .iter()
                .flatten()
                .any(|(_, write, _)| !separate_backing(state, &read.place, write))
            {
                self.unsupported(
                    state,
                    span,
                    "A writable call argument may modify the backing of a string argument. Pass disjoint storage or use the text after the write and revalidate its bytes.",
                );
                return Err(());
            }
        }
        Ok(())
    }

    pub(super) fn record_text_result(
        &mut self,
        state: &State,
        value: &Value,
        span: Span,
    ) -> Checked<()> {
        let mut next = TextReturn {
            may_be_literal: false,
            origin_only: false,
            sources: Vec::new(),
            may_be_absent: matches!(value, Value::None | Value::Maybe(_)),
            extent: None,
        };
        if let Some(value) = present(value) {
            let Value::Pointer(view) = value else {
                unreachable!("returned string has a tracked descriptor");
            };
            next.may_be_literal = state.roots[view.place.root].may_be_literal;
            next.origin_only = state.roots[view.place.root].text_origin_only;
            for origin in backing(state, &view.place) {
                // A guarded payload is tied to the entire parent. Do not
                // export the union's logical field index as an address claim.
                let whole;
                let origin = if origin.variant_guard().is_some() {
                    next.origin_only = true;
                    whole = Place::root(origin.root);
                    &whole
                } else { origin };
                let Some(path) = frames::access_path(state, origin, self.locals)
                    .filter(|_| state.roots[origin.root].owned_parameter.is_none()) else {
                    self.fail(
                        state,
                        "HUE-M004",
                        span,
                        "String view cannot escape its backing",
                        true,
                        "the view refers to storage outside the caller's arguments".into(),
                        "a static literal or live backing supplied by the caller",
                        "Returning the descriptor does not extend the backing storage lifetime.",
                        "Return owned storage, a literal, or a view of a caller-owned input.",
                        vec![Related {
                            span: state.roots[origin.root].created,
                            message: "Backing storage originated here".into(),
                        }],
                    );
                    return Err(());
                };
                let window = origin.window.as_ref().and_then(|window| {
                    if path.projections.len() != origin.selectors.len() {
                        return None;
                    }
                    let start = state.narrowed(&window.start).singleton()?;
                    let len = state.narrowed(&window.len).singleton()?;
                    Some((u64::try_from(start).ok()?, u64::try_from(len).ok()?))
                });
                next.sources.push(TextSource { path, window });
            }
            self.check_string(state, value, span)?;
            let len = checked_length(state, &view.place).expect("returned text length");
            let len_argument = match len.symbol {
                Some(Symbol::Length(root)) => {
                    state.roots[root].entry_parameter.map(|id| id.get() - 1)
                }
                _ => None,
            };
            next.extent = Some(TextExtent {
                min: len.min as u64,
                max: len.max as u64,
                len_argument,
            });
        }
        let summary = self.report.text_return.get_or_insert_with(|| TextReturn {
            may_be_literal: false,
            origin_only: false,
            sources: Vec::new(),
            may_be_absent: false,
            extent: None,
        });
        summary.may_be_literal |= next.may_be_literal;
        summary.origin_only |= next.origin_only;
        summary.sources.append(&mut next.sources);
        summary.sources.sort();
        summary.sources.dedup();
        summary.may_be_absent |= next.may_be_absent;
        if let Some(next) = next.extent {
            summary.extent = Some(match summary.extent {
                Some(old) => TextExtent {
                    min: old.min.min(next.min),
                    max: old.max.max(next.max),
                    len_argument: old
                        .len_argument
                        .filter(|_| old.len_argument == next.len_argument),
                },
                None => next,
            });
        }
        Ok(())
    }

    pub(super) fn instantiate_text_result(
        &mut self,
        state: &mut State,
        ty: &Type,
        summary: &TextReturn,
        arguments: &[Value],
        span: Span,
    ) -> Checked<Value> {
        let Some(extent) = summary.extent else {
            return Ok(Value::None);
        };
        let mut sources = Vec::with_capacity(summary.sources.len());
        for TextSource { path, window } in &summary.sources {
            match present(&arguments[path.parameter]) {
                Some(Value::Pointer(pointer)) => {
                    let Some(mut source) =
                        frames::project(state, &pointer.place, &path.projections)
                    else {
                        self.unsupported(state, span, "The returned string's backing cannot be projected from the caller's argument.");
                        return Err(());
                    };
                    self.live_storage(state, &source, span, Some(pointer.created))?;
                    // Compose with the caller's window before tracking overlap.
                    // This is a footprint only, never a proof of readable length.
                    if let Some((start, len)) = *window {
                        let mut start = Number::exact(i128::from(start));
                        if let Some(outer) = &source.window {
                            start = super::add_offsets(state.narrowed(&outer.start), &start);
                        }
                        source.window = Some(Box::new(super::SliceWindow {
                            start,
                            len: Number::exact(i128::from(len)),
                        }));
                    }
                    sources.push(source);
                }
                None if matches!(arguments[path.parameter], Value::None) => {}
                _ => {
                    self.unsupported(
                        state,
                        span,
                        "The returned string has no tracked caller backing.",
                    );
                    return Err(());
                }
            }
        }
        let length = extent
            .len_argument
            .and_then(|id| present(&arguments[id]))
            .and_then(|value| match value {
                Value::Pointer(pointer) => checked_length(state, &pointer.place),
                _ => None,
            })
            .unwrap_or(Number {
                min: i128::from(extent.min),
                max: i128::from(extent.max),
                symbol: None,
            });
        let value = self.string_view(state, &sources, length, span);
        if let Value::Pointer(pointer) = &value {
            state.roots[pointer.place.root].may_be_literal |= summary.may_be_literal;
            state.roots[pointer.place.root].text_origin_only |= summary.origin_only;
        }
        Ok(if matches!(ty, Type::Option(_)) {
            optional(value, summary.may_be_absent)
        } else {
            value
        })
    }
}
