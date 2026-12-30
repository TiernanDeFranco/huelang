//! Demand-specialize user storage records by a concrete compile-time extent.
use super::*;
use std::collections::BTreeSet;
use crate::syntax::{ExprKind as E, TypeKind as T};
use crate::traits::{self, Node};

/// Check declaration shape even when a capacity record is never instantiated.
/// Field layout and invariant obligations remain specialization-dependent.
fn validate_template(decl: &syntax::StructDecl) -> Result<(), &'static str> {
    let param = decl.capacity_param.as_ref().expect("capacity template");
    let reserved =
        |name: &str| crate::traits::is_named_concrete(name) || matches!(name, "Option" | "Self");
    let mut fields = BTreeSet::new();
    if decl.generics.len() > 8
        || decl.generics.iter().collect::<BTreeSet<_>>().len()!=decl.generics.len()
        || decl.fields.is_empty()
        || reserved(param)
        || decl.generics.contains(param)
        || decl.generics.iter().any(|name| reserved(name))
        || decl
            .fields
            .iter()
            .any(|f| f.name == *param || f.default.is_some() || !fields.insert(f.name.as_str()))
    {
        return Err(
            "capacity record requires distinct nonreserved parameters, named unique fields and no field defaults",
        );
    }
    Ok(())
}

pub(super) fn specialize(loader: &mut Loader<'_>) {
    if !loader.diagnostics.is_empty() {
        return;
    }
    for record in &loader.project.records {
        if record.declaration.capacity_param.is_some()
            && let Err(message) = validate_template(&record.declaration)
        {
            loader
                .diagnostics
                .push(Diagnostic::error("HUE-R009", message, record.span));
        }
    }
    if !loader.diagnostics.is_empty() {
        return;
    }
    let mut pending=std::collections::VecDeque::from(std::mem::take(&mut loader.capacity_uses));
    while let Some((caller,site))=pending.pop_front() {
        let Ok((Target::Record(base), _)) = loader.project.lookup(caller, &site.path) else {
            loader.capacity_uses.push((caller, site));
            continue;
        };
        let source = &loader.project.records[base];
        let Some(param) = source.declaration.capacity_param.clone() else {
            loader.capacity_uses.push((caller, site));
            continue;
        };
        let [capacity] = site.values.as_slice() else {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "capacity record requires one compile-time extent",
                site.span,
            ));
            continue;
        };
        if loader
            .project
            .capacity_records
            .contains_key(&(base, *capacity))
        {
            continue;
        }
        let mut decl = source.declaration.clone();
        let module = source.module;
        let span = source.span;
        let visibility = source.visibility;
        if !(1..=4096).contains(capacity) || loader.project.capacity_records.len() >= 256 {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "capacity record exceeds extent/instance budget",
                site.span,
            ));
            continue;
        }
        // Keep the original generic type parameters, but give each extent a
        // separate nominal declaration identity. Ordinary type/layout checks
        // still govern all generated fields and invariant expressions.
        decl.name = format!("{}::<{}>", decl.name, capacity);
        decl.capacity_param = None;
        let mut invalid = None;
        let mut rewrite = |node: Node<'_>| match node {
            Node::Ty(t) => {
                if let T::CapacityExpression(path,payload,extent)=&t.kind {
                    match syntax::computed_extent_with(extent,&[(&param,*capacity)]) {
                        Ok(n)=>{
                            pending.push_back((module,syntax::CapacityUse{path:path.clone(),values:vec![n],span:t.span}));
                            t.kind=super::value_generics::capacity_type(path.clone(),payload.clone(),n);
                        }
                        Err(message)=>{ invalid=Some(message); t.kind=T::Error; }
                    }
                    return;
                }
                let replacement = match &t.kind {
                    T::ArrayParam(inner, p) if p == &param => Some(Ok((inner.clone(), *capacity))),
                    T::ArrayExtent(inner, expr) => Some(
                        syntax::computed_extent_with(expr, &[(&param, *capacity)])
                            .map(|n| (inner.clone(), n)),
                    ),
                    _ => None,
                };
                if let Some(result) = replacement {
                    match result {
                        Ok((inner, n)) => t.kind = T::InlineArray(inner, n),
                        Err(e) => {
                            invalid = Some(e);
                            t.kind = T::Error;
                        }
                    }
                }
            }
            Node::Expr(e) => {
                if matches!(&e.kind,E::Path(p) if p.as_slice()==[param.as_str()]) {
                    e.kind = E::Int(*capacity as u128);
                }
                if matches!(&e.kind,E::Quantified{binder,..} if binder==&param) {
                    invalid = Some("cannot shadow a capacity parameter in an invariant");
                }
            }
        };
        for field in &mut decl.fields {
            traits::visit_type(&mut field.ty, &mut rewrite);
        }
        // Invariants use ordinary field-based expressions and may refer to
        // the capacity constant; they remain checked in the concrete layout.
        for invariant in &mut decl.invariants {
            traits::visit_expr(invariant, &mut rewrite);
        }
        if let Some(message) = invalid {
            loader
                .diagnostics
                .push(Diagnostic::error("HUE-R009", message, site.span));
            continue;
        }
        let id = loader.project.records.len();
        loader.project.records.push(RecordEntry {
            module,
            span,
            declaration: decl,
            visibility,
        });
        loader
            .project
            .capacity_records
            .insert((base, *capacity), id);
    }
}
