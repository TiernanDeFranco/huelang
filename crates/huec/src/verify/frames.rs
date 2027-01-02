use super::{Checked, Checker, Number, Place, Selector, State, add_offsets};
use crate::{
    diag::Span,
    ir::{Local, Type, WriteFootprint, WritePath},
};

impl Checker<'_> {
    pub(super) fn record_write(
        &mut self,
        state: &mut State,
        place: &Place,
        span: Span,
        callee: Option<Span>,
    ) -> Checked<()> {
        self.record_write_at(state, place, span, callee, None)
    }

    pub(super) fn record_write_at(
        &mut self,
        state: &mut State,
        place: &Place,
        span: Span,
        callee: Option<Span>,
        index: Option<&Number>,
    ) -> Checked<()> {
        if place.variant_guard().is_some() {
            self.unsupported(state, span, "A shared active-variant projection cannot be written.");
            return Err(());
        }
        self.check_slice_write(state, Some(place), index, span, callee)?;
        state.invalidate_written_text(place, span);
        if let Some(definition) = state.statics.definition(place.root) {
            return self.record_static(state, definition, true, span, callee);
        }
        let storage = &state.roots[place.root];
        let Some(mut written) = access_path(state, place, self.locals) else {
            if storage.may_alias_external {
                return self.opaque_write(
                    state,
                    span,
                    "This write targets storage without a parameter-relative place.",
                    callee,
                );
            }
            return Ok(());
        };
        if let Some(alias) = &state.write_alias {
            alias.translate_write(&mut written);
        }
        self.check_place_permission(state, &written, true, span, callee)?;
        if let Some(paths) = &mut self.write_paths {
            paths.record_write(state, place, index, self.locals);
            state.wrote_parameter = true;
        }
        let footprint = &mut self.report.write_footprint;
        if !footprint.unknown && !footprint.writes.iter().any(|prior| prior.covers(&written)) {
            footprint.writes.retain(|prior| !written.covers(prior));
            if footprint.writes.len() == WriteFootprint::MAX_WRITES {
                // A saturated list of precise writes to a directly borrowed
                // slice still has a known parameter-relative footprint. Widen
                // to that whole slice, never to arbitrary external storage.
                let whole = WritePath { parameter: written.parameter, projections: Vec::new() };
                let direct_slice = matches!(self.locals.get(written.parameter).map(|p| &p.ty),
                    Some(Type::Ptr { mutable: true, inner }) if matches!(inner.as_ref(), Type::Slice(_)));
                let allowed = self.permission_frame.is_none_or(|frame| frame.writes.iter().any(|path| path.covers(&whole)));
                if direct_slice && allowed && footprint.writes.iter().all(|prior| whole.covers(prior)) {
                    footprint.writes.clear();
                    footprint.writes.push(whole);
                } else {
                    footprint.unknown = true;
                    footprint.writes.clear();
                }
            } else if let Err(index) = footprint.writes.binary_search(&written) {
                footprint.writes.insert(index, written);
            }
        }
        Ok(())
    }

    // Only store_at's exact direct Copy element proof can enter here.
    // Treat it as an acquisition-relative write, like a scalar field of a
    // local Loan object, not an untracked caller-parameter write. The
    // native contract promises the entire owned graph is exclusive.
    pub(super) fn record_loan_array_element_write(
        &mut self,
        state: &mut State,
        place: &Place,
        origin: &Place,
        span: Span,
        index: &Number,
    ) -> Checked<()> {
        self.check_slice_write(state, Some(place), Some(index), span, None)?;
        // Actual bytes and the field-relative text origin both matter:
        // UTF-8 views flatten their backing to the lender field. Preserve
        // ONLY this authenticated owner; invalidate derived text proofs.
        state.invalidate_written_text_except(place, span, Some(place.root));
        state.invalidate_written_text_except(origin, span, Some(place.root));
        // A Copy element store cannot relocate descriptor/backing or alter
        // length, but prior sampled element values must never be reused.
        state.roots[place.root].stable_reads = false;
        state.reads.retain(|sample| sample.array != place.root);
        Ok(())
    }

    pub(super) fn opaque_write(
        &mut self,
        state: &mut State,
        span: Span,
        reason: &str,
        callee: Option<Span>,
    ) -> Checked<()> {
        self.check_slice_write(state, None, None, span, callee)?;
        state.invalidate_opaque_text(span);
        state
            .reads
            .retain(|read| !state.roots[read.array].track_elements);
        self.report.write_footprint.unknown = true;
        self.report.write_footprint.writes.clear();
        self.opaque_permission(state, span, reason, callee)
    }
}

pub(super) fn access_path(state: &State, place: &Place, locals: &[Local]) -> Option<WritePath> {
    if let Some(parameter) = state.roots[place.root].owned_parameter {
        return Some(WritePath { parameter, projections: Vec::new() });
    }
    let parameter = state.roots[place.root].entry_parameter?.get() - 1;
    if matches!(locals[parameter].ty, Type::TraitRef(_))
        || locals[parameter].ty.is_opaque_owner_transfer()
        || locals[parameter].ty.is_opaque_owner_borrow()
        || super::text::is_text(&locals[parameter].ty)
    {
        return Some(WritePath {
            parameter,
            projections: Vec::new(),
        });
    }
    let (Type::Ptr { inner, .. } | Type::RawPtr { inner, .. }) = &locals[parameter].ty else {
        unreachable!("entry pointees belong to typed reference parameters");
    };
    let mut parent = inner.as_ref();
    let mut projections = Vec::new();
    for selector in &place.selectors {
        let Some(index) = selector.exact() else {
            break;
        };
        parent = match parent {
            Type::Record(record) => &record.fields[index].ty,
            Type::Inline(item, _) | Type::Slice(item) => item,
            _ => break,
        };
        projections.push(index);
    }
    Some(WritePath {
        parameter,
        projections,
    })
}

pub(super) fn project(state: &State, place: &Place, suffix: &[usize]) -> Option<Place> {
    let mut selected = place.clone();
    let Some((&first, rest)) = suffix.split_first() else {
        return Some(selected);
    };
    // A modular footprint includes every reached call shape. A guarded access
    // to a slot outside this actual argument's extent cannot occur here.
    if place
        .array_len(state)
        .is_some_and(|length| first as i128 >= length.max)
    {
        return None;
    }
    let first = match selected.window.take() {
        Some(window) => Selector::from_number(&add_offsets(
            state.narrowed(&window.start),
            &Number::exact(first as i128),
        )),
        None => Selector::at(first),
    };
    selected.selectors.push(first);
    selected
        .selectors
        .extend(rest.iter().copied().map(Selector::at));
    Some(selected)
}

pub(super) fn describe(place: &WritePath, params: &[Local]) -> String {
    let param = &params[place.parameter];
    let mut name = if place.projections.is_empty() {
        format!("*{}", param.name)
    } else {
        format!("(*{})", param.name)
    };
    let (Type::Ptr { inner, .. } | Type::RawPtr { inner, .. }) = &param.ty else {
        return name;
    };
    let mut ty = inner.as_ref();
    for &index in &place.projections {
        ty = match ty {
            Type::Record(record) => {
                let field = &record.fields[index];
                name.push('.');
                name.push_str(&field.name);
                &field.ty
            }
            Type::Inline(item, _) | Type::Slice(item) => {
                use std::fmt::Write;
                write!(name, "[{index}]").expect("writing to a string cannot fail");
                item
            }
            _ => break,
        };
    }
    name
}
