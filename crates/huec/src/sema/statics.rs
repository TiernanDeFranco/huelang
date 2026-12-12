use super::{Diagnostic, E, Expr, K, Lower, Project, Type, error_expr, ex};
use crate::{
    ir::{ScalarStatic, Static},
    syntax::{BinOp, Expr as SyntaxExpr, UnOp},
};
use std::sync::Arc;

pub(super) fn definitions(
    project: &Project,
    records: &[Type],
    errors: &mut Vec<Diagnostic>,
) -> Vec<Option<Arc<Static>>> {
    let types: Vec<_> = project
        .statics
        .iter()
        .map(|entry| {
            super::resolved_type(
                &entry.declaration.ty,
                errors,
                project,
                entry.module,
                records,
                &[],
                &mut std::collections::BTreeMap::new(),
            )
        })
        .collect();
    let mut output = vec![None; project.statics.len()];
    let mut active = Vec::new();
    for id in 0..project.statics.len() {
        if output[id].is_none()
            && let Err(message) = resolve(project, &types, &mut output, &mut active, id)
        {
            errors.push(Diagnostic::error(
                "HUE-T045",
                message,
                project.statics[id].declaration.initial.span,
            ));
        }
    }
    output
}

fn resolve(
    project: &Project,
    types: &[Type],
    output: &mut [Option<Arc<Static>>],
    active: &mut Vec<usize>,
    id: usize,
) -> Result<Arc<Static>, String> {
    if let Some(value) = &output[id] {
        return Ok(Arc::clone(value));
    }
    if active.contains(&id) {
        return Err("Static initializer dependency cycle".into());
    }
    if active.len() >= 128 {
        return Err("Static initializer dependency chain exceeds the checker limit".into());
    }
    let entry = &project.statics[id];
    let declaration = &entry.declaration;
    let ty = types[id].clone();
    if !matches!(ty, Type::Int(_) | Type::Bool | Type::Char) {
        return Err(
            "Storage and constant declarations require a scalar integer, bool, or char".into(),
        );
    }
    active.push(id);
    let initial = eval(
        project,
        types,
        output,
        active,
        entry.module,
        &declaration.initial,
        &ty,
    );
    active.pop();
    let definition = Arc::new(Static {
        constant: declaration.constant,
        id,
        name: format!(
            "{}::{}",
            project.qualified_module(entry.module),
            declaration.name
        ),
        ty,
        mutable: declaration.mutable,
        initial: initial?,
        span: entry.span,
    });
    output[id] = Some(Arc::clone(&definition));
    Ok(definition)
}

fn eval(
    project: &Project,
    types: &[Type],
    output: &mut [Option<Arc<Static>>],
    active: &mut Vec<usize>,
    module: usize,
    expr: &SyntaxExpr,
    ty: &Type,
) -> Result<ScalarStatic, String> {
    use ScalarStatic as S;
    let fits = |value: i128| match ty {
        Type::Int(int) if (int.limits().0..=int.limits().1).contains(&value) => Ok(S::Int(value)),
        _ => Err("Static initializer arithmetic does not fit the declared type".into()),
    };
    match (&expr.kind, ty) {
        (E::Int(value), Type::Int(_)) => {
            fits(i128::try_from(*value).map_err(|_| "Static initializer integer is out of range")?)
        }
        (E::Bool(value), Type::Bool) => Ok(S::Bool(*value)),
        (E::Char(value), Type::Char) => Ok(S::Char(*value)),
        (E::Path(path), _) => {
            let id = project.lookup_static(module, path).ok_or_else(|| {
                project.path_denial(module, path).unwrap_or_else(|| {
                    "Initializer names no visible constant or immutable static".into()
                })
            })?;
            if project.statics[id].declaration.mutable {
                return Err("A static initializer cannot read mutable static storage".into());
            }
            let definition = resolve(project, types, output, active, id)?;
            if definition.ty != *ty {
                return Err("Static initializer type does not match its declaration".into());
            }
            Ok(definition.initial)
        }
        (E::Unary(UnOp::Neg, operand), Type::Int(_)) => {
            if let E::Int(value) = operand.kind {
                return fits(
                    -i128::try_from(value)
                        .map_err(|_| "Static initializer integer is out of range")?,
                );
            }
            let S::Int(value) = eval(project, types, output, active, module, operand, ty)? else {
                unreachable!()
            };
            fits(-value)
        }
        (E::Unary(UnOp::Not, operand), Type::Bool) => {
            let S::Bool(value) = eval(project, types, output, active, module, operand, ty)? else {
                unreachable!()
            };
            Ok(S::Bool(!value))
        }
        (E::Binary(op, lhs, rhs), Type::Int(int)) => {
            let S::Int(left) = eval(project, types, output, active, module, lhs, ty)? else {
                unreachable!()
            };
            let S::Int(right) = eval(project, types, output, active, module, rhs, ty)? else {
                unreachable!()
            };
            if matches!(op, BinOp::Div | BinOp::Rem)
                && int.signed
                && left == int.limits().0
                && right == -1
            {
                return Err("Static initializer signed division or remainder overflows".into());
            }
            let result = match op {
                BinOp::Add => left.checked_add(right),
                BinOp::Sub => left.checked_sub(right),
                BinOp::Mul => left.checked_mul(right),
                BinOp::Div => left.checked_div(right),
                BinOp::Rem => left.checked_rem(right),
                _ => return Err("Unsupported operation in an integer static initializer".into()),
            };
            fits(result.ok_or("Static initializer has overflow or a zero divisor")?)
        }
        _ => Err("Static initializer needs a supported scalar compile-time expression".into()),
    }
}

impl Lower<'_> {
    pub(super) fn static_id(&self, path: &[String]) -> Option<usize> {
        self.project.lookup_static(self.proof_scope_module(), path)
    }

    pub(super) fn static_value(&self, id: usize, at: crate::diag::Span, old: bool) -> Expr {
        let Some(value) = self
            .project
            .typed_statics
            .get()
            .and_then(|definitions| definitions[id].as_ref())
        else {
            return error_expr(at);
        };
        let kind = if value.constant {
            match value.initial {
                ScalarStatic::Int(n) if n < 0 => {
                    K::Neg(Box::new(ex(K::Int(n.unsigned_abs()), value.ty.clone(), at)))
                }
                ScalarStatic::Int(n) => K::Int(n as u128),
                ScalarStatic::Bool(value) => K::Bool(value),
                ScalarStatic::Char(value) => K::Char(value),
            }
        } else if old {
            K::OldStatic(Arc::clone(value))
        } else {
            K::Static(Arc::clone(value))
        };
        ex(kind, value.ty.clone(), at)
    }
}
