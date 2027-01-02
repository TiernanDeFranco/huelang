//! Conservative relocation of proofs for ordinary closed leaf functions.
//! Only their own source coordinates are normalized. All semantic IR, type
//! identities, file/function IDs, and verifier settings remain in the key.
//! Any unhandled or out-of-function position retains the original cache key.
use super::*;
use crate::ir::{InstrKind as I, Terminator};

#[derive(Clone, Copy, Debug)]
pub(super) struct Relative {
    file: usize,
    origin: usize,
    end: usize,
}
impl Relative {
    fn of(function: &Function) -> Option<Self> {
        let signature = &function.signature;
        let a = signature.declaration;
        let b = signature.span;
        if a.file != b.file
            || a.start > a.end
            || a.end > b.end
            || b.start < a.start
            || b.start > b.end
            || function.has_staging
            || !function.callees.is_empty()
            || !function.address_taken.is_empty()
            || function.trait_contract.is_some()
            || signature.foreign.is_some()
            || signature.ffi.is_some()
            || signature.type_params != 0
            || signature.inferred_requirement
            || !signature.inferred_origins.is_empty()
            || signature.permission_frame.is_some()
            || !signature.unavailable_effect_closers.is_empty()
            || signature.call_permissions.is_some()
            || signature.call_memory.is_some()
            || signature.static_effects.is_some()
            || signature.mutable_statics
            || signature.starts_program
        {
            return None;
        }
        Some(Self {
            file: a.file,
            origin: a.start,
            end: b.end,
        })
    }
    fn local(self, [file, start, end]: Coordinates) -> Option<Coordinates> {
        (file == self.file && start >= self.origin && start <= end && end <= self.end)
            .then(|| [file, start - self.origin, end - self.origin])
    }
    pub(super) fn absolute(self, [file, start, end]: Coordinates) -> Option<Coordinates> {
        let a = start.checked_add(self.origin)?;
        let b = end.checked_add(self.origin)?;
        (file == self.file && start <= end && b <= self.end).then_some([file, a, b])
    }
    fn span(self, span: Span, h: &mut FingerprintBytes) -> Option<()> {
        self.local(coordinates(span))?.hash(h);
        Some(())
    }
    fn locals(self, values: &[crate::ir::Local], h: &mut FingerprintBytes) -> Option<()> {
        values.len().hash(h);
        for crate::ir::Local {
            name,
            ty,
            mutable,
            span,
        } in values
        {
            (name, ty, mutable).hash(h);
            self.span(*span, h)?;
        }
        Some(())
    }
    fn exprs(self, values: &[Expr], h: &mut FingerprintBytes) -> Option<()> {
        values.len().hash(h);
        for e in values {
            self.expr(e, h)?;
        }
        Some(())
    }
    fn expr(self, e: &Expr, h: &mut FingerprintBytes) -> Option<()> {
        let Expr { kind, ty, span } = e;
        ty.hash(h);
        self.span(*span, h)?;
        std::mem::discriminant(kind).hash(h);
        // Whitelist only ordinary local computations. Each accepted variant
        // binds every field, so a new IR field cannot be silently ignored.
        match kind {
            E::Int(v) => v.hash(h),
            E::Bool(v) => v.hash(h),
            E::Char(v) => v.hash(h),
            E::None | E::Unit => {}
            E::Local(v) => v.hash(h),
            E::Some(v)
            | E::Deref(v)
            | E::Neg(v)
            | E::IntCast(v)
        | E::EnumRetype(v)
            | E::Not(v)
            | E::Len(v)
            | E::Inner(v)
            | E::Slice(v) => self.expr(v, h)?,
            E::Array(values) => self.exprs(values, h)?,
            E::Record(values) => {
                values.len().hash(h);
                for (index, value) in values {
                    index.hash(h);
                    self.expr(value, h)?;
                }
            }
            E::Field(v, index) => {
                self.expr(v, h)?;
                index.hash(h);
            }
            E::Borrow {
                mutable,
                raw,
                place,
            } => {
                (mutable, raw).hash(h);
                self.expr(place, h)?;
            }
            E::IntBits(op, a, b) => {
                op.hash(h);
                self.expr(a, h)?;
                self.expr(b, h)?;
            }
            E::Binary(op, a, b) | E::ArithmeticFits(op, a, b) => {
                op.hash(h);
                self.expr(a, h)?;
                self.expr(b, h)?;
            }
            E::Index(a, b) => {
                self.expr(a, h)?;
                self.expr(b, h)?;
            }
            E::Subslice { base, start, end } => {
                self.expr(base, h)?;
                self.expr(start, h)?;
                self.expr(end, h)?;
            }
            _ => return None,
        }
        Some(())
    }
    fn signature(self, s: &Signature, h: &mut FingerprintBytes) -> Option<()> {
        // Deliberately exhaustive destructuring without '..'. The projection
        // retains every field; only verified in-function coordinates change.
        let Signature {
            generated_thread_copy,
            provider_allocation,
            trait_handle_contract,
            trait_memory_contract,
            unavailable_effect_closers,
            name,
            type_params,
            foreign,
            ffi,
            allocation,
            body_allocation,
            declaration,
            params,
            ret,
            span,
            requires,
            inferred_requirement,
            inferred_origins,
            call_write_footprint,
            permission_frame,
            call_permissions,
            call_memory,
            dispatch_ready,
            static_effects,
            starts_program,
            mutable_statics,
            ensures,
            declared_ensures,
        } = s;
        (generated_thread_copy, provider_allocation, trait_handle_contract, trait_memory_contract, unavailable_effect_closers, name, type_params, foreign, ffi, allocation, body_allocation).hash(h);
        self.span(*declaration, h)?;
        self.locals(params, h)?;
        ret.hash(h);
        self.span(*span, h)?;
        self.exprs(requires, h)?;
        (
            inferred_requirement,
            inferred_origins,
            call_write_footprint,
            permission_frame,
            call_permissions,
            call_memory,
            dispatch_ready,
            static_effects,
            starts_program,
            mutable_statics,
        )
            .hash(h);
        self.exprs(ensures, h)?;
        declared_ensures.hash(h);
        Some(())
    }
    pub(super) fn hash(function: &Function, h: &mut FingerprintBytes) -> Option<Self> {
        let base = Self::of(function)?;
        let Function {
            id,
            signature,
            locals,
            blocks,
            trait_contract,
            effects,
            callees,
            address_taken,
            has_staging,
            iteration_bound,
        } = function;
        id.hash(h);
        base.signature(signature, h)?;
        base.locals(locals, h)?;
        blocks.len().hash(h);
        for crate::ir::Block {
            instructions,
            end,
            allocator,
        } in blocks
        {
            instructions.len().hash(h);
            for crate::ir::Instr { kind, span } in instructions {
                base.span(*span, h)?;
                std::mem::discriminant(kind).hash(h);
                match kind {
                    I::Live(id, init) => {
                        id.hash(h);
                        init.is_some().hash(h);
                        if let Some(e) = init {
                            base.expr(e, h)?;
                        }
                    }
                    I::Eval(e) | I::Assert(e) | I::AssertProof(e) | I::Destroy(e) => {
                        base.expr(e, h)?
                    }
                    I::Store { place, value, op } => {
                        base.expr(place, h)?;
                        base.expr(value, h)?;
                        op.hash(h);
                    }
                    I::End(id) => id.hash(h),
                    I::ApplyContract { .. }
                    | I::AssertMethodCoverage(_)
                    | I::Trust(..)
                    | I::UncheckedRead(..) => return None,
                }
            }
            std::mem::discriminant(end).hash(h);
            match end {
                Terminator::Branch { condition, yes, no } => {
                    base.expr(condition, h)?;
                    (yes, no).hash(h);
                }
                Terminator::Return(e) => base.expr(e, h)?,
                Terminator::Goto(to) => to.hash(h),
                Terminator::RequirementFailed | Terminator::Unreachable => {}
            }
            allocator.hash(h);
        }
        (trait_contract, effects, callees, address_taken, has_staging).hash(h);
        iteration_bound.is_some().hash(h);
        if let Some(bound) = iteration_bound {
            let crate::ir::IterationBound {
                span,
                limit,
                upper_bound,
            } = bound.as_ref();
            base.span(*span, h)?;
            (limit, upper_bound).hash(h);
        }
        Some(base)
    }
    pub(super) fn localize(self, proof: &mut StoredProof) -> Option<()> {
        if !proof.requirements.is_empty()
            || !proof.calls.is_empty()
            || proof.proven.iter().any(|(_, at)| self.local(*at).is_none())
            || proof
                .allocation_origin
                .is_some_and(|at| self.local(at).is_none())
        {
            return None;
        }
        for fact in &mut proof.arithmetic_ranges { fact.at = self.local(fact.at)?; }
        for (_, at) in &mut proof.proven {
            *at = self.local(*at)?;
        }
        if let Some(at) = &mut proof.allocation_origin {
            *at = self.local(*at)?;
        }
        Some(())
    }
}
