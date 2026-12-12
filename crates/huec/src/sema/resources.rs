use crate::{
    diag::{Diagnostic, Related, Span},
    ir::{Expr, ExprKind, IterationBound, Local, Type},
    syntax::{AllocationEffect, BinOp, CostClause, ExprKind as AstExpr},
};

use super::Lower;

pub(super) struct IterationCost {
    span: Span,
    limit: u64,
    upper_bound: u128,
    largest_loop: Option<(u64, Span)>,
    unsupported: Option<(Span, &'static str)>,
}

impl IterationCost {
    pub(super) fn start(
        clause: &CostClause,
        params: &[Local],
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Option<Self> {
        let limit = match &clause.condition.kind {
            AstExpr::Binary(BinOp::Le, count, bound) if matches!(&count.kind, AstExpr::Path(path) if path.as_slice() == ["Iterations"]) => {
                match &bound.kind {
                    AstExpr::Int(value) => u64::try_from(*value).ok(),
                    AstExpr::Method(array, method, args, AllocationEffect::Free)
                        if method == "len" && args.is_empty() =>
                    {
                        match &array.kind {
                            AstExpr::Path(path) if path.len() == 1 => params
                                .iter()
                                .find(|param| param.name == path[0])
                                .and_then(|param| fixed_length(&param.ty)),
                            _ => None,
                        }
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        let Some(limit) = limit else {
            let mut diagnostic = Diagnostic::error(
                "HUE-K001",
                "Unsupported iteration cost clause",
                clause.condition.span,
            );
            diagnostic.status = Some("UNPROVEN".into());
            diagnostic.required.push(
                "Iterations <= a nonnegative u64 literal or the length of a fixed array parameter"
                    .into(),
            );
            diagnostic.help.push(
                "Use cost: [Iterations <= 16], or write a fixed array parameter's .len().".into(),
            );
            diagnostics.push(diagnostic);
            return None;
        };
        Some(Self {
            span: clause.span,
            limit,
            upper_bound: 0,
            largest_loop: None,
            unsupported: None,
        })
    }

    pub(super) fn verify(self, diagnostics: &mut Vec<Diagnostic>) -> Option<IterationBound> {
        if let Some((span, reason)) = self.unsupported {
            let mut diagnostic = Diagnostic::error(
                "HUE-K001",
                "Cannot establish a direct iteration count for this loop",
                span,
            );
            diagnostic.status = Some("UNPROVEN".into());
            diagnostic.reason.push(reason.into());
            diagnostic.related.push(Related {
                span: self.span,
                message: "Iteration limit declared here".into(),
            });
            diagnostic.help.push(
                "Use a non-nested for loop over a fixed array or a range with static endpoints."
                    .into(),
            );
            diagnostics.push(diagnostic);
            return None;
        }
        if self.upper_bound > u128::from(self.limit) {
            let mut diagnostic = Diagnostic::error(
                "HUE-K002",
                "Iteration cost bound cannot be proven",
                self.span,
            );
            diagnostic.status = Some("UNPROVEN".into());
            diagnostic.known.push(format!(
                "Structural upper bound: {} iterations",
                self.upper_bound
            ));
            diagnostic
                .required
                .push(format!("Iterations <= {}", self.limit));
            diagnostic.reason.push(
                "The analysis counts every direct loop conservatively, including loops that might exit early.".into(),
            );
            if let Some((count, span)) = self.largest_loop {
                diagnostic.related.push(Related {
                    span,
                    message: format!("This loop contributes up to {count} iterations"),
                });
            }
            diagnostic.help.push(
                "Reduce the statically bounded loop work or declare a limit that covers it.".into(),
            );
            diagnostics.push(diagnostic);
            return None;
        }
        Some(IterationBound {
            span: self.span,
            limit: self.limit,
            upper_bound: u64::try_from(self.upper_bound).expect("proved u64 upper bound"),
        })
    }
}

impl Lower<'_> {
    pub(super) fn record_iterations(&mut self, span: Span, bound: impl FnOnce() -> Option<u64>) {
        let Some(cost) = &mut self.iteration_cost else {
            return;
        };
        if cost.unsupported.is_some() {
            return;
        }
        if !self.loops.is_empty() {
            cost.unsupported = Some((span, "Nested loop cost is outside the supported model."));
            return;
        }
        let Some(bound) = bound() else {
            cost.unsupported = Some((span, "This loop has no supported fixed iteration count."));
            return;
        };
        cost.upper_bound += u128::from(bound);
        if cost.largest_loop.is_none_or(|(largest, _)| bound > largest) {
            cost.largest_loop = Some((bound, span));
        }
    }
}

pub(super) fn static_endpoint(expr: &Expr) -> Option<u64> {
    match &expr.kind {
        ExprKind::Int(value) => u64::try_from(*value).ok(),
        ExprKind::Len(array) => fixed_length(&array.ty),
        _ => None,
    }
}

pub(super) fn fixed_length(ty: &Type) -> Option<u64> {
    let ty = match ty {
        Type::Ptr { inner, .. } => inner,
        ty => ty,
    };
    match ty {
        Type::Inline(_, count) => u64::try_from(*count).ok(),
        _ => None,
    }
}
