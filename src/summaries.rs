use std::{collections::VecDeque, sync::Arc};

use serde::Serialize;

use crate::{
    diag::{Diagnostic, Related, Span},
    ir::{Effects, Function},
    verify::{ReachedCall, Report},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VerificationStatus {
    #[default]
    Verified,
    Conditional,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct FunctionSummary {
    pub status: VerificationStatus,
    pub effects: Effects,
}

#[derive(Clone, Copy, Default)]
struct Verdict {
    status: VerificationStatus,
    origin: Option<Span>,
}

impl Verdict {
    fn local(report: &Report, strict_trait: bool) -> Self {
        if let Some(error) = report.diagnostics.first() {
            Self {
                status: VerificationStatus::Rejected,
                origin: Some(error.span),
            }
        } else if let Some(waiver) = report.waived.first() {
            Self {
                status: if strict_trait {
                    VerificationStatus::Rejected
                } else {
                    VerificationStatus::Conditional
                },
                origin: Some(waiver.span),
            }
        } else {
            Self::default()
        }
    }

    fn include(&mut self, callee: Self, accepts_waiver: bool) -> bool {
        let mut outcome = callee;
        if outcome.status == VerificationStatus::Conditional && !accepts_waiver {
            outcome.status = VerificationStatus::Rejected;
        }
        if outcome.status > self.status {
            *self = outcome;
            return true;
        }
        false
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
            let strict_trait = safe_trait_contract(function).is_some();
            let mut verdict = Verdict::local(report, strict_trait);
            effects.include(function.effects);
            for &callee in &function.callees {
                if let Some(summary) = self.completed[callee] {
                    effects.include(summary.effects);
                }
            }
            for call in &report.reached_calls {
                let unsafe_call = inside_unsafe(function, call.span) && !strict_trait;
                if let Some(callee) = self.verdict(call.callee) {
                    verdict.include(callee, unsafe_call);
                } else {
                    let index = members
                        .binary_search(&call.callee)
                        .expect("internal call target");
                    callers[index].push((member, unsafe_call));
                }
            }
            verdicts.push(verdict);
        }

        let mut changed: VecDeque<_> = verdicts
            .iter()
            .enumerate()
            .filter_map(|(id, verdict)| {
                (verdict.status != VerificationStatus::Verified).then_some(id)
            })
            .collect();
        while let Some(member) = changed.pop_front() {
            let callee = verdicts[member];
            for &(caller, unsafe_call) in &callers[member] {
                if verdicts[caller].include(callee, unsafe_call) {
                    changed.push_back(caller);
                }
            }
        }

        for (&id, verdict) in members.iter().zip(verdicts) {
            self.completed[id] = Some(FunctionSummary {
                status: verdict.status,
                effects,
            });
            self.origins[id] = verdict.origin;
        }

        for &id in members {
            let report = reports[id].as_mut().expect("group member checked");
            let trait_contract = safe_trait_contract(&functions[id]);
            let mut diagnostics: Vec<_> = report
                .reached_calls
                .iter()
                .filter_map(|call| {
                    let callee = self.verdict(call.callee).expect("callee group completed");
                    let unsafe_call = inside_unsafe(&functions[id], call.span);
                    if let Some(declaration) = trait_contract
                        && unsafe_call
                        && callee.status == VerificationStatus::Conditional
                    {
                        return Some((
                            trait_waiver(declaration, call.span, callee.origin.unwrap()),
                            false,
                        ));
                    }
                    call_diagnostic(call, &functions[call.callee], callee, unsafe_call)
                })
                .collect();
            if let Some(declaration) = trait_contract
                && let Some(waiver) = report.waived.first()
            {
                diagnostics.push((trait_waiver(declaration, waiver.span, waiver.span), false));
            }
            if !diagnostics.is_empty() {
                let report = Arc::make_mut(report);
                for (diagnostic, waived) in diagnostics {
                    if waived {
                        report.waived.push(diagnostic);
                    } else {
                        report.diagnostics.push(diagnostic);
                    }
                }
            }
        }
    }

    fn verdict(&self, id: usize) -> Option<Verdict> {
        let summary = self.completed[id]?;
        Some(Verdict {
            status: summary.status,
            origin: self.origins[id],
        })
    }
}

fn inside_unsafe(function: &Function, span: Span) -> bool {
    function.unsafe_spans.iter().any(|region| {
        region.file == span.file && region.start <= span.start && span.end <= region.end
    })
}

fn call_diagnostic(
    call: &ReachedCall,
    callee: &Function,
    verdict: Verdict,
    unsafe_call: bool,
) -> Option<(Diagnostic, bool)> {
    use VerificationStatus as Status;
    let (code, message, reason, remedy, history, waived) = match verdict.status {
        Status::Verified => return None,
        Status::Conditional => (
            "HUE-M011",
            if unsafe_call {
                "Call inherits an unsafe proof assumption"
            } else {
                "Safe call depends on an unverified callee"
            },
            "An obligation in the callee or a reachable function it calls still depends on an unsafe waiver.",
            "Express the missing condition as a requires clause and prove it at each call site.",
            "Original unresolved obligation",
            unsafe_call,
        ),
        Status::Rejected => (
            "HUE-M012",
            "Call depends on a rejected callee",
            "Verification failed in the callee or a reachable function it calls.",
            "Resolve the related verification error in the callee.",
            "Original verification error",
            false,
        ),
    };
    let mut diagnostic = Diagnostic::error(code, message, call.span);
    diagnostic.status = Some("UNPROVEN".into());
    diagnostic
        .known
        .push(format!("Call to '{}'", callee.signature.name));
    diagnostic
        .required
        .push("A callee verified under preconditions this call proves".into());
    diagnostic.reason.push(reason.into());
    diagnostic.help.push(remedy.into());
    diagnostic.related.push(Related {
        span: verdict.origin.expect("non-verified summary has an origin"),
        message: history.into(),
    });
    Some((diagnostic, waived))
}

fn safe_trait_contract(function: &Function) -> Option<Span> {
    if function.signature.unsafe_fn {
        None
    } else {
        function.trait_contract
    }
}

fn trait_waiver(declaration: Span, span: Span, origin: Span) -> Diagnostic {
    let mut diagnostic = Diagnostic::error(
        "HUE-M015",
        "Safe trait implementation has an unresolved proof obligation",
        span,
    );
    diagnostic.status = Some("UNPROVEN".into());
    diagnostic
        .required
        .push("A verified implementation of the safe trait contract".into());
    diagnostic.reason.push("An unsafe waiver would add a condition that callers of the trait did not agree to establish.".into());
    diagnostic.help.push("Prove the obligation using the inherited contract or handle the failing case in the method.".into());
    diagnostic.related.push(Related {
        span: declaration,
        message: "Trait method declared here".into(),
    });
    if origin != span {
        diagnostic.related.push(Related {
            span: origin,
            message: "Underlying unsafe waiver".into(),
        });
    }
    diagnostic
}
