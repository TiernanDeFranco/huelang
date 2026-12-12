use crate::{
    Check, VerificationStatus,
    diag::Span,
    ir::{Function, Terminator},
};

use super::{expression_has_no_calls, is_read_only};

/// The same edge was selected by every abstract state at this terminator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ProvenBranch {
    pub block: usize,
    pub span: Span,
    pub taken: bool,
    /// The rejected edge's target may be reached from another predecessor.
    pub untaken_target: usize,
    /// The condition is a checked observation without calls, moves or writes.
    pub condition_is_pure: bool,
    pub states: usize,
}

impl ProvenBranch {
    pub(crate) fn from_block(
        function: &Function,
        block: usize,
        taken: bool,
        states: usize,
    ) -> Option<Self> {
        let Terminator::Branch { condition, yes, no } = &function.blocks.get(block)?.end else {
            return None;
        };
        if states == 0 || yes == no {
            return None;
        }
        Some(Self {
            block,
            span: condition.span,
            taken,
            untaken_target: if taken { *no } else { *yes },
            condition_is_pure: is_read_only(condition) && expression_has_no_calls(condition),
            states,
        })
    }
}

impl Check {
    /// Branches proved without an external premise or failed analysis.
    /// Use the completed summary to exclude transitive assumptions.
    pub fn proven_branches(&self, function: usize) -> &[ProvenBranch] {
        if self.summaries.get(function).is_some_and(|summary| {
            summary.status == VerificationStatus::Verified
                && !summary.assumes_allocation_success
                && !summary.assumes_foreign_contracts
        }) && let Some(report) = self.reports.get(function)
        {
            &report.proven_branches
        } else {
            &[]
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Observation {
    seen: u8,
    states: u16,
}

impl Observation {
    pub(super) fn observe(&mut self, value: Option<bool>) {
        self.seen |= match value {
            Some(false) => 1,
            Some(true) => 2,
            None => 3,
        };
        self.states += 1;
    }

    pub(super) fn finish(self, function: &Function, block: usize) -> Option<ProvenBranch> {
        let taken = match self.seen {
            1 => false,
            2 => true,
            _ => return None,
        };
        ProvenBranch::from_block(function, block, taken, usize::from(self.states))
    }
}
