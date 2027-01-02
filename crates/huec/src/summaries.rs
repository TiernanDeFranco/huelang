use std::{collections::{BTreeSet,VecDeque}, sync::Arc};

use serde::Serialize;

use crate::{
    diag::{Diagnostic, Related, Span},
    ir::{Effects, Function},
    verify::{ReachedCall, Report},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VerificationStatus {
    Declared,
    #[default]
    Verified,
    /// A reached unchecked operation prevents publication of guarantees.
    Unverified,
    Rejected,
    /// No selected provider can satisfy this definition on the current target.
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct FunctionSummary {
    pub status: VerificationStatus,
    pub allocation: crate::syntax::AllocationEffect,
    pub effects: Effects,
    pub assumes_allocation_success: bool,
    pub assumes_foreign_contracts: bool,
    pub assumes_local_trust: bool,
}

impl FunctionSummary {
    pub fn has_assumptions(self) -> bool {
        self.assumes_allocation_success
            || self.assumes_foreign_contracts
            || self.assumes_local_trust
    }

    pub fn independently_verified(self) -> bool {
        self.status == VerificationStatus::Verified && !self.has_assumptions()
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct HeapEffects {
    allocate: bool,
    resize: bool,
    deallocate: bool,
}

impl HeapEffects {
    fn include(&mut self, other: Self) -> bool {
        let before = *self;
        self.allocate |= other.allocate;
        self.resize |= other.resize;
        self.deallocate |= other.deallocate;
        *self != before
    }

    fn apply(self, effects: &mut Effects) {
        effects.may_allocate = self.allocate;
        effects.may_resize = self.resize;
        effects.may_deallocate = self.deallocate;
    }
}

#[derive(Clone, Copy, Default)]
struct Verdict {
    status: VerificationStatus,
    origin: Option<Span>,
    heap: HeapEffects,
    assumes_allocation_success: bool,
    assumes_foreign_contracts: bool,
    assumes_local_trust: bool,
}

impl Verdict {
    fn local(report: &Report, foreign: bool) -> Self {
        let mut verdict = if let Some(error) = report.diagnostics.first() {
            Self {
                status: VerificationStatus::Rejected,
                origin: Some(error.span),
                ..Self::default()
            }
        } else if !report.unchecked_bounds.is_empty() {
            Self {
                status: VerificationStatus::Unverified,
                ..Self::default()
            }
        } else if foreign {
            Self {
                status: VerificationStatus::Declared,
                ..Self::default()
            }
        } else {
            Self::default()
        };
        verdict.assumes_foreign_contracts = report.assumes_foreign_contracts;
        verdict.assumes_local_trust = !report.local_trust.is_empty();
        verdict.assumes_allocation_success = !report.allocation_assumptions.is_empty();
        verdict.heap = HeapEffects {
            allocate: report.allocation_origin.is_some() || report.reached_allocating_call,
            resize: report.reached_resize,
            deallocate: report.reached_deallocation,
        };
        verdict
    }

    fn include(&mut self, outcome: Self) -> bool {
        let heap_changed = self.heap.include(outcome.heap);
        let changed = heap_changed
            || outcome.status > self.status
            || (outcome.assumes_local_trust && !self.assumes_local_trust)
            || (outcome.assumes_allocation_success && !self.assumes_allocation_success)
            || (outcome.assumes_foreign_contracts && !self.assumes_foreign_contracts);
        if outcome.status > self.status {
            self.status = outcome.status;
            self.origin = outcome.origin;
        }
        self.assumes_allocation_success |= outcome.assumes_allocation_success;
        self.assumes_foreign_contracts |= outcome.assumes_foreign_contracts;
        self.assumes_local_trust |= outcome.assumes_local_trust;
        changed
    }
}

#[derive(Default)]
pub(crate) struct Summaries {
    pub completed: Vec<Option<FunctionSummary>>,
    origins: Vec<Option<Span>>,
}

impl Summaries {
    pub fn new(count: usize) -> Self {
        Self {
            completed: vec![None; count],
            origins: vec![None; count],
        }
    }

    // The initial empty projection contract deliberately admits only
    // ordinary Copy computation, including ordinary independently checked
    // Copy-generic helpers. No hypothetical unmaterialized witness is used.
    fn empty_memory_closure(&self,root:usize,functions:&[Arc<Function>])->bool {
        let mut active=BTreeSet::new();
        let mut done=BTreeSet::new();
        let mut work=vec![(root,false)];
        while let Some((id,exit))=work.pop() {
            if exit {
                active.remove(&id);
                done.insert(id);
                continue;
            }
            if done.contains(&id){continue;}
            if !active.insert(id){return false;}
            let Some(function)=functions.get(id)else{return false;};
            let signature=&function.signature;
            if signature.foreign.is_some()||signature.ffi.is_some()
                || signature.allocation!=crate::syntax::AllocationEffect::Free
                || signature.body_allocation!=crate::syntax::AllocationEffect::Free
                || function.has_staging||!function.address_taken.is_empty()
                || function.effects!=Effects::default()
                || !signature.params.iter().chain(&function.locals)
                    .all(|local|crate::generics::supported_argument(&local.ty))
                || !crate::generics::supported_argument(&signature.ret)
                || id!=root&&!self.completed.get(id).and_then(|s|*s)
                    .is_some_and(|summary|summary.independently_verified()&&summary.effects==Effects::default())
            {return false;}
            work.push((id,true));
            work.extend(function.callees.iter().rev().map(|&callee|(callee,false)));
        }
        true
    }

    /// Propagate actual reached call outcomes inside the SCC, with outgoing
    /// edges already resolved by the scheduler.
    pub fn complete_group(
        &mut self,
        members: &[usize],
        functions: &[Arc<Function>],
        reports: &mut [Option<Arc<Report>>],
    ) {
        let mut verdicts = Vec::with_capacity(members.len());
        let mut callers = vec![Vec::new(); members.len()];
        let mut effects = Effects::default();
        for (member, &id) in members.iter().enumerate() {
            let function = &functions[id];
            let report = reports[id].as_ref().expect("group member checked");
            let mut verdict = Verdict::local(report, function.signature.foreign.is_some());
            if function.signature.foreign.is_some() {
                verdict.heap.allocate =
                    function.signature.allocation == crate::syntax::AllocationEffect::MayAllocate;
            }
            effects.include(function.effects);
            for &callee in &function.callees {
                if let Some(summary) = self.completed[callee] {
                    effects.include(summary.effects);
                }
            }
            for call in &report.reached_calls {
                if let Some(callee) = self.verdict(call.callee) {
                    verdict.include(callee);
                } else {
                    let index = members
                        .binary_search(&call.callee)
                        .expect("internal call target");
                    callers[index].push(member);
                }
            }
            if function.signature.trait_memory_contract==crate::ir::TraitMemoryContract::Matched {
                // A declaration is an obligation even if nobody calls this
                // materialized method. Reject before publishing its verdict.
                let certified=members.len()==1&&!function.callees.contains(&id)
                    && function.trait_contract.is_some() && function.signature.empty_trait_memory_shape()
                    && verdict.status==VerificationStatus::Verified
                    && !verdict.assumes_allocation_success&&!verdict.assumes_foreign_contracts&&!verdict.assumes_local_trust
                    && verdict.heap==HeapEffects::default()
                    && report.diagnostics.is_empty()&&report.unchecked_bounds.is_empty()
                    && report.trusted_c.is_empty()&&report.static_effects.is_empty()
                    && report.read_footprint.is_empty()&&report.write_footprint==Default::default()
                    && report.text_return.is_none()&&report.slice_return.is_none()
                    && function.signature.permission_frame.as_ref().is_some_and(|frame|
                        report.proven_sites.iter().any(|site|site.code=="HUE-M097"&&site.span==frame.span))
                    && self.empty_memory_closure(id,functions);
                if !certified {
                    let span=function.signature.permission_frame.as_ref().map_or(function.signature.declaration,|frame|frame.span);
                    if report.diagnostics.is_empty() {
                        let mut error=Diagnostic::error("HUE-M097","An empty trait memory effect contract requires a completed independent nonrecursive Copy projection proof",span);
                        error.status=Some("UNPROVEN".into());
                        error.help.push("Use ordinary Copy computation and independently verified helpers; external, unknown, trusted, recursive or pointer-bearing effects cannot satisfy this contract.".into());
                        Arc::make_mut(reports[id].as_mut().expect("group report")).diagnostics.push(error);
                    }
                    verdict.status=VerificationStatus::Rejected;
                    verdict.origin=Some(span);
                }
            }
            verdicts.push(verdict);
        }

        let mut changed: VecDeque<_> = verdicts
            .iter()
            .enumerate()
            .filter_map(|(id, verdict)| {
                (verdict.status != VerificationStatus::Verified
                    || verdict.assumes_allocation_success
                    || verdict.assumes_foreign_contracts
                    || verdict.assumes_local_trust
                    || verdict.heap != HeapEffects::default())
                .then_some(id)
            })
            .collect();
        while let Some(member) = changed.pop_front() {
            let callee = verdicts[member];
            for &caller in &callers[member] {
                if verdicts[caller].include(callee) {
                    changed.push_back(caller);
                }
            }
        }

        for (&id, verdict) in members.iter().zip(verdicts) {
            let mut effects = effects;
            verdict.heap.apply(&mut effects);
            self.completed[id] = Some(FunctionSummary {
                status: verdict.status,
                allocation: functions[id].signature.allocation,
                effects,
                assumes_allocation_success: verdict.assumes_allocation_success,
                assumes_foreign_contracts: verdict.assumes_foreign_contracts,
                assumes_local_trust: verdict.assumes_local_trust,
            });
            self.origins[id] = verdict.origin;
        }

        for &id in members {
            let report = reports[id].as_mut().expect("group member checked");
            let diagnostics: Vec<_> = report
                .reached_calls
                .iter()
                .filter_map(|call| {
                    let callee = self.verdict(call.callee).expect("callee group completed");
                    call_diagnostic(call, &functions[call.callee], callee)
                })
                .collect();
            if !diagnostics.is_empty() {
                Arc::make_mut(report).diagnostics.extend(diagnostics);
            }
        }
    }

    fn verdict(&self, id: usize) -> Option<Verdict> {
        let summary = self.completed[id]?;
        Some(Verdict {
            status: summary.status,
            origin: self.origins[id],
            heap: HeapEffects {
                allocate: summary.effects.may_allocate,
                resize: summary.effects.may_resize,
                deallocate: summary.effects.may_deallocate,
            },
            assumes_allocation_success: summary.assumes_allocation_success,
            assumes_foreign_contracts: summary.assumes_foreign_contracts,
            assumes_local_trust: summary.assumes_local_trust,
        })
    }
}

fn call_diagnostic(call: &ReachedCall, callee: &Function, verdict: Verdict) -> Option<Diagnostic> {
    if verdict.status != VerificationStatus::Rejected {
        return None;
    }
    let mut diagnostic =
        Diagnostic::error("HUE-M012", "Call depends on a rejected callee", call.span);
    diagnostic.status = Some("UNPROVEN".into());
    diagnostic
        .known
        .push(format!("Call to '{}'", callee.signature.name));
    diagnostic
        .required
        .push("A callee verified under preconditions this call proves".into());
    diagnostic
        .reason
        .push("Verification failed in the callee or a reachable function it calls.".into());
    diagnostic
        .help
        .push("Resolve the related verification error in the callee.".into());
    diagnostic.related.push(Related {
        span: verdict.origin.expect("rejected summary has an origin"),
        message: "Original verification error".into(),
    });
    Some(diagnostic)
}
