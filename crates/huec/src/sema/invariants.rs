//! Normalize the small, total fragment of predicates that a record may carry.
//! This pass runs while constructing layouts, before function signatures exist.
use super::*;
use crate::ir::{InvariantOperand as Operand, RecordField, RecordInvariant};
use crate::resolve::RecordEntry;

type Lowered<T> = Result<T, &'static str>;
type Binding = (Operand, Option<Int>);

pub(super) fn lower(
    project: &Project,
    entry: &RecordEntry,
    fields: &[RecordField],
    errors: &mut Vec<Diagnostic>,
) -> Vec<RecordInvariant> {
    let mut clauses = Vec::new();
    for expr in &entry.declaration.invariants {
        let mut cx = Context {
            project,
            fields,
            module: entry.module,
            span: expr.span,
            fuel: contracts::MAX_PROOF_NODES,
            clauses: &mut clauses,
        };
        let result = if entry.declaration.c_layout {
            Err("C layout records cannot require a Hue construction proof")
        } else {
            cx.clause(expr, entry.module, None, 0)
        };
        if let Err(reason) = result {
            errors.push(Diagnostic::error(
                "HUE-T049",
                format!(
                    "invalid invariant on '{}': {reason}",
                    entry.declaration.name
                ),
                expr.span,
            ));
        }
    }
    clauses
}

struct Context<'a> {
    project: &'a Project,
    fields: &'a [RecordField],
    module: usize,
    span: Span,
    fuel: usize,
    clauses: &'a mut Vec<RecordInvariant>,
}

impl Context<'_> {
    fn clause(
        &mut self,
        e: &ast::Expr,
        module: usize,
        args: Option<&BTreeMap<String, Binding>>,
        depth: usize,
    ) -> Lowered<()> {
        if depth >= 32 || self.fuel == 0 {
            return Err("recursive or over-budget invariant predicate");
        }
        self.fuel -= 1;
        match &e.kind {
            E::Binary(BinOp::And, lhs, rhs) => {
                self.clause(lhs, module, args, depth + 1)?;
                self.clause(rhs, module, args, depth + 1)
            }
            E::Binary(
                op @ (BinOp::Lt | BinOp::Le | BinOp::Eq | BinOp::Gt | BinOp::Ge),
                lhs,
                rhs,
            ) => {
                let (left, a) = self.operand(lhs, args)?;
                let (right, b) = self.operand(rhs, args)?;
                let ty = a
                    .or(b)
                    .ok_or("a comparison must reference an integer field")?;
                compatible(&left, a, ty)?;
                compatible(&right, b, ty)?;
                if left == right && matches!(op, BinOp::Lt | BinOp::Gt) {
                    return Err("a field cannot be strictly ordered against itself");
                }
                self.clauses.push(RecordInvariant {
                    left,
                    op: *op,
                    right,
                    span: self.span,
                });
                Ok(())
            }
            E::Call(target, values, AllocationEffect::Free) => {
                let E::Path(path) = &target.kind else {
                    return Err("expected a named contract predicate");
                };
                let id = self
                    .project
                    .lookup_proof(module, path)
                    .ok_or("expected a visible contract predicate")?;
                let entry = &self.project.proofs[id];
                let f = &entry.function;
                if f.kind != ast::FunctionKind::Predicate
                    || !f.generics.is_empty()
                    || !f.body.stmts.is_empty()
                    || f.params.len() != values.len()
                {
                    return Err(
                        "expected a single-expression, concrete contract predicate with matching arity",
                    );
                }
                let mut bindings = BTreeMap::new();
                for (param, expr) in f.params.iter().zip(values) {
                    let ast::TypeKind::Named(name) = &param.ty.kind else {
                        return Err("expected integer parameters");
                    };
                    let [name] = name.as_slice() else {
                        return Err("expected a primitive integer type");
                    };
                    let expected = integer_type(name).ok_or("expected integer parameters")?;
                    let (value, ty) = self.operand(expr, args)?;
                    compatible(&value, ty, expected)?;
                    bindings.insert(param.name.clone(), (value, Some(expected)));
                }
                // Ordinary contract validation independently checks the declaration.
                // Only its expression can contribute facts, never a lemma's conclusion.
                let body = f
                    .body
                    .tail
                    .as_deref()
                    .ok_or("expected a Boolean predicate")?;
                self.clause(body, entry.module, Some(&bindings), depth + 1)
            }
            _ => Err("expected integer field comparisons, conjunctions or contract predicates"),
        }
    }

    fn operand(
        &self,
        expr: &ast::Expr,
        args: Option<&BTreeMap<String, Binding>>,
    ) -> Lowered<Binding> {
        if let E::Int(n) = expr.kind {
            return Ok((
                Operand::Literal(n.try_into().map_err(|_| "literal out of range")?),
                None,
            ));
        }
        let mut names = Vec::new();
        let mut base = expr;
        while let E::Field(parent, name, _) = &base.kind {
            names.push(name);
            base = parent;
        }
        let E::Path(path) = &base.kind else {
            return Err("expected a field or integer literal");
        };
        let [name] = path.as_slice() else {
            return Err("expected a local field");
        };
        if let Some(args) = args {
            if !names.is_empty() {
                return Err("predicate parameters must be integers");
            }
            return args.get(name).cloned().ok_or("unknown predicate parameter");
        }
        names.push(name);
        let mut fields = self.fields;
        let mut owner = self.module;
        let mut indices = Vec::new();
        while let Some(name) = names.pop() {
            let Some((index, field)) = fields.iter().enumerate().find(|(_, f)| f.name == *name)
            else {
                return Err("unknown field in type invariant");
            };
            if !self.project.visible(self.module, owner, field.visibility) {
                return Err("inaccessible field in type invariant");
            }
            indices.push(index);
            match &field.ty {
                Type::Int(int) if names.is_empty() => {
                    return Ok((Operand::Field(indices), Some(*int)));
                }
                Type::Record(record)
                    if record.enum_payloads.is_none() && record.enum_variant.is_none() =>
                {
                    owner = record.module;
                    fields = &record.fields;
                }
                _ => return Err("invariant paths must end in integer fields of ordinary records"),
            }
        }
        Err("expected an integer field")
    }
}

fn compatible(operand: &Operand, actual: Option<Int>, expected: Int) -> Lowered<()> {
    if actual.is_some_and(|ty| ty != expected) {
        return Err("integer types in the invariant must match");
    }
    if matches!(operand, Operand::Literal(n) if *n > expected.limits().1) {
        return Err("integer literal outside the field's range");
    }
    Ok(())
}
