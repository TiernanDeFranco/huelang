//! Shared, verified runtime closure consumed by both native backends.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

use crate::{
    Check,
    diag::{Diagnostic, Span},
    generics,
    ir::{
        AllocatorMode, Block, Expr, ExprKind as E, Function, InlineC, InstrKind as I, Signature,
        Static, Terminator, TraitObjectMethod, Type,
    },
    resolve::SimdAdd,
    syntax::{AllocationEffect, BinOp},
};

use super::{
    Optimizations, check_assumption_closure, explicit_extern, ffi_export, ffi_link_name, optimizer,
    require_assumptions, shared, unsupported,
};

pub(super) struct Program<'a> {
    pub(super) trust_checks: BTreeMap<usize, Vec<TrustCheck>>,
    pub(super) instrumented_trust: Vec<super::InstrumentedTrust>,
    pub(super) instrument_trust: bool,
    pub(super) check: &'a Check,
    pub(super) entry: Option<usize>,
    pub(super) root: Span,
    // Layout can be needed even when no operation calls the owned-string
    // runtime (an inactive owner-bearing enum alternative is one example).
    pub(super) strings: bool,
    pub(super) string_runtime: bool,
    pub(super) maps: bool,
    pub(super) math: bool,
    pub(super) slot_providers: BTreeSet<usize>,
    pub(super) slot_payloads: Vec<(Type, Span)>,
    pub(super) slot_arrays: Vec<(Type, usize, Span)>,
    pub(super) functions: Vec<Arc<Function>>,
    pub(super) statics: BTreeMap<usize, Arc<Static>>,
    pub(super) assets: BTreeMap<String, Arc<[u8]>>,
    pub(super) trait_tables: BTreeMap<Vec<usize>, (usize, Span)>,
    pub(super) inline_trait_payloads: Vec<Type>,
    pub(super) inline: Vec<InlineC>,
    pub(super) promoted_storage: usize,
    pub(super) shared_count_pairs_elided: usize,
    pub(super) body_copy_workers: usize,
    origins: HashMap<usize, usize>,
    pub(super) address_taken: BTreeSet<usize>,
}

/// Guards use the returned scalar and values already passed to C. No
/// proof expression can introduce a load, call or trapping arithmetic.
#[derive(Clone, Hash)]
pub(super) struct TrustCheck {
    pub(super) predicate: TrustPredicate,
    pub(super) span: Span,
}

#[derive(Clone, Hash)]
pub(super) enum TrustPredicate {
    Compare(BinOp, TrustBound),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
}

#[derive(Clone, Copy, Hash)]
pub(super) enum TrustBound {
    Literal(u64),
    Scalar(usize),
    SliceLength(usize),
}

fn result_predicate(signature: &Signature, expr: &Expr) -> Result<TrustPredicate, Span> {
    let E::Binary(op, left, right) = &expr.kind else {
        return Err(expr.span);
    };
    if matches!(op, BinOp::And | BinOp::Or) {
        let a = Box::new(result_predicate(signature, left)?);
        let b = Box::new(result_predicate(signature, right)?);
        return Ok(if *op == BinOp::And {
            TrustPredicate::And(a, b)
        } else {
            TrustPredicate::Or(a, b)
        });
    }
    if !matches!(
        op,
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
    ) || !matches!(left.kind, E::Local(usize::MAX))
        || !matches!(signature.ret, Type::Int(int) if !int.signed && int.bits <= 64)
        || left.ty != signature.ret
        || right.ty != signature.ret
    {
        return Err(expr.span);
    }
    let bound =
        match &right.kind {
            E::Int(n) => TrustBound::Literal(u64::try_from(*n).map_err(|_| right.span)?),
            E::Local(i) if signature.params.get(*i).is_some_and(|p| p.ty == right.ty) => {
                TrustBound::Scalar(*i)
            }
            E::Len(view) if right.ty == Type::USIZE => {
                let E::Local(i) = view.kind else {
                    return Err(view.span);
                };
                if !signature.params.get(i).is_some_and(|p| {
                    p.ty == view.ty && crate::ffi::c_slice_element(&p.ty).is_some()
                }) {
                    return Err(view.span);
                }
                TrustBound::SliceLength(i)
            }
            _ => return Err(right.span),
        };
    Ok(TrustPredicate::Compare(*op, bound))
}

fn result_checks(signature: &Signature) -> Result<Vec<TrustCheck>, Span> {
    signature
        .ensures
        .iter()
        .map(|predicate| {
            Ok(TrustCheck {
                predicate: result_predicate(signature, predicate)?,
                span: predicate.span,
            })
        })
        .collect()
}

fn validate_local_trust(condition: &Expr) -> Result<(), Span> {
    let operand = |expr: &Expr| {
        matches!(expr.ty, Type::Int(_)) && matches!(expr.kind, E::Int(_) | E::Local(_))
    };
    if condition.ty == Type::Bool
        && matches!(
            &condition.kind,
            E::Binary(
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge,
                left,
                right,
            ) if operand(left) && operand(right)
        )
    {
        Ok(())
    } else {
        Err(condition.span)
    }
}

impl Program<'_> {
    /// Only a reached stock argument provider requires argc/argv startup glue.
    pub(super) fn uses_process_arguments(&self) -> bool {
        self.functions.iter().any(|f| {
            if !explicit_extern(&f.signature) { return false; }
            self.check.project.functions.get(f.id).is_some_and(|entry| {
                self.check.project.is_std_module(entry.module)
                    && self.check.project.qualified_module(entry.module) == "std::process::arguments"
            })
        })
    }

    pub(super) fn strict_simd_add(
        &self,
        function: &Function,
    ) -> Result<Option<SimdAdd>, Box<Diagnostic>> {
        let Some(&(plan, span)) = self.check.project.simd_adds.get(&function.id) else {
            return Ok(None);
        };
        if self.check.project.target != crate::resolve::TargetKind::Hosted
            || self.check.project.ape
            || self.check.project.firmware.is_some()
        {
            return Err(unsupported(span, "#[simd(4)] requires hosted x64 Windows or Linux").into());
        }
        let view = |ty: &Type, writable| {
            matches!(ty, Type::Ptr { mutable, inner }
                if *mutable == writable && matches!(inner.as_ref(), Type::Slice(item) if **item == Type::CFloat(32)))
        };
        let valid = match (plan, function.signature.params.as_slice()) {
            (SimdAdd::Array(extent), [a, b, out]) => {
                let array = |ty: &Type| {
                    matches!(ty, Type::Inline(item, n)
                    if **item == Type::CFloat(32) && u64::try_from(*n).ok() == Some(u64::from(extent)))
                };
                array(&a.ty)
                    && array(&b.ty)
                    && matches!(&out.ty, Type::Ptr { mutable: true, inner } if array(inner))
            }
            (SimdAdd::Slices, [a, b, out]) => {
                view(&a.ty, false) && view(&b.ty, false) && view(&out.ty, true)
            }
            (SimdAdd::InPlaceSlice, [src, out]) => view(&src.ty, false) && view(&out.ty, true),
            _ => false,
        };
        if !valid || function.signature.ret != Type::Unit {
            return Err(unsupported(span, "invalid typed #simd signature").into());
        }
        Ok(Some(plan))
    }

    /// Only pass the destination's exclusive-access fact to C for the exact
    /// verified SIMD loop, not for arbitrary mutable Hue references.
    pub(super) fn strict_simd_noalias(&self, function: &Function, plan: SimdAdd) -> bool {
        let origin = self.origin(function.id);
        if !self.check.summaries[origin].independently_verified() {
            return false;
        }
        let signature = &self.check.functions[origin].signature;
        // The complete original views, not just a possibly narrower prefix,
        // must be disjoint. The optimized signature has erased those facts.
        let disjoint = |first, second| {
            signature.requires.iter().any(|req| {
                let E::MemoryPredicate(crate::ir::MemoryPredicate::Disjoint, args) = &req.kind else {
                    return false;
                };
                let [a, a_len, b, b_len] = args.as_slice() else {
                    return false;
                };
                let full_view = |addr: &Expr, len: &Expr, id| {
                    matches!(addr.kind, E::Local(local) if local == id)
                        && matches!(&len.kind, E::Len(view) if matches!(view.kind, E::Local(local) if local == id))
                };
                (full_view(a, a_len, first) && full_view(b, b_len, second))
                    || (full_view(a, a_len, second) && full_view(b, b_len, first))
            })
        };
        match plan {
            // Array inputs are passed by value into the exact checked body.
            SimdAdd::Array(_) => true,
            SimdAdd::Slices => disjoint(0, 2) && disjoint(1, 2),
            SimdAdd::InPlaceSlice => disjoint(0, 1),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct SlotLayout<'a> {
    payloads: &'a [(Type, Span)],
    arrays: &'a [(Type, usize, Span)],
}

impl SlotLayout<'_> {
    pub(super) fn payload(self, ty: &Type, span: Span) -> Result<usize, Diagnostic> {
        self.payloads
            .iter()
            .position(|(item, _)| item == ty)
            .ok_or_else(|| {
                unsupported(
                    span,
                    "custom allocator has no declared slot for this payload",
                )
            })
    }

    pub(super) fn array(self, ty: &Type, span: Span) -> Result<usize, Diagnostic> {
        self.arrays
            .iter()
            .position(|(item, _, _)| item == ty)
            .map(|index| self.payloads.len() + index)
            .ok_or_else(|| {
                unsupported(span, "custom allocator has no declared slot for this array")
            })
    }
}

impl Program<'_> {
    /// This only selects the new representation path; native emission must
    /// independently validate its complete proof closure before using it.
    pub(super) fn firmware_string_layout_only(&self) -> bool {
        self.check.project.firmware.is_some()
            && self.strings
            && !self.string_runtime
            && !self.maps
            && self.slot_layout().is_none()
    }

    pub(super) fn slot_layout(&self) -> Option<SlotLayout<'_>> {
        (!self.slot_providers.is_empty()).then_some(SlotLayout {
            payloads: &self.slot_payloads,
            arrays: &self.slot_arrays,
        })
    }

    pub(super) fn origin(&self, id: usize) -> usize {
        self.origins.get(&id).copied().unwrap_or(id)
    }

    pub(super) fn module(&self, id: usize) -> usize {
        self.check.project.functions[self.origin(id)].module
    }
}

pub(super) fn asset_symbol(bytes: &[u8]) -> String {
    format!("hue_asset_{}", blake3::hash(bytes).to_hex())
}

pub(super) fn static_symbol(id: usize) -> String {
    format!("hue_s{id}")
}

pub(super) fn trait_table_symbol(id: usize) -> String {
    format!("hue_trait_table_{id}")
}

pub(super) fn trait_call_method<'a>(
    result: &Type,
    span: Span,
    receiver: &'a Expr,
    slot: usize,
    args: &[Expr],
) -> Result<&'a TraitObjectMethod, Diagnostic> {
    let Type::TraitRef(object) = &receiver.ty else {
        return Err(unsupported(
            span,
            "trait dispatch requires a borrowed trait value",
        ));
    };
    let Some(method) = object.methods.get(slot) else {
        return Err(unsupported(
            span,
            "trait dispatch has no method at this slot",
        ));
    };
    if *result != method.ret || !args.iter().map(|arg| &arg.ty).eq(method.params.iter()) {
        return Err(unsupported(
            span,
            "trait dispatch does not match the object signature",
        ));
    }
    Ok(method)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Instance {
    template: usize,
    types: Vec<Type>,
    allocator: AllocatorMode,
    skip_entry_guard: bool,
}

/// Specialize only direct calls when a pure entry guard is known from the
/// typed operands. Pointer identity, user calls, mutable loads and dynamic
/// lengths do not get guessed. Only the guarded original can be referenced.
fn entry_guard_proved(check: &Check, target: usize, args: &[Expr]) -> bool {
    let function = &check.functions[target];
    if function.signature.ffi.is_some() || !check.summaries[target].independently_verified() {
        return false;
    }
    let Some(span) = check.project.functions[target].function.runtime_requirement else {
        return false;
    };
    let Some(block) = function.blocks.first() else {
        return false;
    };
    let Terminator::Branch { condition, .. } = &block.end else {
        return false;
    };
    if !block.instructions.is_empty() || condition.span != span {
        return false;
    }
    let E::Binary(op, left, right) = &condition.kind else {
        return matches!(condition.kind, E::Bool(true));
    };
    if !matches!(left.ty, Type::Int(int) if !int.signed) || left.ty != right.ty {
        return false;
    }
    fn array_len(ty: &Type) -> Option<u128> {
        match ty {
            Type::Inline(_, count) => Some(*count as u128),
            Type::Ptr { inner, .. } => array_len(inner),
            _ => None,
        }
    }
    fn operand(expr: &Expr, args: &[Expr]) -> Option<u128> {
        match &expr.kind {
            E::Int(value) => Some(*value),
            E::Local(id) => match args.get(*id)?.kind {
                E::Int(value) => Some(value),
                _ => None,
            },
            E::Len(base) => {
                if let Some(length) = array_len(&base.ty) {
                    return Some(length);
                }
                let E::Local(id) = base.kind else { return None };
                let actual = args.get(id)?;
                if let E::Slice(array) = &actual.kind {
                    array_len(&array.ty)
                } else {
                    array_len(&actual.ty)
                }
            }
            _ => None,
        }
    }
    let (Some(left), Some(right)) = (operand(left, args), operand(right, args)) else {
        return false;
    };
    use crate::syntax::BinOp;
    match op {
        BinOp::Lt => left < right,
        BinOp::Le => left <= right,
        BinOp::Gt => left > right,
        BinOp::Ge => left >= right,
        BinOp::Eq => left == right,
        BinOp::Ne => left != right,
        _ => false,
    }
}
// Local stages use original proof evidence and do not discover new program
// dependencies. Reachability and assumption gates stay in the serial planner.
fn prepare_body<'a>(
    check: &'a Check, function: &mut Function, id: usize, instance: &Instance,
    optimizations: Optimizations, forwarders: &mut Forwarders<'a>,
) -> Result<(usize, usize), Diagnostic> {
    if instance.types.is_empty() && !optimizations.instrument_trust
        && check.summaries[instance.template].independently_verified()
    {
        optimizer::apply_verified_arithmetic(function, &check.reports[instance.template].arithmetic_ranges);
    }
    // Reuse the ordinary load emitter. The statement grants no branch
    // or alias fact and never requests a runtime bounds guard.
    for block in &mut function.blocks {
        for instruction in &mut block.instructions {
            if let I::UncheckedRead(local, read, _) = &instruction.kind {
                if read.unchecked_array_read().is_none() {
                    return Err(unsupported(
                        instruction.span,
                        "invalid unchecked array read",
                    ));
                }
                instruction.kind = I::Live(*local, Some(read.clone()));
            }
        }
    }
    if !instance.types.is_empty() {
        instantiate(function, &instance.types);
    }
    if id != instance.template {
        function.id = id;
    }
    devirtualize_locals(check, function, forwarders)?;
    for block in &function.blocks {
        for instruction in &block.instructions {
            if let I::Trust(condition, _) = &instruction.kind {
                validate_local_trust(condition).map_err(|span| {
                    unsupported(
                        span,
                        "native local trust requires an integer-local or literal comparison",
                    )
                })?;
            }
        }
    }
    if !optimizations.instrument_trust {
        for block in &mut function.blocks {
            block
                .instructions
                .retain(|instruction| !matches!(&instruction.kind, I::Trust(..)));
        }
    }
    let summary = &check.summaries[instance.template];
    let strict = summary.independently_verified();
    let mut shared_count_pairs_elided = 0;
    if strict {
        shared_count_pairs_elided = shared::legalize_shared(function);
    }
    if instance.skip_entry_guard {
        let Terminator::Branch { yes, .. } = function.blocks[0].end else {
            unreachable!("entry guard selected for this specialization")
        };
        function.blocks[0].end = Terminator::Goto(yes);
    }
    let promoted_storage = optimizer::optimize(
        function,
        check.proven_branches(instance.template),
        strict && optimizations.storage_elision,
        strict && optimizations.storage_elision && !optimizations.instrument_trust,
        check,
        strict,
    );
    Ok((promoted_storage, shared_count_pairs_elided))
}

struct BodyCopy {
    function: Function,
    prepared: Option<(usize, usize)>,
}

fn parallel_body_copies(
    check: &Check,
    pending: &[(usize, Instance)],
    jobs: usize,
    optimizations: Optimizations,
) -> Option<(Vec<Option<BodyCopy>>, usize)> {
    let workers = jobs
        .min(std::thread::available_parallelism().map_or(1, usize::from))
        .min(8);
    if workers <= 1 || !(512..=16_384).contains(&check.functions.len()) {
        return None;
    }
    let mut reachable = vec![false; check.functions.len()];
    let mut todo = pending.iter().map(|(_, instance)| instance.template).collect::<Vec<_>>();
    // Bound the speculative copies by a conservative size proxy; false
    // negatives merely use the normal serial clone path.
    let mut weight = 0usize;
    while let Some(id) = todo.pop() {
        if std::mem::replace(reachable.get_mut(id)?, true) {
            continue;
        }
        let body = &check.functions[id];
        weight = weight.saturating_add(body.locals.len()).saturating_add(body.blocks.len());
        for block in &body.blocks {
            weight = weight.saturating_add(block.instructions.len());
        }
        if weight > 262_144 {
            return None;
        }
        todo.extend(body.callees.iter().copied());
        todo.extend(body.address_taken.iter().copied());
    }
    let count = reachable.iter().filter(|&&v| v).count();
    if count < 512 || count < check.functions.len().saturating_mul(3) / 4 {
        return None;
    }
    let chunk = check.functions.len().div_ceil(workers);
    let copies = std::thread::scope(|scope| {
        let mut tasks = Vec::new();
        for (bodies, wanted) in check.functions.chunks(chunk).zip(reachable.chunks(chunk)) {
            tasks.push(scope.spawn(move || {
                let mut forwarders = HashMap::new();
                bodies.iter().zip(wanted).map(|(f, &yes)| {
                    if !yes || f.signature.type_params != 0 || f.signature.foreign.is_some() || f.blocks.is_empty() {
                        return None;
                    }
                    let mut function = (**f).clone();
                    let mut prepared = None;
                    // A speculative optimized body is eligible only for the
                    // exact ordinary instance and independently verified runtime
                    // functions with no local trait-dispatch work. Any failure
                    // falls back to the original serial diagnostics and stages.
                    if check.summaries[f.id].independently_verified()
                        && check.project.functions[f.id].function.kind == crate::syntax::FunctionKind::Runtime
                        && !f.locals.iter().any(|local| local.ty.contains_trait_handle())
                    {
                        let instance = Instance { template:f.id,types:Vec::new(),allocator:AllocatorMode::Heap,skip_entry_guard:false };
                        match prepare_body(check,&mut function,f.id,&instance,optimizations,&mut forwarders) {
                            Ok(counts) => prepared=Some(counts),
                            Err(_) => function=(**f).clone(),
                        }
                    }
                    Some(BodyCopy { function, prepared })
                }).collect::<Vec<_>>()
            }));
        }
        let mut copies = Vec::with_capacity(check.functions.len());
        for task in tasks {
            copies.extend(task.join().expect("native body copy worker completed"));
        }
        copies
    });
    Some((copies, check.functions.len().div_ceil(chunk)))
}
// This is deliberately narrower than "emit every checked declaration":
// generics without runtime types, provider/foreign entries, ownership,
// unverifiable/trusted effects and unknown layouts are never manufactured as
// machine-code roots. Keep the existing native closure and all local
// optimizations. The extra roots are only for whole-function DCE measurement.
fn retention_type(ty:&Type)->bool {
    match ty {
        Type::Unit|Type::Bool|Type::Char|Type::Str|Type::String|Type::Int(_)|Type::CFloat(32|64)=>true,
        Type::Inline(k,_)|Type::Option(k)|Type::Slice(k)=>retention_type(k),
        Type::Ptr{mutable:false,inner}=>retention_type(inner),
        Type::Record(r)=>!r.in_place() && ty.is_copy()
            && r.type_args.iter().all(retention_type)
            && r.fields.iter().all(|f|retention_type(&f.ty)),
        _=>false,
    }
}
fn benchmark_retention_roots(check:&Check)->Vec<usize> {
    let n=check.functions.len();
    let mut allowed=vec![false;n];
    let mut reverse=vec![Vec::new();n];
    let mut queue=std::collections::VecDeque::new();
    for f in &check.functions {
        let id=f.id;
        let sig=&f.signature;
        let summary=check.summaries[id];
        let report=&check.reports[id];
        allowed[id]=summary.independently_verified()
            && !summary.effects.may_allocate && !summary.effects.may_resize
            && !summary.effects.may_deallocate && !summary.effects.may_invalidate_heap
            && !report.unknown_static_effects() && report.static_reads().next().is_none()
            && report.static_writes().next().is_none()
            && report.trusted_c.is_empty() && report.local_trust.is_empty()
            && report.unchecked_bounds.is_empty()
            && sig.foreign.is_none() && sig.ffi.is_none() && sig.type_params==0
            && sig.body_allocation==AllocationEffect::Free
            && check.project.functions[id].function.kind==crate::syntax::FunctionKind::Runtime
            && !f.blocks.is_empty()
            && !check.project.simd_adds.contains_key(&id)
            && sig.unavailable_effect_closers.is_empty()
            && retention_type(&sig.ret)
            && sig.params.iter().all(|p|retention_type(&p.ty))
            && f.locals.iter().all(|l|retention_type(&l.ty))
            && check.project.unavailable_provider_message(id).is_none();
        for dep in f.callees.iter().chain(&f.address_taken).copied(){
            if dep<n {reverse[dep].push(id);}else{allowed[id]=false;}
        }
        if !allowed[id]{queue.push_back(id);}
    }
    // Entire syntactic call/address closure must be eligible. This may
    // conservatively omit dead references or verified generic instantiations;
    // it never introduces a missing/foreign runtime body just to benchmark.
    while let Some(id)=queue.pop_front(){
        for &caller in &reverse[id]{
            if std::mem::replace(&mut allowed[caller],false){queue.push_back(caller);}
        }
    }
    allowed.iter().enumerate().filter_map(|(id,&yes)|yes.then_some(id)).collect()
}
pub(super) fn prepare(
    check: &Check,
    root: Span,
    entry: Option<usize>,
    optimizations: Optimizations,
    jobs: usize,
) -> Result<Program<'_>, Diagnostic> {
    crate::sema::provider_effects::validate_native_provider_protocols(check)?;
    let root_allocator = check
        .project
        .default_allocator_mode()
        .unwrap_or(AllocatorMode::Heap);
    let slot_provider = check.project.slot_provider();
    let ordinary_allocator = slot_provider.map_or(AllocatorMode::Heap, AllocatorMode::SlotProvider);
    let mut slot_providers = BTreeSet::new();
    let mut instances = HashMap::<Instance, usize>::new();
    let mut runtime_type_parameters = HashMap::<usize, Vec<bool>>::new();
    let mut pending = Vec::new();
    let mut originals = vec![false; check.functions.len()];
    if let Some(entry) = entry {
        check_assumption_closure(check, entry)?;
        pending.push((
            entry,
            Instance {
                template: entry,
                types: Vec::new(),
                allocator: root_allocator,
                skip_entry_guard: false,
            },
        ));
        originals[entry] = true;
    }
    if let Some(selector) = slot_provider {
        slot_providers.insert(selector);
        if !std::mem::replace(&mut originals[selector], true) {
            pending.push((
                selector,
                Instance {
                    template: selector,
                    types: Vec::new(),
                    allocator: ordinary_allocator,
                    skip_entry_guard: false,
                },
            ));
        }
    }
    for function in &check.functions {
        if ffi_export(&function.signature)
            && (entry.is_some()
                || check
                    .project
                    .is_entry_package(check.project.functions[function.id].module))
            && !std::mem::replace(&mut originals[function.id], true)
        {
            check_assumption_closure(check, function.id)?;
            pending.push((
                function.id,
                Instance {
                    template: function.id,
                    types: Vec::new(),
                    allocator: ordinary_allocator,
                    skip_entry_guard: false,
                },
            ));
        }
    }
    if optimizations.retain_unused_verified {
        if entry.is_none() || check.project.target!=crate::resolve::TargetKind::Hosted
            || check.project.ape || check.project.firmware.is_some() || check.project.external_target.is_some() {
            return Err(unsupported(root,"benchmark retention requires an ordinary hosted executable"));
        }
        for id in benchmark_retention_roots(check) {
            if !std::mem::replace(&mut originals[id],true){
                pending.push((id,Instance{template:id,types:Vec::new(),allocator:ordinary_allocator,skip_entry_guard:false}));
            }
        }
    }
    // Prepare independent ordinary bodies concurrently for dense closures.
    // The normal reachability walk still checks every actually emitted body.
    // Specialized instances use the same local stages serially.
    let (mut clones, body_copy_workers) = match parallel_body_copies(check, &pending, jobs, optimizations) {
        Some((copies, workers)) => (Some(copies), workers),
        None => (None, 1),
    };
    let mut external_symbols = BTreeMap::new();
    let mut origins = HashMap::new();
    let mut address_taken = BTreeSet::new();
    let mut strings = false;
    let mut string_runtime = false;
    let mut maps = false;
    let mut math = false;
    let mut functions = Vec::new();
    let mut statics = BTreeMap::new();
    let mut assets = BTreeMap::<String, Arc<[u8]>>::new();
    let mut trait_tables = BTreeMap::new();
    let mut inline_trait_payloads = Vec::new();
    let mut slot_payloads: Vec<(Type, Span)> = Vec::new();
    let mut slot_arrays: Vec<(Type, usize, Span)> = Vec::new();
    let mut trait_witnesses = HashMap::<usize, Option<Vec<usize>>>::new();
    let mut uses_dynamic_dispatch = Vec::new();
    let mut inline = Vec::new();
    let mut forwarders = HashMap::new();
    let mut value_wrappers = HashMap::new();
    let mut promoted_storage = 0;
    let mut shared_count_pairs_elided = 0;
    let mut trust_checks = BTreeMap::new();
    let mut instrumented_trust = Vec::new();
    let mut index = 0;
    while index < pending.len() {
        let (id, instance) = pending[index].clone();
        index += 1;
        let original = &check.functions[instance.template];
        require_assumptions(check, original)?;
        let export = ffi_export(&original.signature);
        let import = explicit_extern(&original.signature);
        if import && check.project.host_fs_adapter_unavailable(check.project.functions[instance.template].module) {
            return Err(unsupported(original.signature.declaration,"the selected external target has no hosted filesystem backend; use its selected FileSystem or AsyncFileReads provider"));
        }
        let native_module=check.project.thread_copy_adapter().filter(|_|original.signature.generated_thread_copy)
            .map_or(check.project.functions[instance.template].module,|(_,module,_)|module);
        if import && check.project.host_thread_adapter_unavailable(native_module,original.signature.generated_thread_copy) {
            return Err(unsupported(original.signature.declaration,"the selected external target has no hosted thread backend; use its selected ThreadJobs adapter"));
        }
        if original.signature.generated_thread_copy && check.project.ape {
            return Err(unsupported(original.signature.declaration,"target 'ape' does not yet support selected native thread payload bindings"));
        }
        if export || import {
            let symbol = ffi_link_name(&original.signature);
            if original.signature.generated_thread_copy && (!import || check.project.thread_copy_adapter().is_none_or(|(_,_,s)|s!=symbol))
                || !original.signature.generated_thread_copy && (symbol=="hue_std_thread_dispatch_copy"
                    || check.project.thread_copy_adapter().is_some_and(|(_,_,s)|s==symbol))
            {
                return Err(unsupported(original.signature.declaration, "Reserved thread payload bridge"));
            }
            if compiler_symbol(symbol) || original.signature.generated_thread_copy && symbol.starts_with("hue_copy_callback_") || (export || original.signature.generated_thread_copy) && runtime_symbol(symbol) {
                return Err(unsupported(
                    original.signature.declaration,
                    "FFI symbol conflicts with a compiler-generated or runtime identifier",
                ));
            }
            if !original.signature.generated_thread_copy
                && let Some(previous) = external_symbols.insert(symbol, original.signature.declaration)
            {
                let mut error = unsupported(
                    original.signature.declaration,
                    format!("FFI symbol '{symbol}' has more than one declaration"),
                );
                error.related.push(crate::diag::Related {
                    span: previous,
                    message: "Other FFI declaration".into(),
                });
                return Err(error);
            }
        }
        if import {
            if optimizations.instrument_trust && !original.signature.ensures.is_empty() {
                let checks = result_checks(&original.signature).map_err(|span| unsupported(
                    span,
                    "--instrument-trust requires unsigned result comparisons with literals, scalar arguments or slice lengths, optionally joined by && or ||",
                ))?;
                trust_checks.insert(id, checks);
            }
            let mut declaration = (**original).clone();
            optimizer::erase_signature(&mut declaration.signature);
            functions.push(Arc::new(declaration));
            continue;
        }
        if original.signature.foreign.is_some()
            || original.blocks.is_empty()
            || check.project.functions[instance.template].function.kind
                != crate::syntax::FunctionKind::Runtime
            || original.signature.type_params != instance.types.len()
        {
            return Err(unsupported(
                original.signature.declaration,
                "function has no supported concrete native body",
            ));
        }
        let copy = if id == instance.template && instance.types.is_empty() && !instance.skip_entry_guard {
            clones.as_mut().and_then(|copies| copies.get_mut(id)?.take())
        } else { None };
        let (mut function, prepared) = match copy {
            Some(copy) => (copy.function, copy.prepared),
            None => ((**original).clone(), None),
        };
        let (promoted, elided) = match prepared {
            Some(counts) => counts,
            None => prepare_body(check, &mut function, id, &instance, optimizations, &mut forwarders)?,
        };
        if id != instance.template { origins.insert(id, instance.template); }
        promoted_storage += promoted;
        shared_count_pairs_elided += elided;
        if optimizations.instrument_trust {
            for (block, reachable) in function.blocks.iter().zip(reach(&function.blocks)) {
                if !reachable {
                    continue;
                }
                for instruction in &block.instructions {
                    if let I::Trust(_, reason) = &instruction.kind {
                        instrumented_trust.push(super::InstrumentedTrust {
                            span: instruction.span,
                            reason: reason.clone(),
                        });
                    }
                }
            }
        }
        // Reachable owner types need their definition and cleanup even if no
        // constructor is reached, including owners nested in records and options.
        for ty in function
            .locals
            .iter()
            .map(|local| &local.ty)
            .chain([&function.signature.ret])
        {
            owner_headers(ty, &mut strings, &mut maps);
        }
        let mut dynamic_dispatch = false;

        // Only executable operands participate. Erased contracts and dead CFG
        // edges never introduce machine-code dependencies.
        for block in &mut function.blocks {
            let allocator = block.allocator.resolve(instance.allocator);
            block.allocator = allocator;
            if let AllocatorMode::SlotProvider(selector) = allocator
                && slot_providers.insert(selector)
                && !std::mem::replace(&mut originals[selector], true)
            {
                pending.push((
                    selector,
                    Instance {
                        template: selector,
                        types: Vec::new(),
                        allocator: ordinary_allocator,
                        skip_entry_guard: false,
                    },
                ));
            }
            visit_block_roots(block, &mut |root| {
                walk_mut(root, &mut |expr| {
                    match &expr.kind {
                        E::Call(target,args,marker,types) if check.functions.get(*target).is_some_and(|f|f.signature.generated_thread_copy)=>{
                            let signature=&check.functions[*target].signature;
                            let valid=types.is_empty()&&*marker==signature.allocation
                                &&match (args.as_slice(),signature.params.as_slice()) {
                                    ([key,cb,input,size],[key_ty,cb_ty,input_ty,size_ty])=>{
                                        let layout=match &input_ty.ty{Type::Ptr{mutable:false,inner}=>crate::layout::value(inner),_=>None};
                                        // The existing verifier established lifetime and independently verified worker.
                                        // Native plan additionally rejects altered callback/size/bridge provenance.
                                        key.ty==key_ty.ty&&cb.ty==cb_ty.ty&&input.ty==input_ty.ty&&size.ty==size_ty.ty
                                            &&matches!(&cb.kind,E::FunctionRef(worker) if check.project.thread_copy_worker(*target)==Some(*worker))
                                            &&matches!(&size.kind,E::Int(bytes) if layout.is_some_and(|l|u128::from(l.size)==*bytes))
                                    }
                                    _=>false,
                                };
                            if !valid{return Err(unsupported(expr.span,"Generated thread payload call must preserve its exact worker, typed copy size and allocation class"))}
                        }
                        E::FunctionRef(target) if check.functions.get(*target).is_some_and(|f|f.signature.generated_thread_copy)=>{
                            return Err(unsupported(expr.span,"Generated thread payload bridge cannot be addressed or called indirectly"));
                        }
                        _=>{}
                    }
                    inline_value_wrapper(check, expr, &mut value_wrappers);
                    devirtualize(check, expr, None, &mut forwarders)?;
                    owner_headers(&expr.ty, &mut strings, &mut maps);
                    if let E::Simd(op, _) = &expr.kind {
                        math |= op.hosted_math() || *op == crate::ir::SimdOp::FloatSqrt;
                    }
                    let skip_entry_guard = match &expr.kind {
                        E::Call(target, args, _, _) => entry_guard_proved(check, *target, args),
                        _ => false,
                    };
                    let (target, mut types, requested) = match &mut expr.kind {
                        E::Call(target, _, _, types) => (target, std::mem::take(types), allocator),
                        E::FunctionRef(target) => {
                            address_taken.insert(*target);
                            (target, Vec::new(), ordinary_allocator)
                        }
                        E::Alloc(initializer)
                            if slot_provider.is_some() && allocator != AllocatorMode::Refuse =>
                        {
                            // Verify the concrete payload after specialization too.
                            if !matches!(allocator, AllocatorMode::SlotProvider(_))
                                || expr.ty.optional_boxed_payload().is_none()
                                || crate::layout::value(&initializer.ty).is_none_or(|layout| {
                                    layout.size > crate::ir::CUSTOM_SLOT_BYTES || layout.align > 16
                                })
                            {
                                return Err(unsupported(
                                    expr.span,
                                    "unsupported allocation with a custom slot provider",
                                ));
                            }
                            if !slot_payloads.iter().any(|(ty, _)| *ty == initializer.ty) {
                                slot_payloads.push((initializer.ty.clone(), expr.span));
                            }
                            return Ok(());
                        }
                        E::CallIndirect(_, _, AllocationEffect::MayAllocate)
                            if allocator == AllocatorMode::Refuse =>
                        {
                            return Err(unsupported(
                                expr.span,
                                "use a direct call so the allocator provider can be selected for this call",
                            ));
                        }
                        E::OwnedString(op, _) => {
                            strings = true;
                            string_runtime |= !matches!(op,
                                crate::ir::OwnedStringOp::New
                                    | crate::ir::OwnedStringOp::Len
                                    | crate::ir::OwnedStringOp::Capacity
                                    | crate::ir::OwnedStringOp::View);
                            let byte = super::owned_string::BYTE;
                            if slot_provider.is_some()
                                && !slot_arrays.iter().any(|(ty, _, _)| *ty == byte)
                            {
                                slot_arrays.push((
                                    byte,
                                    crate::ir::CUSTOM_SLOT_BYTES as usize,
                                    expr.span,
                                ));
                            }
                            return Ok(());
                        }
                        E::HashMap(..) => {
                            maps = true;
                            return Ok(());
                        }
                        E::HeapArray(values) if slot_provider.is_some() && !values.is_empty() => {
                            return Err(unsupported(
                                expr.span,
                                "custom slot storage cannot back owning arrays",
                            ));
                        }
                        E::CopySlice(_) | E::FillArray(..) if slot_provider.is_some() && allocator != AllocatorMode::Refuse => {
                            let Type::Option(array)=&expr.ty else {unreachable!()};
                            let Type::HeapArray(item)=array.as_ref() else {unreachable!()};
                            let count=crate::layout::value(item).filter(|l|l.size>0&&l.align<=16).map_or(0,|l|(crate::ir::CUSTOM_SLOT_BYTES/l.size) as usize);
                            if !matches!(allocator,AllocatorMode::SlotProvider(_)) || count==0 {return Err(unsupported(expr.span,"custom copy needs bounded array slots"));}
                            if !slot_arrays.iter().any(|(ty,_,_)|ty==item.as_ref()){slot_arrays.push(((**item).clone(),count,expr.span));}
                            return Ok(());
                        }
                        E::TryPush(array, _)
                            if slot_provider.is_some() && allocator != AllocatorMode::Refuse =>
                        {
                            let Type::HeapArray(item) = &array.ty else {
                                return Err(unsupported(
                                    expr.span,
                                    "custom growth requires an owning array",
                                ));
                            };
                            let count = crate::layout::value(item)
                                .filter(|layout| layout.size > 0 && layout.align <= 16)
                                .map_or(0, |layout| {
                                    (crate::ir::CUSTOM_SLOT_BYTES / layout.size) as usize
                                });
                            if !matches!(allocator, AllocatorMode::SlotProvider(_))
                                || !item.heap_payload()
                                || count == 0
                            {
                                return Err(unsupported(
                                    expr.span,
                                    "custom slot storage needs self-contained bounded array elements",
                                ));
                            }
                            if !slot_arrays.iter().any(|(ty, _, _)| *ty == **item) {
                                slot_arrays.push(((**item).clone(), count, expr.span));
                            }
                            return Ok(());
                        }
                        E::Push(..) if slot_provider.is_some() => {
                            return Err(unsupported(
                                expr.span,
                                "custom slot array growth must be fallible",
                            ));
                        }
                        E::Shared(..) if slot_provider.is_some() => {
                            return Err(unsupported(
                                expr.span,
                                "custom slot storage cannot back shared ownership",
                            ));
                        }
                        E::AssetBytes(bytes) => {
                            let symbol = asset_symbol(bytes);
                            if let Some(old) = assets.get(&symbol) {
                                if old.as_ref() != bytes.as_ref() { return Err(unsupported(expr.span, "embedded asset hash collision")); }
                            } else { assets.insert(symbol, bytes.clone()); }
                            return Ok(());
                        }
                        E::Static(definition) => {
                            statics
                                .entry(definition.id)
                                .or_insert_with(|| Arc::clone(definition));
                            return Ok(());
                        }
                        E::CallTrait { .. } => {
                            dynamic_dispatch = true;
                            return Ok(());
                        }
                        E::PackTraitRef { reference, methods }
                        | E::PackTraitOwner {
                            owner: reference,
                            methods,
                        }
                        | E::PackTraitInline {
                            value: reference,
                            methods,
                        } => {
                            validate_witness(check, &expr.ty, reference, methods, expr.span)?;
                            let (Type::TraitRef(object)
                            | Type::TraitOwner(object)
                            | Type::TraitInline(object)) = &expr.ty
                            else {
                                unreachable!("validated witness");
                            };
                            trait_witnesses
                                .entry(object.id)
                                .and_modify(|only| {
                                    if only.as_deref() != Some(methods.as_slice()) {
                                        *only = None;
                                    }
                                })
                                .or_insert_with(|| Some(methods.clone()));
                            if matches!(expr.ty, Type::TraitInline(_))
                                && !inline_trait_payloads.contains(&reference.ty)
                            {
                                inline_trait_payloads.push(reference.ty.clone());
                            }
                            if !trait_tables.contains_key(methods) {
                                trait_tables
                                    .insert(methods.clone(), (trait_tables.len(), expr.span));
                            }
                            for &target in methods.iter() {
                                if !std::mem::replace(&mut originals[target], true) {
                                    pending.push((
                                        target,
                                        Instance {
                                            template: target,
                                            types: Vec::new(),
                                            allocator: ordinary_allocator,
                                            skip_entry_guard: false,
                                        },
                                    ));
                                }
                            }
                            return Ok(());
                        }
                        E::InlineC(block) => {
                            if block.contract.permission_frame.as_ref().is_some_and(|frame|frame.queue_drain.is_some()) {
                                return Err(unsupported(expr.span,"QueueDrain cannot be lowered as inline trusted C; use the exact paired native function"));
                            }
                            inline.push((**block).clone());
                            return Ok(());
                        }
                        _ => return Ok(()),
                    };
                    let target_signature = &check.functions[*target].signature;
                    let original_allocator = if Some(*target) == entry {
                        root_allocator
                    } else {
                        ordinary_allocator
                    };
                    let selected = if target_signature.allocation == AllocationEffect::MayAllocate
                        && target_signature.foreign.is_none()
                    {
                        requested
                    } else {
                        original_allocator
                    };
                    if ffi_export(target_signature) && original_allocator != selected {
                        return Err(unsupported(
                            expr.span,
                            "a native export uses one allocator context across all its calls",
                        ));
                    }
                    if !skip_entry_guard && types.is_empty() && original_allocator == selected {
                        if !std::mem::replace(&mut originals[*target], true) {
                            pending.push((
                                *target,
                                Instance {
                                    template: *target,
                                    types,
                                    allocator: selected,
                                    skip_entry_guard: false,
                                },
                            ));
                        }
                        return Ok(());
                    }
                    if types.iter().any(|ty| !generics::supported_argument(ty)) {
                        return Err(unsupported(
                            expr.span,
                            "generic argument has no verified native specialization",
                        ));
                    }
                    if !types.is_empty() {
                        let used = runtime_type_parameters
                            .entry(*target)
                            .or_insert_with(|| body_type_parameters(&check.functions[*target]));
                        for (ty, used) in types.iter_mut().zip(used) {
                            if !*used {
                                *ty = Type::Unit;
                            }
                        }
                    }
                    let instance = Instance {
                        template: *target,
                        types,
                        allocator: selected,
                        skip_entry_guard,
                    };
                    if let Some(id) = instances.get(&instance) {
                        *target = *id;
                    } else {
                        if instances.len() == 16_384 {
                            return Err(unsupported(
                                expr.span,
                                "native generic specialization budget exceeded",
                            ));
                        }
                        let id = check.functions.len() + instances.len();
                        instances.insert(instance.clone(), id);
                        pending.push((id, instance));
                        *target = id;
                    }
                    Ok(())
                })
            })?;
        }
        function.summarize();
        if dynamic_dispatch {
            uses_dynamic_dispatch.push(functions.len());
        }
        functions.push(Arc::new(function));
    }
    for index in uses_dynamic_dispatch {
        let function = Arc::get_mut(&mut functions[index]).expect("unshared native function");
        devirtualize_single_witness(check, function, &trait_witnesses);
    }
    if let Some(id) = trust_checks.keys().find(|id| address_taken.contains(id)) {
        return Err(unsupported(
            check.functions[*id].signature.declaration,
            "--instrument-trust requires a direct call to a foreign function with postconditions",
        ));
    }
    Ok(Program {
        trust_checks,
        instrumented_trust,
        instrument_trust: optimizations.instrument_trust,
        check,
        entry,
        root,
        strings,
        string_runtime,
        maps,
        math,
        slot_providers,
        slot_payloads,
        slot_arrays,
        functions,
        statics,
        assets,
        trait_tables,
        inline_trait_payloads,
        inline,
        origins,
        address_taken,
        promoted_storage,
        shared_count_pairs_elided,
        body_copy_workers,
    })
}

fn owner_headers(ty: &Type, strings: &mut bool, maps: &mut bool) {
    if *strings && *maps {
        return;
    }
    match ty {
        Type::OwnedString => *strings = true,
        Type::HashMap(item) => {
            *maps = true;
            owner_headers(item, strings, maps);
        }
        Type::Record(record) => {
            for field in &record.fields {
                owner_headers(&field.ty, strings, maps);
            }
        }
        Type::Function { params, ret, .. } => {
            for ty in params.iter().chain([ret.as_ref()]) {
                owner_headers(ty, strings, maps);
            }
        }
        Type::Option(inner)
        | Type::Owner(inner)
        | Type::Inline(inner, _)
        | Type::HeapArray(inner)
        | Type::Ptr { inner, .. }
        | Type::RawPtr { inner, .. } => owner_headers(inner, strings, maps),
        _ => {}
    }
}

// The verifier and method resolver have already checked every concrete call.
// Keep a type parameter if it can affect a runtime value, cleanup or callee.
// An exact variant stores just its payload. Both backends pass private values
// using their layout, independent of the parent enum's generic identity.
fn body_type_parameters(function: &Function) -> Vec<bool> {
    let mut used = vec![false; function.signature.type_params];
    if function.signature.ffi.is_some() || function.signature.foreign.is_some() {
        used.fill(true);
        return used;
    }
    let note = |ty: &Type, used: &mut [bool]| type_parameters(ty, true, used);
    note(&function.signature.ret, &mut used);
    for local in &function.locals {
        note(&local.ty, &mut used);
    }
    let mut body = function.clone();
    let result = visit_roots(&mut body, &mut |root| {
        walk_mut(root, &mut |expr| {
            note(&expr.ty, &mut used);
            match &expr.kind {
                E::Call(_, _, _, arguments) => {
                    for argument in arguments {
                        type_parameters(argument, false, &mut used);
                    }
                }
                E::PackTraitRef { reference, .. }
                | E::PackTraitOwner {
                    owner: reference, ..
                }
                | E::PackTraitInline {
                    value: reference, ..
                } => {
                    // Native witness validation still uses the nominal receiver type.
                    type_parameters(&reference.ty, false, &mut used);
                }
                E::FunctionRef(_) | E::CallIndirect(..) | E::CallTrait { .. } | E::InlineC(_) => {
                    return Err(());
                }
                _ => {}
            }
            Ok(())
        })
    });
    if result.is_err() {
        used.fill(true);
    }
    used
}

fn type_parameters(ty: &Type, erase_phantom_variant_arguments: bool, used: &mut [bool]) {
    let mut note = |ty: &Type| type_parameters(ty, erase_phantom_variant_arguments, used);
    match ty {
        Type::TypeParam(id) => used[*id] = true,
        Type::Record(record) => {
            if !erase_phantom_variant_arguments || record.enum_variant.is_none() {
                record.type_args.iter().for_each(&mut note);
            }
            record.fields.iter().for_each(|field| note(&field.ty));
        }
        Type::RawPtr { inner, .. }
        | Type::Ptr { inner, .. }
        | Type::Inline(inner, _)
        | Type::SlotMap(inner, _)
        | Type::Shared(inner, _)
        | Type::Watch(inner, _)
        | Type::HeapArray(inner)
        | Type::DataArray(inner, _)
        | Type::Slice(inner)
        | Type::Owner(inner)
        | Type::Option(inner) => note(inner),
        Type::Function { params, ret, .. } => {
            params.iter().for_each(&mut note);
            note(ret);
        }
        Type::TraitRef(object) | Type::TraitOwner(object) | Type::TraitInline(object) => {
            for method in &object.methods {
                method.params.iter().for_each(&mut note);
                note(&method.ret);
            }
        }
        _ => {}
    }
}

pub(super) fn compiler_symbol(symbol: &str) -> bool {
    symbol == "main"
        || symbol == "hue_copy_prefix_shared"
        || (cfg!(windows) && symbol.starts_with("__imp_"))
        // C calls use these names in the same scope as generated locals.
        || ["hue_f", "hue_s", "hue_t", "v", "t"].iter().any(|prefix| {
            symbol.strip_prefix(prefix).is_some_and(|suffix| {
                !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
            })
        })
        || ["hue_c_", "hue_trait_", "hue_data_stack_", "hue_hash_", "hue_string_", "hue_owned_string", "hue_valid_utf8"]
            .iter()
            .any(|prefix| symbol.starts_with(prefix))
}

pub(super) fn runtime_symbol(symbol: &str) -> bool {
    symbol.starts_with("__")
        || matches!(
            symbol,
            "_start"
                | "_init"
                | "_fini"
                | "_exit"
                | "_cexit"
                | "_fpreset"
                | "abort"
                | "aligned_alloc"
                | "atexit"
                | "calloc"
                | "exit"
                | "free"
                | "malloc"
                | "memcmp"
                | "memcpy"
                | "memmove"
                | "memset"
                | "realloc"
                | "strcpy"
                | "strlen"
        )
}

fn devirtualize_single_witness(
    check: &Check,
    function: &mut Function,
    witnesses: &HashMap<usize, Option<Vec<usize>>>,
) {
    // All native descriptors originate in a reachable pack. Their witnesses
    // cannot be replaced through the C ABI or by user writes.
    visit_roots(function, &mut |root| {
        walk_mut(root, &mut |expr| {
            if let E::CallTrait {
                receiver,
                slot,
                args,
            } = &mut expr.kind
                && let Type::TraitRef(interface) = &receiver.ty
                && let Some(Some(methods)) = witnesses.get(&interface.id)
            {
                let target = methods[*slot];
                let receiver_ty = check.functions[target].signature.params[0].ty.clone();
                let mut operands = Vec::with_capacity(args.len() + 1);
                operands.push(Expr {
                    kind: E::TraitOwnerData(receiver.clone()),
                    ty: receiver_ty,
                    span: receiver.span,
                });
                operands.append(args);
                expr.kind = E::Call(target, operands, AllocationEffect::Free, Vec::new());
            }
            Ok::<_, std::convert::Infallible>(())
        })
    })
    .expect("native witness rewrite is infallible");
    function.summarize();
}

fn validate_witness(
    check: &Check,
    ty: &Type,
    source: &Expr,
    methods: &[usize],
    span: Span,
) -> Result<(), Diagnostic> {
    let (object, payload) = match (ty, &source.ty) {
        (
            Type::TraitRef(object),
            Type::Ptr {
                mutable: false,
                inner,
            },
        ) => (object, inner.as_ref()),
        (Type::TraitOwner(object), owner) if owner.boxed_payload().is_some() => {
            (object, owner.boxed_payload().unwrap())
        }
        (Type::TraitInline(object), payload) if payload.inline_trait_payload() => (object, payload),
        _ => {
            return Err(unsupported(
                span,
                "trait witnesses require a compatible read-only reference or unique owner",
            ));
        }
    };
    if matches!(payload, Type::Slice(_) | Type::Str | Type::CStr)
        || methods.len() != object.methods.len()
    {
        return Err(unsupported(
            span,
            "trait witness has an incompatible native layout",
        ));
    }
    for (&target, method) in methods.iter().zip(&object.methods) {
        let Some(function) = check.functions.get(target) else {
            return Err(unsupported(span, "trait witness has no native method"));
        };
        let sig = &function.signature;
        if !check
            .summaries
            .get(target)
            .is_some_and(|summary| summary.independently_verified())
            || sig.foreign.is_some()
            || sig.type_params != 0
            || sig.allocation != AllocationEffect::Free
            || sig
                .params
                .first()
                .is_none_or(|param| {
                    !matches!(&param.ty, Type::Ptr { mutable: false, inner } if inner.as_ref() == payload)
                })
            || !sig
                .params
                .iter()
                .skip(1)
                .map(|param| &param.ty)
                .eq(method.params.iter())
            || sig.ret != method.ret
        {
            return Err(unsupported(
                span,
                "trait witness needs a verified native method with the exact object signature",
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Dispatch {
    TraitSlot(usize),
    Forward(usize),
}

fn dispatch_operands(expr: &Expr) -> Option<(&Expr, Dispatch, &[Expr])> {
    match &expr.kind {
        E::CallTrait {
            receiver,
            slot,
            args,
        } => Some((receiver, Dispatch::TraitSlot(*slot), args)),
        E::Call(callee, args, AllocationEffect::Free, types) if types.is_empty() => {
            let (receiver, args) = args.split_first()?;
            matches!(receiver.ty, Type::TraitRef(_)).then_some((
                receiver,
                Dispatch::Forward(*callee),
                args,
            ))
        }
        _ => None,
    }
}

// The memo borrows verified bodies. Most calls never enter it, and repeated
// calls to the same forwarding function only inspect its body once.
type Forwarders<'a> = HashMap<usize, Option<(Dispatch, &'a [Expr])>>;

fn transparent_body(check: &Check, id: usize) -> Option<(&Signature, &Expr)> {
    let function = check.functions.get(id)?;
    let signature = &function.signature;
    let summary = check.summaries.get(id)?;
    if signature.type_params != 0
        || signature.foreign.is_some()
        || signature.allocation != AllocationEffect::Free
        || check.project.functions[id].function.kind != crate::syntax::FunctionKind::Runtime
        || !summary.independently_verified()
    {
        return None;
    }
    let block = function.blocks.first()?;
    let Terminator::Return(returned) = &block.end else {
        return None;
    };
    let mut body = None;
    for instruction in &block.instructions {
        let candidate = match &instruction.kind {
            I::Assert(_)
            | I::AssertProof(_)
            | I::AssertMethodCoverage(_)
            | I::ApplyContract { .. } => continue,
            I::End(local) if function.locals[*local].ty.is_copy() => continue,
            I::Live(local, Some(value))
                if *local >= signature.params.len()
                    && matches!(returned.kind, E::Local(id) if *local == id) =>
            {
                value
            }
            I::Eval(value) if matches!(returned.kind, E::Unit) => value,
            _ => return None,
        };
        if body.replace(candidate).is_some() {
            return None;
        }
    }
    let body = body.unwrap_or(returned);
    (body.ty == signature.ret).then_some((signature, body))
}

fn forwarding_body(check: &Check, id: usize) -> Option<(Dispatch, &[Expr])> {
    let (signature, body) = transparent_body(check, id)?;
    let first = signature.params.first()?;
    if !matches!(first.ty, Type::TraitRef(_)) {
        return None;
    }
    let (receiver, dispatch, args) = dispatch_operands(body)?;
    if !matches!(receiver.kind, E::Local(0)) || receiver.ty != first.ty {
        return None;
    }
    // Preserve the order and evaluation count of every supplied operand.
    // Literal arguments may be added because evaluating them has no effects.
    let mut next = 1;
    for arg in args {
        match arg.kind {
            E::Int(_) | E::Bool(_) | E::Char(_) | E::Unit => {}
            E::Local(id) if id == next => next += 1,
            _ => return None,
        }
    }
    (next == signature.params.len()).then_some((dispatch, args))
}

#[derive(Clone, Copy)]
enum ValueWrapper {
    Identity,
    Forward(usize),
}

fn value_wrapper(check: &Check, id: usize) -> Option<ValueWrapper> {
    let (signature, body) = transparent_body(check, id)?;
    if !signature.params.iter().all(|param| param.ty.is_copy()) || !signature.ret.is_copy() {
        return None;
    }
    match &body.kind {
        E::Local(0) if matches!(signature.params.as_slice(), [param] if param.ty == body.ty) => {
            Some(ValueWrapper::Identity)
        }
        E::Call(target, args, AllocationEffect::Free, types)
            if types.is_empty()
                && *target != id
                && args.len() == signature.params.len()
                && args.iter().zip(&signature.params).enumerate().all(
                    |(index, (argument, param))| {
                        argument.ty == param.ty
                            && matches!(argument.kind, E::Local(local) if local == index)
                    },
                ) =>
        {
            Some(ValueWrapper::Forward(*target))
        }
        _ => None,
    }
}

fn inline_value_wrapper(
    check: &Check,
    expr: &mut Expr,
    wrappers: &mut HashMap<usize, Option<ValueWrapper>>,
) {
    // Direct calls keep the original operands and their evaluation order.
    // Calls through a function value keep its independently emitted identity.
    for _ in 0..8 {
        let E::Call(target, args, AllocationEffect::Free, types) = &mut expr.kind else {
            return;
        };
        if !types.is_empty() {
            return;
        }
        match *wrappers
            .entry(*target)
            .or_insert_with(|| value_wrapper(check, *target))
        {
            Some(ValueWrapper::Identity) => {
                expr.kind = args.pop().expect("identity call has one operand").kind;
            }
            Some(ValueWrapper::Forward(next)) => *target = next,
            None => return,
        }
    }
}

fn forwarded_slot<'a>(
    check: &'a Check,
    mut callee: usize,
    operands: &[Expr],
    forwarders: &mut Forwarders<'a>,
) -> Option<(usize, Vec<Expr>)> {
    let mut actuals = None;
    // Bound recursive or unusually deep forwarding chains, retaining their
    // ordinary call if a directly reachable dispatch slot cannot be found.
    for _ in 0..8 {
        let (dispatch, args) = (*forwarders
            .entry(callee)
            .or_insert_with(|| forwarding_body(check, callee)))?;
        let previous = actuals.take().unwrap_or_else(|| operands.to_vec());
        let mut previous = previous.into_iter();
        let mut expanded = Vec::with_capacity(args.len());
        for arg in args {
            expanded.push(if matches!(arg.kind, E::Local(_)) {
                previous.next()?
            } else {
                arg.clone()
            });
        }
        match dispatch {
            Dispatch::TraitSlot(slot) => return Some((slot, expanded)),
            Dispatch::Forward(next) => {
                callee = next;
                actuals = Some(expanded);
            }
        }
    }
    None
}

fn concrete_witness<'a>(
    receiver: &'a Expr,
    known: Option<&'a HashMap<usize, Expr>>,
) -> Option<(Cow<'a, Expr>, &'a [usize])> {
    let packed = match &receiver.kind {
        E::Local(local) => known?.get(local)?,
        E::BorrowTraitOwner(owner) | E::BorrowTraitInline(owner) => {
            let E::Local(local) = owner.kind else {
                return None;
            };
            let (payload, methods) = match &known?.get(&local)?.kind {
                E::PackTraitOwner {
                    owner: source,
                    methods,
                } => (source.ty.boxed_payload()?, methods),
                E::PackTraitInline { value, methods } => (&value.ty, methods),
                _ => return None,
            };
            // Borrow the current owner at the original receiver evaluation
            // point. A previously saved descriptor can outlive this binding
            // after a move, so never reconstruct one from a former owner.
            let address = Expr {
                kind: E::TraitOwnerData(owner.clone()),
                ty: Type::Ptr {
                    mutable: false,
                    inner: Box::new(payload.clone()),
                },
                span: receiver.span,
            };
            return Some((Cow::Owned(address), methods));
        }
        _ => receiver,
    };
    match &packed.kind {
        E::PackTraitRef { reference, methods } => Some((Cow::Borrowed(reference), methods)),
        _ => None,
    }
}

fn devirtualize<'a>(
    check: &'a Check,
    expr: &mut Expr,
    known: Option<&HashMap<usize, Expr>>,
    forwarders: &mut Forwarders<'a>,
) -> Result<(), Diagnostic> {
    let Some((receiver, dispatch, args)) = dispatch_operands(expr) else {
        return Ok(());
    };
    let Some((reference, methods)) = concrete_witness(receiver, known) else {
        return Ok(());
    };
    let (slot, args) = match dispatch {
        Dispatch::TraitSlot(slot) => (slot, Cow::Borrowed(args)),
        Dispatch::Forward(callee) => {
            let Some((slot, args)) = forwarded_slot(check, callee, args, forwarders) else {
                return Ok(());
            };
            (slot, Cow::Owned(args))
        }
    };
    let validation = trait_call_method(&expr.ty, expr.span, receiver, slot, &args)
        .and_then(|_| validate_witness(check, &receiver.ty, &reference, methods, receiver.span));
    if let Err(error) = validation {
        // The local pass runs before dead blocks are removed. Leave rejected
        // candidates alone so only reachable native operations are validated.
        return if known.is_some() { Ok(()) } else { Err(error) };
    }
    let Some(&target) = methods.get(slot) else {
        return Err(unsupported(
            expr.span,
            "trait dispatch has no method at this slot",
        ));
    };
    let mut operands = Vec::with_capacity(args.len() + 1);
    operands.push(reference.into_owned());
    match args {
        Cow::Borrowed(args) => operands.extend_from_slice(args),
        Cow::Owned(args) => operands.extend(args),
    }
    expr.kind = E::Call(target, operands, AllocationEffect::Free, Vec::new());
    Ok(())
}

fn devirtualize_locals<'a>(
    check: &'a Check,
    function: &mut Function,
    forwarders: &mut Forwarders<'a>,
) -> Result<(), Diagnostic> {
    if !function
        .locals
        .iter()
        .any(|local| local.ty.contains_trait_handle())
    {
        return Ok(());
    }
    for block in &mut function.blocks {
        let mut known = HashMap::new();
        for instruction in &mut block.instructions {
            visit_instruction_roots(instruction, &mut |root| {
                walk_mut(root, &mut |expr| {
                    devirtualize(check, expr, Some(&known), forwarders)
                })
            })?;
            match &instruction.kind {
                I::Live(id, Some(pack)) if !function.locals[*id].mutable => {
                    match &pack.kind {
                        E::PackTraitRef { reference, .. }
                            if matches!(&reference.kind, E::Borrow { raw: false, mutable: false, place }
                            if matches!(place.kind, E::Local(_))) =>
                        {
                            // Taking the address again has no observable effect.
                            known.insert(*id, pack.clone());
                        }
                        E::PackTraitOwner { .. } | E::PackTraitInline { .. } => {
                            known.insert(*id, pack.clone());
                        }
                        E::Local(source)
                            if matches!(pack.ty, Type::TraitOwner(_) | Type::TraitInline(_)) =>
                        {
                            if let Some(pack) = known.remove(source) {
                                known.insert(*id, pack);
                            }
                        }
                        _ => {}
                    }
                }
                I::End(id) => {
                    known.remove(id);
                }
                _ => {}
            }
        }
        visit_terminator_roots(&mut block.end, &mut |root| {
            walk_mut(root, &mut |expr| {
                devirtualize(check, expr, Some(&known), forwarders)
            })
        })?;
    }
    Ok(())
}

fn instantiate(function: &mut Function, arguments: &[Type]) {
    let substitute = |ty: &Type| {
        generics::substitute(ty, &|id| arguments.get(id).cloned())
            .expect("verified type arguments cover all parameters")
    };
    for local in &mut function.locals {
        local.ty = substitute(&local.ty);
    }
    for local in &mut function.signature.params {
        local.ty = substitute(&local.ty);
    }
    function.signature.ret = substitute(&function.signature.ret);
    function.signature.type_params = 0;
    visit_roots(function, &mut |root| {
        walk_mut(root, &mut |expr| {
            expr.ty = substitute(&expr.ty);
            if let E::Call(_, _, _, types) = &mut expr.kind {
                for ty in types {
                    *ty = substitute(ty);
                }
            }
            Ok::<_, std::convert::Infallible>(())
        })
    })
    .unwrap();
}

pub(super) use crate::ir::runtime_children_mut as children_mut;

pub(super) fn walk_mut<T>(
    expr: &mut Expr,
    visit: &mut impl FnMut(&mut Expr) -> Result<(), T>,
) -> Result<(), T> {
    visit(expr)?;
    children_mut(expr, |child| walk_mut(child, visit))
}

pub(super) fn visit_roots<T>(
    function: &mut Function,
    visit: &mut impl FnMut(&mut Expr) -> Result<(), T>,
) -> Result<(), T> {
    for block in &mut function.blocks {
        visit_block_roots(block, visit)?;
    }
    Ok(())
}

pub(super) fn visit_block_roots<T>(
    block: &mut Block,
    visit: &mut impl FnMut(&mut Expr) -> Result<(), T>,
) -> Result<(), T> {
    for instruction in &mut block.instructions {
        visit_instruction_roots(instruction, visit)?;
    }
    visit_terminator_roots(&mut block.end, visit)
}

fn visit_instruction_roots<T>(
    instruction: &mut crate::ir::Instr,
    visit: &mut impl FnMut(&mut Expr) -> Result<(), T>,
) -> Result<(), T> {
    match &mut instruction.kind {
        I::Live(_, Some(value)) | I::Eval(value) | I::Destroy(value) | I::Trust(value, _) => {
            visit(value)?
        }
        I::Store { place, value, .. } => {
            visit(place)?;
            visit(value)?;
        }
        _ => {}
    }
    Ok(())
}

fn visit_terminator_roots<T>(
    terminator: &mut Terminator,
    visit: &mut impl FnMut(&mut Expr) -> Result<(), T>,
) -> Result<(), T> {
    match terminator {
        Terminator::Branch { condition, .. } | Terminator::Return(condition) => visit(condition)?,
        _ => {}
    }
    Ok(())
}

pub(super) fn reach(blocks: &[Block]) -> Vec<bool> {
    let mut seen = vec![false; blocks.len()];
    let mut pending = vec![0];
    while let Some(id) = pending.pop() {
        if std::mem::replace(&mut seen[id], true) {
            continue;
        }
        match &blocks[id].end {
            Terminator::Goto(next) => pending.push(*next),
            Terminator::Branch { condition, yes, no } => match condition.kind {
                E::Bool(true) => pending.push(*yes),
                E::Bool(false) => pending.push(*no),
                _ => pending.extend([*no, *yes]),
            },
            _ => {}
        }
    }
    seen
}
