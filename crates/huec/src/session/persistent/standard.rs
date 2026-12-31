//! Shared proofs use package coordinates only for a closed standard library.
//! Normalize a copy of the lowered body. The checker always sees live IDs.
use super::*;
use crate::ir::{InstrKind as I, Terminator};
use std::sync::Arc;

pub(super) struct Standard {
    layout: LibraryLayout,
    seed: blake3::Hasher,
}

impl Standard {
    pub(super) fn discover(
        mut seed: blake3::Hasher,
        project: &Project,
        sources: &Sources,
        functions: &[Arc<Function>],
    ) -> Option<Self> {
        let layout = LibraryLayout::discover(project, functions)?;
        if layout.functions.is_empty() {
            return None;
        }
        seed.update(b"shared-std-typed-v2");
        let mut identity = FingerprintBytes::default();
        format!("{:?}", project.external_target).hash(&mut identity);
        layout.files.len().hash(&mut identity);
        for &id in &layout.files {
            let file = sources.files.get(id)?;
            (file.path.file_name(), file.text.as_str()).hash(&mut identity);
        }
        for (id, module) in project.modules.iter().enumerate() {
            if project.is_std_module(id) {
                (
                    project.qualified_module(id),
                    layout.files.binary_search(&module.file),
                )
                    .hash(&mut identity);
            }
        }
        layout.functions.len().hash(&mut identity);
        for &id in &layout.functions {
            (
                project.qualified_module(project.functions[id].module),
                &functions[id].signature.name,
            )
                .hash(&mut identity);
        }
        seed.update(&identity.0);
        Some(Self { layout, seed })
    }

    pub(super) fn key(
        &self,
        function: &Function,
        signatures: &[Signature],
        summaries: &[Option<FunctionSummary>],
        scratch: &mut FingerprintBytes,
    ) -> Option<Fingerprint<'_>> {
        let layout = &self.layout;
        let position = layout.ordinal(function.id)?;
        let mut body = function.clone();
        body.id = position;
        layout.normalize(&mut body)?;
        scratch.0.clear();
        body.hash(scratch);
        for &id in &function.callees {
            let summary = summaries
                .get(id)
                .copied()
                .flatten()
                .filter(|&s| trusted(s))?;
            let mut signature = signatures.get(id)?.clone();
            layout.signature(&mut signature)?;
            (layout.ordinal(id)?, summary, signature).hash(scratch);
        }
        let mut hash = self.seed.clone();
        hash.update(&scratch.0);
        Some(Fingerprint {
            digest: hash.finalize().to_hex().to_string(),
            library: Some(layout),
            relative: None,
            absolute_fallback: None,
        })
    }
}

impl StoredProof {
    pub(super) fn localize(&mut self, layout: &LibraryLayout) -> Option<()> {
        // Inferred caller obligations can name application sources.
        if !self.requirements.is_empty() {
            return None;
        }
        for fact in &mut self.arithmetic_ranges { layout.coordinates(&mut fact.at)?; }
        for (_, at) in &mut self.proven {
            layout.coordinates(at)?;
        }
        for (id, at) in &mut self.calls {
            *id = layout.ordinal(*id)?;
            layout.coordinates(at)?;
        }
        if let Some(at) = &mut self.allocation_origin {
            layout.coordinates(at)?;
        }
        Some(())
    }
}

impl LibraryLayout {
    fn ordinal(&self, id: usize) -> Option<usize> {
        self.functions.binary_search(&id).ok()
    }
    fn coordinates(&self, at: &mut Coordinates) -> Option<()> {
        at[0] = self.files.binary_search(&at[0]).ok()?;
        Some(())
    }
    fn span(&self, span: &mut Span) -> Option<()> {
        span.file = self.files.binary_search(&span.file).ok()?;
        Some(())
    }

    fn signature(&self, signature: &mut Signature) -> Option<()> {
        if signature.foreign.is_some()
            || signature.ffi.is_some()
            // Native handle protocols carry resolved function IDs, not
            // package-relative ordinals. Do not serialize them unchanged.
            || signature.permission_frame.as_ref().is_some_and(|frame| !frame.handle_borrows.is_empty() || frame.queue_drain.is_some())
            || !signature.unavailable_effect_closers.is_empty()
            || signature.inferred_requirement
            || !signature.inferred_origins.is_empty()
        {
            return None;
        }
        self.span(&mut signature.declaration)?;
        self.span(&mut signature.span)?;
        for param in &mut signature.params {
            self.span(&mut param.span)?;
        }
        for clause in signature.requires.iter_mut().chain(&mut signature.ensures) {
            self.expression(clause)?;
        }
        if let Some(frame) = &mut signature.permission_frame {
            self.span(&mut frame.span)?;
        }
        if let Some(memory) = &mut signature.call_memory
            && memory.scalar_update.is_some()
        {
            self.span(&mut Arc::make_mut(memory).scalar_update.as_mut()?.origin)?;
        }
        Some(())
    }

    fn normalize(&self, body: &mut Function) -> Option<()> {
        self.signature(&mut body.signature)?;
        if !body.address_taken.is_empty() {
            return None;
        }
        for id in &mut body.callees {
            *id = self.ordinal(*id)?;
        }
        if let Some(span) = &mut body.trait_contract {
            self.span(span)?;
        }
        if let Some(bound) = &mut body.iteration_bound {
            self.span(&mut bound.span)?;
        }
        for local in &mut body.locals {
            self.span(&mut local.span)?;
        }
        for block in &mut body.blocks {
            for instruction in &mut block.instructions {
                self.span(&mut instruction.span)?;
                match &mut instruction.kind {
                    I::Live(_, Some(expr))
                    | I::Eval(expr)
                    | I::Assert(expr)
                    | I::AssertProof(expr)
                    | I::Destroy(expr) => self.expression(expr)?,
                    I::Store { place, value, .. } => {
                        self.expression(place)?;
                        self.expression(value)?;
                    }
                    I::ApplyContract {
                        callee,
                        arguments,
                        guarantees,
                    } => {
                        *callee = self.ordinal(*callee)?;
                        for expr in arguments.iter_mut().chain(guarantees) {
                            self.expression(expr)?;
                        }
                    }
                    I::Live(_, None) | I::End(_) | I::AssertMethodCoverage(_) => {}
                    I::Trust(..) | I::UncheckedRead(..) => return None,
                }
            }
            match &mut block.end {
                Terminator::Branch { condition, .. } | Terminator::Return(condition) => {
                    self.expression(condition)?
                }
                Terminator::Goto(_) | Terminator::RequirementFailed | Terminator::Unreachable => {}
            }
        }
        Some(())
    }

    fn expression(&self, expr: &mut Expr) -> Option<()> {
        self.span(&mut expr.span)?;
        match &mut expr.kind {
            E::Call(id, ..) => *id = self.ordinal(*id)?,
            E::Old {
                element: Some(x), ..
            } => self.expression(x)?,
            E::Quantified {
                predicate,
                start,
                end,
                ..
            } => {
                self.expression(start)?;
                self.expression(end)?;
                self.expression(predicate)?;
            }
            E::Ghost {
                bindings,
                condition,
            } => {
                for (_, item) in bindings {
                    self.expression(item)?;
                }
                self.expression(condition)?;
            }
            // Keep the full project key for embedded code and indirect dispatch.
            E::Comptime(_)
            | E::ComptimeBlock(_)
            | E::Static(_)
            | E::OldStatic(_)
            | E::InlineC(_)
            | E::FunctionRef(_)
            | E::CallIndirect(..)
            | E::PackTraitRef { .. }
            | E::PackTraitOwner { .. }
            | E::BorrowTraitOwner(_)
            | E::PackTraitInline { .. }
            | E::BorrowTraitInline(_)
            | E::TraitOwnerData(_)
            | E::CallTrait { .. }
            | E::Error => return None,
            _ => {}
        }
        crate::ir::runtime_children_mut(expr, |child| self.expression(child).ok_or(())).ok()
    }
}
