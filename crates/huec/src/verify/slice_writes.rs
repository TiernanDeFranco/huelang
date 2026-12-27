//! A checked bound on every write through an entry slice. A return-value
//! comparison cannot establish this stronger property after a restored store.
use super::*;
use crate::ir::ExprKind as E;

pub(super) struct Limit {
    parameter: usize,
    fields: Vec<usize>,
    indices: Vec<Position>,
    span: Span,
    required: String,
}

enum Position {
    Entry(Number),
    // Resolve the original field in the compacted entry snapshot table.
    RowField(Box<Expr>),
    // The snapshot may move during state compaction. Look it up in
    // the current proof state rather than retaining a stale root ID.
    Frontier(Vec<usize>),
}

impl Position {
    fn number<'a>(&'a self, state: &'a State, owner: usize) -> Option<&'a Number> {
        match self {
            Self::Entry(n) => Some(n),
            Self::RowField(expr) => match peek_value(state, expr)? {
                Value::Int(n) => Some(n),
                _ => None,
            },
            Self::Frontier(fields) => match ghost::peek_old(state, owner, true, fields, None)? {
                Value::Int(n) => Some(n),
                _ => None,
            },
        }
    }
}

impl Checker<'_> {
    pub(super) fn install_write_limits(&mut self, state: &State, sig: &Signature) -> Checked<()> {
        for clause in &sig.ensures {
            let E::MemoryPredicate(MemoryPredicate::WritesOnly, args) = &clause.kind else {
                continue;
            };
            let Some((reference, prefix)) = element_copies::backing(&args[0]) else {
                unreachable!("typed entry storage")
            };
            let E::Local(parameter) = reference.kind else {
                unreachable!("typed parameter")
            };
            let Some(Value::Pointer(view)) = peek_value(state, reference) else {
                self.unsupported(state, clause.span, "WritesOnly needs direct entry storage.");
                return Err(());
            };
            let Some(length) = element_copies::view_place(state, view, prefix)
                .and_then(|place| place.array_len(state))
            else {
                self.unsupported(
                    state,
                    clause.span,
                    "The initialized entry extent must be known.",
                );
                return Err(());
            };
            let storage = &state.roots[view.place.root];
            if (prefix.is_none() && storage.initialization != prefix::Initialization::Ordinary)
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
            let bound = if let Some(p) = prefix {
                frames::describe(
                    &crate::ir::WritePath {
                        parameter,
                        projections: p.fields(p.prefix.len),
                    },
                    self.locals,
                )
            } else {
                format!("{}.len()", expression_name(&args[0], self.locals))
            };
            let mut indices = Vec::new();
            for arg in &args[1..] {
                if let Some(p) = prefix
                    && arg.entry_frontier(parameter, prefix)
                {
                    let capacity = Number::exact(p.prefix.capacity as i128);
                    if !state.strictly_less(&length, &capacity) {
                        self.fail(
                            state,
                            "HUE-M001",
                            arg.span,
                            "The entry length must identify a physical slot",
                            state.less_or_equal(&capacity, &length),
                            describe_number(&bound, &length),
                            &format!("{bound} < {}", p.prefix.capacity),
                            "A full prefix has no next slot.",
                            "Require spare capacity before declaring an append position.",
                            vec![Related {
                                span: clause.span,
                                message: required.clone(),
                            }],
                        );
                        return Err(());
                    }
                    self.prove("HUE-M001", arg.span);
                    indices.push(Position::Frontier(p.fields(p.prefix.len)));
                    continue;
                }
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
                let from_row =
                    matches!(&arg.kind, E::Old {element: Some(_), fields, ..} if fields.len()==1);
                if !from_row
                    && (!matches!(index.symbol, Some(Symbol::Parameter(_)) | None)
                        || index.symbol.is_none() && index.singleton().is_none())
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
                        if prefix.is_some() {
                            "HUE-M002"
                        } else {
                            "HUE-M001"
                        },
                        arg.span,
                        "Write index is not proven inside the initialized entry extent",
                        state.less_or_equal(&length, &index),
                        describe_number(&expression_name(arg, self.locals), &index),
                        &format!("{} < {bound}", expression_name(arg, self.locals)),
                        "Every permitted position must be within the entry view.",
                        "Require an in-bounds index before declaring the write limit.",
                        vec![Related {
                            span: clause.span,
                            message: required.clone(),
                        }],
                    );
                    return Err(());
                }
                self.prove(
                    if prefix.is_some() {
                        "HUE-M002"
                    } else {
                        "HUE-M001"
                    },
                    arg.span,
                );
                indices.push(if from_row {
                    Position::RowField(Box::new(arg.clone()))
                } else {
                    Position::Entry(index)
                });
            }
            self.write_limits.push(Limit {
                parameter,
                fields: prefix.map(|p| p.fields(p.prefix.data)).unwrap_or_default(),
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
            // A sibling metadata write has its own invariant obligations.
            // Unknown or whole-record writes may overlap the array.
            if target == Some(limit.parameter)
                && place.is_some_and(|p| {
                    p.selectors
                        .iter()
                        .zip(&limit.fields)
                        .any(|(s, expected)| s.exact().is_some_and(|field| field != *expected))
                })
            {
                continue;
            }
            // Retain the outer coordinate for nested field/element stores.
            let index = place
                .filter(|_| target == Some(limit.parameter))
                .and_then(|p| {
                    if !p
                        .selectors
                        .iter()
                        .zip(&limit.fields)
                        .all(|(s, expected)| s.exact() == Some(*expected))
                    {
                        return None;
                    }
                    let path = p.selectors.get(limit.fields.len()..)?;
                    if path.len() == 1
                        && let Some(index) = backing_index
                    {
                        return Some(index.clone());
                    }
                    Some(Number::exact(path.first()?.exact()? as i128))
                });
            let agrees = |index: &Number, position: &Position| {
                let expected = position.number(state, limit.parameter)?;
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

pub(super) struct Captured {
    parameter: usize,
    fields: Vec<usize>,
    pub(super) indices: Vec<Number>,
}

impl Captured {
    pub(super) fn covers(&self, path: &crate::ir::WritePath) -> bool {
        self.parameter == path.parameter && path.projections == self.fields
    }
}

// Instantiate using evaluated argument values, before any call effects. A
// missing coordinate discards the entire refinement, never just one index.
pub(super) fn capture(state: &State, clause: &Expr, visible: usize) -> Option<Captured> {
    let E::MemoryPredicate(MemoryPredicate::WritesOnly, args) = &clause.kind else {
        return None;
    };
    let (reference, prefix) = element_copies::backing(&args[0])?;
    let E::Local(parameter) = reference.kind else {
        return None;
    };
    let Value::Pointer(view) = peek_value(state, reference)? else {
        return None;
    };
    let place = element_copies::view_place(state, view, prefix)?;
    let len = place.array_len(state)?;
    let mut cells = Vec::new();
    for index in &args[1..] {
        if let Some(p) = prefix
            && index.entry_frontier(parameter, prefix)
        {
            if !state.strictly_less(&len, &Number::exact(p.prefix.capacity as i128)) {
                return None;
            }
            cells.push(len.clone());
            continue;
        }
        let mut relative = peek_number(state, index)?;
        if relative
            .symbol
            .as_ref()
            .is_some_and(|s| !symbol_is_visible(s, visible))
        {
            // Binding an interval-only argument may have allocated a
            // call-local identity. Its range remains a conservative
            // effect, but the temporary identity cannot escape.
            relative.symbol = None;
        }
        if relative.min < 0 || relative.min >= len.max {
            return None;
        }
        // The verified declaration checks the index against this view at
        // entry. A broad caller interval may still include impossible cells.
        let relative = Number {
            max: relative.max.min(len.max - 1),
            ..relative
        };
        let absolute = match &place.window {
            Some(window) => add_offsets(state.narrowed(&window.start), &relative),
            None => relative,
        };
        cells.push(absolute);
    }
    Some(Captured {
        parameter,
        fields: prefix.map(|p| p.fields(p.prefix.data)).unwrap_or_default(),
        indices: cells,
    })
}
