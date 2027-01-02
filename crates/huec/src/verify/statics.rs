use super::{
    Checked, Checker, Contents, Number, Place, State, Value, referenced_roots, remap_value, unknown,
};
use crate::{
    diag::{Related, Span},
    ir::{Expr, ExprKind as E, ScalarStatic, Signature, Static, Type},
    syntax::BinOp,
};
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct StaticState {
    pub(super) program_entry: bool,
    invalidated: bool,
    slots: Vec<Slot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Slot {
    definition: Arc<Static>,
    root: usize,
    old: Value,
}

impl StaticState {
    pub(super) fn current(&self, id: usize) -> Option<usize> {
        self.slots
            .iter()
            .find(|slot| slot.definition.id == id)
            .map(|slot| slot.root)
    }

    pub(super) fn old(&self, id: usize) -> Option<&Value> {
        self.slots
            .iter()
            .find(|slot| slot.definition.id == id)
            .map(|slot| &slot.old)
    }

    pub(super) fn definition(&self, root: usize) -> Option<&Arc<Static>> {
        self.slots
            .iter()
            .find(|slot| slot.root == root)
            .map(|slot| &slot.definition)
    }

    pub(super) fn keep_roots(&self, pending: &mut Vec<usize>) {
        for slot in &self.slots {
            pending.push(slot.root);
            referenced_roots(&slot.old, pending);
        }
    }

    pub(super) fn remap_roots(&mut self, remap: &[Option<usize>]) {
        for slot in &mut self.slots {
            slot.root = remap[slot.root].expect("retained static root");
            remap_value(&mut slot.old, remap);
        }
    }
}

fn initial_value(definition: &Static) -> Value {
    match definition.initial {
        ScalarStatic::Int(value) => Value::Int(Number::exact(value)),
        ScalarStatic::Bool(value) => Value::Bool(Some(value)),
        ScalarStatic::Char(value) => Value::Char(Some(value)),
    }
}

impl State {
    fn static_root(&mut self, definition: &Arc<Static>) -> usize {
        if let Some(root) = self.statics.current(definition.id) {
            return root;
        }
        let mut entry = if !definition.mutable || self.statics.program_entry {
            initial_value(definition)
        } else {
            unknown(&definition.ty).expect("scalar static")
        };
        self.track_number(definition.span, &mut entry);
        let current = if definition.mutable && self.statics.invalidated {
            let mut current = unknown(&definition.ty).expect("scalar static");
            self.track_number(definition.span, &mut current);
            current
        } else {
            entry.clone()
        };
        let root = self.allocate(definition.span, Contents::Live(current));
        self.statics.slots.push(Slot {
            definition: Arc::clone(definition),
            root,
            old: entry,
        });
        root
    }

    fn change_static(&mut self, root: usize, mut value: Value, span: Span) {
        self.forget_instances(&super::Place::root(root));
        self.track_number(span, &mut value);
        self.roots[root].contents = Contents::Live(value);
        self.roots[root].last_write = Some(span);
    }

    pub(super) fn forget_static_definition(&mut self, definition: &Arc<Static>, span: Span) {
        if definition.mutable {
            let root = self.static_root(definition);
            self.change_static(root, unknown(&definition.ty).expect("scalar static"), span);
        }
    }

    pub(super) fn forget_statics(&mut self, span: Span) {
        self.statics.invalidated = true;
        let changed: Vec<_> = self
            .statics
            .slots
            .iter()
            .filter(|slot| slot.definition.mutable)
            .map(|slot| {
                (
                    slot.root,
                    unknown(&slot.definition.ty).expect("scalar static"),
                )
            })
            .collect();
        for (root, value) in changed {
            self.change_static(root, value, span);
        }
    }
}

impl Checker<'_> {
    pub(super) fn static_place(
        &mut self,
        state: &mut State,
        definition: &Arc<Static>,
        span: Span,
    ) -> Checked<Place> {
        if definition.mutable && self.stage.is_some() {
            self.stage_error(
                "HUE-C002",
                "Compile-time execution cannot access mutable static storage",
                span,
            );
            return Err(());
        }
        Ok(Place::root(state.static_root(definition)))
    }

    pub(super) fn record_static(
        &mut self,
        state: &State,
        definition: &Arc<Static>,
        write: bool,
        span: Span,
        callee: Option<Span>,
    ) -> Checked<()> {
        if self.proving_assertion || self.stage.is_some() {
            return Ok(());
        }
        if let Some(frame) = self.permission_frame {
            let allowed = if write {
                &frame.static_writes
            } else {
                &frame.static_reads
            };
            if !allowed.contains(&definition.id) {
                let operation = if write { "Write" } else { "Read" };
                let mut related = vec![
                    Related {
                        span: frame.span,
                        message: (if self.trait_memory_frame {"Empty trait effect limit established here"}else{"Timer effect limit established here"}).into(),
                    },
                    Related {
                        span: definition.span,
                        message: "Static storage declared here".into(),
                    },
                ];
                if let Some(span) = callee {
                    related.push(Related {
                        span,
                        message: "Function with this effect declared here".into(),
                    });
                }
                self.fail(
                    state,
                    "HUE-M097",
                    span,
                    if self.trait_memory_frame {"Empty-effect trait projection accesses static storage"}else{"Timer expression accesses static storage"},
                    callee.is_none(),
                    format!("{operation}({})", definition.name),
                    if self.trait_memory_frame {"an ordinary Copy projection without static accesses"}else{"a timer expression without static accesses"},
                    "This operation accesses process-lifetime storage.",
                    if self.trait_memory_frame {"Use copied input values instead of static storage."}else{"Read the static before constructing the task and pass the value as a scalar argument."},
                    related,
                );
                return Err(());
            }
        }
        let footprint = if write {
            &mut self.report.static_effects.writes
        } else {
            &mut self.report.static_effects.reads
        };
        if let Err(index) = footprint.binary_search_by_key(&definition.id, |item| item.id) {
            footprint.insert(index, Arc::clone(definition));
        }
        Ok(())
    }

    pub(super) fn apply_static_call(
        &mut self,
        state: &mut State,
        signature: &Signature,
        interface_only: bool,
        span: Span,
    ) -> Checked<()> {
        let callee = Some(signature.declaration);
        let Some(effects) = signature
            .static_effects
            .as_deref()
            .filter(|effect| !interface_only && !effect.unknown)
        else {
            if signature.mutable_statics {
                self.check_slice_write(state, None, None, span, callee)?;
                self.report.static_effects.unknown = true;
                self.opaque_permission(
                    state,
                    span,
                    "This call has no independently verified static effects.",
                    callee,
                )?;
                state.forget_statics(span);
            }
            return Ok(());
        };
        for definition in &effects.reads {
            self.record_static(state, definition, false, span, callee)?;
        }
        for definition in &effects.writes {
            let root = state.static_root(definition);
            // A separately tracked static is still external storage. Apply
            // the same restriction as a direct store through its name.
            self.check_slice_write(state, Some(&Place::root(root)), None, span, callee)?;
            self.record_static(state, definition, true, span, callee)?;
            let Contents::Live(before) = &state.roots[root].contents else {
                unreachable!("static stays initialized")
            };
            let before = state.with_range(before.clone());
            let result = signature
                .ensures
                .iter()
                .find_map(|ensures| {
                    self.infer_static_update(state, ensures, definition, &before, span)
                })
                .unwrap_or_else(|| unknown(&definition.ty).expect("scalar static"));
            state.change_static(root, result, span);
        }
        Ok(())
    }
    fn infer_static_update(
        &mut self,
        state: &mut State,
        clause: &Expr,
        definition: &Static,
        before: &Value,
        span: Span,
    ) -> Option<Value> {
        let E::Binary(BinOp::Eq, left, right) = &clause.kind else {
            return None;
        };
        let matches =
            |expr: &Expr| matches!(&expr.kind, E::Static(value) if value.id == definition.id);
        let rhs = if matches(left) {
            right
        } else if matches(right) {
            left
        } else {
            return None;
        };
        match &rhs.kind {
            E::Bool(value) => Some(Value::Bool(Some(*value))),
            E::Char(value) => Some(Value::Char(Some(*value))),
            E::Int(value) => Some(Value::Int(Number::exact((*value).try_into().ok()?))),
            E::OldStatic(value) if value.id == definition.id => Some(before.clone()),
            E::Binary(op @ (BinOp::Add | BinOp::Sub), left, right) if matches!(&left.kind, E::OldStatic(value) if value.id == definition.id) =>
            {
                let (E::Int(operand), Value::Int(old), Type::Int(ty)) =
                    (&right.kind, before, &definition.ty)
                else {
                    return None;
                };
                let operand = Number::exact((*operand).try_into().ok()?);
                let (min, max) = super::arithmetic_range(*op, old, &operand, ty)?;
                let (floor, ceiling) = ty.limits();
                if min < floor || max > ceiling {
                    return None;
                }
                self.binary(
                    state,
                    *op,
                    before.clone(),
                    Value::Int(operand),
                    &definition.ty,
                    span,
                    None,
                )
                .ok()
            }
            _ => None,
        }
    }
}

pub(super) fn mentions_static(expr: &Expr) -> bool {
    match &expr.kind {
        E::Static(_) | E::OldStatic(_) => true,
        E::Binary(_, lhs, rhs)
        | E::ArithmeticFits(_, lhs, rhs)
        | E::IntBits(_, lhs, rhs)
        | E::Index(lhs, rhs) => mentions_static(lhs) || mentions_static(rhs),
        E::Quantified {
            start,
            end,
            predicate,
            ..
        } => [start, end, predicate]
            .into_iter()
            .any(|expr| mentions_static(expr)),
        E::Subslice { base, start, end } => [base, start, end]
            .into_iter()
            .any(|expr| mentions_static(expr)),
        E::Ghost {
            bindings,
            condition,
        } => mentions_static(condition) || bindings.iter().any(|(_, expr)| mentions_static(expr)),
        E::MemoryPredicate(_, children) | E::Array(children) | E::Simd(_, children) => {
            children.iter().any(mentions_static)
        }
        E::Record(fields) => fields.iter().any(|(_, expr)| mentions_static(expr)),
        E::Some(child)
        | E::Field(child, _)
        | E::Deref(child)
        | E::Neg(child)
        | E::IntCast(child)
        | E::EnumRetype(child)
        | E::Not(child)
        | E::Len(child)
        | E::Inner(child)
        | E::Slice(child)
        | E::StringFromBytes(child)
        | E::RawIsNull(child)
        | E::Borrow { place: child, .. }
        | E::RawToRef { pointer: child, .. } => mentions_static(child),
        _ => false,
    }
}
