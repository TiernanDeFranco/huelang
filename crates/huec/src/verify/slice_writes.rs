//! A checked bound on every write through an entry slice. A return-value
//! comparison cannot establish this stronger property after a restored store.
use super::*;
use crate::ir::ExprKind as E;

pub(super) struct Limit {
    parameter: usize,
    indices: Vec<Number>,
    span: Span,
    required: String,
}

impl Checker<'_> {
    pub(super) fn install_write_limits(&mut self, state: &State, sig: &Signature) -> Checked<()> {
        for clause in &sig.ensures {
            let E::MemoryPredicate(MemoryPredicate::WritesOnly, args) = &clause.kind else {
                continue;
            };
            let E::Local(parameter) = args[0].kind else {
                unreachable!("typed entry slice")
            };
            let Some(Value::Pointer(view)) = peek_value(state, &args[0]) else {
                self.unsupported(state, clause.span, "WritesOnly needs a direct entry slice.");
                return Err(());
            };
            let Some(length) = view.place.array_len(state) else {
                self.unsupported(state, clause.span, "The entry slice extent must be known.");
                return Err(());
            };
            let storage = &state.roots[view.place.root];
            if storage.initialization != prefix::Initialization::Ordinary
                || storage.entry_parameter.map(|id| id.get() - 1) != Some(parameter)
                || !view.place.selectors.is_empty()
                || view.place.window.is_some()
            {
                self.unsupported(
                    state,
                    clause.span,
                    "WritesOnly needs an initialized entry slice with its own backing.",
                );
                return Err(());
            }
            let required = expression_name(clause, self.locals);
            let mut indices = Vec::new();
            for arg in &args[1..] {
                let Some(index) = peek_number(state, arg) else {
                    self.unsupported(
                        state,
                        arg.span,
                        "The entry index must have a known integer model.",
                    );
                    return Err(());
                };
                // Entry coordinates outlive CFG compaction. Never retain an
                // index that names a temporary root in the proof state.
                if !matches!(index.symbol, Some(Symbol::Parameter(_)) | None)
                    || index.symbol.is_none() && index.singleton().is_none()
                {
                    self.unsupported(
                        state,
                        arg.span,
                        "WritesOnly requires a literal or an entry parameter.",
                    );
                    return Err(());
                }
                if index.min < 0 || !state.strictly_less(&index, &length) {
                    self.fail(
                        state,
                        "HUE-M001",
                        arg.span,
                        "Write index is not proven in bounds at entry",
                        state.less_or_equal(&length, &index),
                        describe_number(&expression_name(arg, self.locals), &index),
                        &format!(
                            "{} < {}.len()",
                            expression_name(arg, self.locals),
                            expression_name(&args[0], self.locals)
                        ),
                        "Every permitted position must be within the entry view.",
                        "Require an in-bounds index before declaring the write limit.",
                        vec![Related {
                            span: clause.span,
                            message: required.clone(),
                        }],
                    );
                    return Err(());
                }
                self.prove("HUE-M001", arg.span);
                indices.push(index);
            }
            self.write_limits.push(Limit {
                parameter,
                indices,
                span: clause.span,
                required,
            });
        }
        Ok(())
    }

    pub(super) fn check_slice_write(
        &mut self,
        state: &State,
        place: Option<&Place>,
        backing_index: Option<&Number>,
        at: Span,
        callee: Option<Span>,
    ) -> Checked<()> {
        if self.write_limits.is_empty() {
            return Ok(());
        }
        let target = place.and_then(|p| state.roots[p.root].entry_parameter.map(|id| id.get() - 1));
        if let Some(p) = place
            && target.is_none()
            && !state.roots[p.root].may_alias_external
            && state.statics.definition(p.root).is_none()
        {
            return Ok(());
        }
        for limit in &self.write_limits {
            if let Some(other) = target
                && other != limit.parameter
                && state.disjoint_entry_views.iter().flatten().any(|&(a, b)| {
                    (a == limit.parameter && b == other) || (b == limit.parameter && a == other)
                })
            {
                continue;
            }
            // A scalar/field store through an alias can still identify its
            // containing element by the first exact projection. The explicit
            // index is usable only when this projection is the indexed cell.
            let index = place
                .filter(|_| target == Some(limit.parameter))
                .and_then(|p| {
                    if p.selectors.len() == 1
                        && let Some(index) = backing_index
                    {
                        return Some(index.clone());
                    }
                    Some(Number::exact(p.selectors.first()?.exact()? as i128))
                });
            let agrees = |index: &Number, expected: &Number| {
                compare_numbers(
                    state,
                    BinOp::Eq,
                    state.narrowed(index),
                    state.narrowed(expected),
                )
                .flatten()
            };
            if let Some(index) = &index
                && limit
                    .indices
                    .iter()
                    .any(|expected| agrees(index, expected) == Some(true))
            {
                continue;
            }
            let contradicted = index.as_ref().is_some_and(|i| {
                limit
                    .indices
                    .iter()
                    .all(|expected| agrees(i, expected) == Some(false))
            });
            let known = index.as_ref().map_or_else(
                || "the write has no proven index within this entry slice".into(),
                |i| describe_number("written backing index", i),
            );
            let mut related = vec![Related {
                span: limit.span,
                message: "Write limit declared here".into(),
            }];
            if let Some(span) = callee {
                related.push(Related {
                    span,
                    message: "The called function can write through this argument".into(),
                });
            }
            self.fail(state, "HUE-M009", at, "Write is not proven within the declared slice positions",
                contradicted, known, &limit.required.clone(),
                "Every store must target a listed entry index, including temporary writes and writes through aliases.",
                "Check the backing index and slice offset. For a helper, prove the same restriction in its own contract.",
                related);
            return Err(());
        }
        Ok(())
    }

    pub(super) fn checked_write_limit(&self, span: Span) -> bool {
        self.write_limits.iter().any(|limit| limit.span == span)
    }
}

// Instantiate using evaluated argument values, before any call effects. A
// missing coordinate discards the entire refinement, never just one index.
pub(super) fn capture(
    state: &State,
    clause: &Expr,
    arguments: &[Value],
) -> Option<(usize, Vec<Number>)> {
    let E::MemoryPredicate(MemoryPredicate::WritesOnly, args) = &clause.kind else {
        return None;
    };
    let E::Local(parameter) = args[0].kind else {
        return None;
    };
    let Value::Pointer(view) = arguments.get(parameter)? else {
        return None;
    };
    let len = view.place.array_len(state)?;
    let mut cells = Vec::new();
    for index in &args[1..] {
        let relative = match index.kind {
            E::Local(id) => {
                let Value::Int(number) = arguments.get(id)? else {
                    return None;
                };
                state.narrowed(number).clone()
            }
            E::Int(n) => Number::exact(i128::try_from(n).ok()?),
            _ => return None,
        };
        if relative.min < 0 || relative.min >= len.max {
            return None;
        }
        // The verified declaration checks the index against this view at
        // entry. A broad caller interval may still include impossible cells.
        let relative = Number {
            max: relative.max.min(len.max - 1),
            ..relative
        };
        let absolute = match &view.place.window {
            Some(window) => add_offsets(state.narrowed(&window.start), &relative),
            None => relative,
        };
        cells.push(absolute);
    }
    Some((parameter, cells))
}
