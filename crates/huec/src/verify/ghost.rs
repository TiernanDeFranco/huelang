use std::collections::BTreeSet;

use super::{Checked, Checker, Contents, State, Value, local_root, peek_pointee};
use crate::ir::{Expr, ExprKind as E, Local, Signature, Type};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OldSnapshot {
    parameter: usize,
    deref: bool,
    fields: Vec<usize>,
    pub(super) value: Value,
}

pub(super) fn snapshot_parameters(state: &State, signature: &Signature) -> Vec<OldSnapshot> {
    let mut requests = BTreeSet::new();
    for ensures in &signature.ensures {
        collect_old(ensures, &mut requests);
    }
    requests
        .into_iter()
        .filter_map(|(parameter, deref, fields)| {
            let Contents::Live(value) = &state.roots[local_root(state, parameter)?].contents else {
                return None;
            };
            let mut value = if deref {
                peek_pointee(state, value)?
            } else {
                value
            };
            for &index in fields {
                let Value::Record(parts) = value else {
                    return None;
                };
                value = parts.get(index)?;
            }
            Some(OldSnapshot {
                parameter,
                deref,
                fields: fields.to_vec(),
                value: state.with_range(value.clone()),
            })
        })
        .collect()
}

fn collect_old<'a>(expr: &'a Expr, requests: &mut BTreeSet<(usize, bool, &'a [usize])>) {
    let mut add = |value| collect_old(value, requests);
    match &expr.kind {
        E::Old {
            parameter,
            deref,
            fields,
        } => {
            requests.insert((*parameter, *deref, fields));
        }
        E::Some(value)
        | E::Not(value)
        | E::Neg(value)
        | E::IntCast(value)
        | E::Deref(value)
        | E::Borrow { place: value, .. }
        | E::RawToRef { pointer: value, .. }
        | E::Field(value, _)
        | E::Inner(value)
        | E::Slice(value)
        | E::StringFromBytes(value)
        | E::Len(value) => add(value),
        E::Index(left, right)
        | E::Binary(_, left, right)
        | E::ArithmeticFits(_, left, right)
        | E::IntBits(_, left, right)
        | E::RawInit {
            pointer: left,
            value: right,
        } => {
            add(left);
            add(right);
        }
        E::Subslice { base, start, end } => {
            add(base);
            add(start);
            add(end);
        }
        E::MemoryPredicate(_, args) | E::Slots(_, args) => args.iter().for_each(add),
        E::InlineC(block) => block.arguments.iter().for_each(add),
        E::Quantified {
            start,
            end,
            predicate,
            ..
        } => {
            add(start);
            add(end);
            add(predicate);
        }
        E::Ghost {
            bindings,
            condition,
        } => {
            for (_, value) in bindings {
                add(value);
            }
            add(condition);
        }
        _ => {}
    }
}

pub(super) fn peek_old<'a>(
    state: &'a State,
    parameter: usize,
    deref: bool,
    fields: &[usize],
) -> Option<&'a Value> {
    state.old_parameters.iter().find_map(|snapshot| {
        (snapshot.parameter == parameter && snapshot.deref == deref && snapshot.fields == fields)
            .then_some(&snapshot.value)
    })
}

pub(super) fn old_name(
    locals: &[Local],
    parameter: usize,
    deref: bool,
    fields: &[usize],
) -> String {
    let Some(local) = locals.get(parameter) else {
        return "old(parameter)".into();
    };
    let mut ty = &local.ty;
    let mut name = if deref {
        if let Type::Ptr { inner, .. } = ty {
            ty = inner;
        }
        if fields.is_empty() {
            format!("*{}", local.name)
        } else {
            format!("(*{})", local.name)
        }
    } else {
        local.name.clone()
    };
    for &field in fields {
        let Type::Record(record) = ty else { break };
        let Some(field) = record.fields.get(field) else {
            break;
        };
        name.push('.');
        name.push_str(&field.name);
        ty = &field.ty;
    }
    format!("old({name})")
}

impl Checker<'_> {
    pub(super) fn ghost(
        &mut self,
        state: &State,
        bindings: &[(usize, Expr)],
        condition: &Expr,
    ) -> Checked<Value> {
        // Scalar snapshots share incoming facts. All temporary storage and
        // refinements stay in this proof, including on a failing path.
        let mut proof = state.clone();
        for (id, initializer) in bindings {
            let mut value = self.eval_proof(&mut proof, initializer)?;
            proof.track_number(initializer.span, &mut value);
            let root = proof.allocate(initializer.span, Contents::Live(value));
            proof.proof_locals.push((*id, root));
        }
        self.eval_proof(&mut proof, condition)
    }
}
