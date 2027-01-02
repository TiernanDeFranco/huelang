use super::{Checked, Checker, Place, State, Value, frames};
use crate::{
    diag::{Related, Span},
    ir::{Signature, Type, WriteFootprint, WritePath},
};

pub(super) enum ResourcePermission {
    Allocate,
    Deallocate,
}

impl Checker<'_> {
    pub(super) fn record_read(
        &mut self,
        state: &State,
        place: &Place,
        span: Span,
        callee: Option<Span>,
    ) -> Checked<()> {
        if let Some(sources) = &state.roots[place.root].text_backing {
            for source in sources {
                self.record_read(state, source, span, callee)?;
            }
            return Ok(());
        }
        if let Some(definition) = state.statics.definition(place.root) {
            return self.record_static(state, definition, false, span, callee);
        }
        if !state.roots[place.root].may_alias_external
            || self.proving_assertion
            || self.stage.is_some()
        {
            return Ok(());
        }
        let Some(read) = frames::access_path(state, place, self.locals) else {
            return self.opaque_read(
                state,
                span,
                "The target does not have a parameter-relative place.",
                callee,
            );
        };
        self.check_place_permission(state, &read, false, span, callee)?;
        let footprint = &mut self.report.read_footprint;
        if !footprint.unknown && !footprint.reads.iter().any(|prior| prior.covers(&read)) {
            footprint.reads.retain(|prior| !read.covers(prior));
            if footprint.reads.len() == WriteFootprint::MAX_WRITES {
                // A saturated precise read list for one directly borrowed
                // slice still maps to known caller storage. Respect explicit
                // permission frames and never widen to unrelated storage.
                let whole = WritePath { parameter: read.parameter, projections: Vec::new() };
                let direct_slice = matches!(self.locals.get(read.parameter).map(|p| &p.ty),
                    Some(Type::Ptr { inner, .. }) if matches!(inner.as_ref(), Type::Slice(_)));
                let allowed = self.permission_frame.is_none_or(|frame| frame.reads.iter().any(|path| path.covers(&whole)));
                if direct_slice && allowed && footprint.reads.iter().all(|prior| whole.covers(prior)) {
                    footprint.reads.clear();
                    footprint.reads.push(whole);
                } else {
                    footprint.unknown = true;
                    footprint.reads.clear();
                }
            } else if let Err(index) = footprint.reads.binary_search(&read) {
                footprint.reads.insert(index, read);
            }
        }
        Ok(())
    }

    pub(super) fn opaque_read(
        &mut self,
        state: &State,
        span: Span,
        reason: &str,
        callee: Option<Span>,
    ) -> Checked<()> {
        self.report.read_footprint.unknown = true;
        self.report.read_footprint.reads.clear();
        self.opaque_permission(state, span, reason, callee)
    }

    pub(super) fn record_call_reads(
        &mut self,
        state: &State,
        signature: &Signature,
        arguments: &[Value],
        declared_interface: bool,
        span: Span,
    ) -> Checked<()> {
        let callee = Some(signature.declaration);
        let Some(summary) = signature
            .call_permissions
            .as_deref()
            .filter(|summary| !declared_interface && !summary.reads.unknown)
        else {
            return self.opaque_read(state, span,
                "The call has no completed read-effect summary for the resolved target and interface.", callee);
        };
        if summary.deallocates {
            self.resource_permission(state, span, ResourcePermission::Deallocate, callee)?;
        }
        for read in &summary.reads.reads {
            // A descriptor argument's complete receiver read was already
            // translated to the caller at the existential call boundary.
            if matches!(arguments.get(read.parameter), Some(Value::TraitRef(_))) {
                continue;
            }
            let Some(argument) = arguments.get(read.parameter) else {
                unreachable!("verified read parameter");
            };
            if super::can_transfer_owner(&signature.params[read.parameter].ty) {
                // The summary refers to the complete unique owning graph, not
                // the address of the by-value descriptor. Map every backing.
                let mut roots = Vec::new();
                if !read.projections.is_empty() || !super::owned_roots(state, argument, &mut roots) {
                    return self.opaque_read(state, span, "The owned read footprint cannot be mapped to its live argument.", callee);
                }
                for root in roots {
                    self.record_read(state, &Place::root(root), span, callee)?;
                }
                continue;
            }
            let argument = if super::text::is_text(&signature.params[read.parameter].ty) {
                let Some(present) = super::text::present(argument) else {
                    continue;
                };
                present
            } else {
                argument
            };
            let (Value::Pointer(pointer) | Value::RawPointer(Some(pointer))) = argument else {
                return self.opaque_read(
                    state,
                    span,
                    "The call's read footprint cannot be mapped to this argument.",
                    callee,
                );
            };
            if !state.roots[pointer.place.root].may_alias_external {
                continue;
            }
            if let Some(place) = frames::project(state, &pointer.place, &read.projections) {
                self.record_read(state, &place, span, callee)?;
            }
        }
        Ok(())
    }

    pub(super) fn resource_permission(
        &mut self,
        state: &State,
        span: Span,
        effect: ResourcePermission,
        callee: Option<Span>,
    ) -> Checked<()> {
        let Some(frame) = self.permission_frame.filter(|_| self.stage.is_none()) else {
            return Ok(());
        };
        let (allowed, effect) = match effect {
            ResourcePermission::Allocate => (frame.allocates, "Alloc"),
            ResourcePermission::Deallocate => (frame.deallocates, "Dealloc"),
        };
        if allowed {
            return Ok(());
        }
        self.fail(
            state,
            "HUE-M097",
            span,
            if self.trait_memory_frame { "Empty-effect trait projection has heap effects" } else if frame.handle_borrows.is_empty() { "Timer expression has heap effects" } else { "Hue handle wrapper exceeds its declared resource effects" },
            callee.is_none(),
            format!("this operation requires `{effect}`"),
            if self.trait_memory_frame { "an allocation-free Copy projection" } else if frame.handle_borrows.is_empty() { "a timer expression without heap allocation or release" } else { "the declared resource permissions" },
            if self.trait_memory_frame { "The declared empty trait effect frame excludes heap changes." } else if frame.handle_borrows.is_empty() { "Evaluating the timer delay must not change heap state." } else { "The checked wrapper may not exceed its declared effects." },
            if self.trait_memory_frame { "Remove allocation or release from this projection." } else if frame.handle_borrows.is_empty() { "Compute the delay before constructing the task and pass it as a scalar argument." } else { "Declare the necessary effect or remove the operation; the caller still owns borrowed handles." },
            related(frame.span, callee),
        );
        Err(())
    }

    pub(super) fn check_place_permission(
        &mut self,
        state: &State,
        path: &WritePath,
        write: bool,
        span: Span,
        callee: Option<Span>,
    ) -> Checked<()> {
        let Some(frame) = self.permission_frame else {
            return Ok(());
        };
        let allowed = if write { &frame.writes } else { &frame.reads };
        if allowed.iter().any(|place| place.covers(path)) {
            return Ok(());
        }
        let effect = if write { "Write" } else { "Read" };
        let place = frames::describe(path, self.locals);
        self.fail(
            state,
            "HUE-M097",
            span,
            if self.trait_memory_frame { "Empty-effect trait projection accesses external memory" } else if frame.handle_borrows.is_empty() { "Timer expression has external memory effects" } else { "Hue handle wrapper exceeds its declared memory effects" },
            callee.is_none(),
            format!("the access uses `{effect}({place})`"),
            if self.trait_memory_frame { "Copy computation without external memory access" } else if frame.handle_borrows.is_empty() { "a timer expression that uses only captured scalars and local storage" } else { "the declared Read and Write permissions" },
            if self.trait_memory_frame { "The declared empty trait effect frame excludes external accesses." } else if frame.handle_borrows.is_empty() { "The timer expression accesses storage outside its local values." } else { "The access is outside the checked wrapper's declared effects." },
            if self.trait_memory_frame { "Use only copied values and local storage." } else if frame.handle_borrows.is_empty() { "Compute the delay from copied scalar arguments." } else { "Declare the necessary memory effect or remove the operation." },
            related(frame.span, callee),
        );
        Err(())
    }

    pub(super) fn opaque_permission(
        &mut self,
        state: &State,
        span: Span,
        reason: &str,
        callee: Option<Span>,
    ) -> Checked<()> {
        let Some(frame) = self.permission_frame else {
            return Ok(());
        };
        self.fail(
            state,
            "HUE-M097",
            span,
            if self.trait_memory_frame { "Empty-effect trait projection has unknown effects" } else if frame.handle_borrows.is_empty() { "Timer expression has unknown effects" } else { "Hue handle wrapper has unknown effects" },
            false,
            String::new(),
            if self.trait_memory_frame { "an independently verified empty memory effect" } else if frame.handle_borrows.is_empty() { "a verified effect summary that excludes external memory and heap effects" } else { "a verified effect summary within the declared wrapper permissions" },
            reason,
            "Use an operation with compiler-verified memory and resource effects.",
            related(frame.span, callee),
        );
        Err(())
    }
}

fn related(frame: Span, callee: Option<Span>) -> Vec<Related> {
    let mut related = vec![Related {
        span: frame,
        message: "Declared effect limit established here".into(),
    }];
    if let Some(span) = callee {
        related.push(Related {
            span,
            message: "Called function declared here".into(),
        });
    }
    related
}
