//! Resolved record reflection for staging and tooling.

use crate::{
    diag::{Diagnostic, Related, Span},
    ir::Type,
    resolve::Project,
    syntax::{FieldSerialization, StructDecl, StructField},
};
use std::collections::BTreeMap;

#[derive(Debug)]
pub struct RecordShape<'a> {
    pub name: String,
    pub span: Span,
    pub visibility: crate::syntax::Visibility,
    pub fields: Vec<FieldShape<'a>>,
    pub c_layout: Option<&'a crate::ffi::CLayout>,
    pub has_invariants: bool,
}

#[derive(Debug)]
pub struct FieldShape<'a> {
    pub name: &'a str,
    pub span: Span,
    pub type_span: Span,
    pub visibility: crate::syntax::Visibility,
    pub ty: &'a Type,
    pub serialization: Serialization<'a>,
    pub default: Option<&'a crate::syntax::Expr>,
}

#[derive(Debug, serde::Serialize)]
pub struct Serialization<'a> {
    pub skipped: bool,
    pub wire_name: Option<&'a str>,
    pub index: Option<usize>,
}

fn wire_name(field: &StructField) -> Option<(&str, Span)> {
    match &field.serialization {
        Some(FieldSerialization::Skip(_)) => None,
        Some(FieldSerialization::Rename { name, span }) => Some((name, *span)),
        None => Some((&field.name, field.span)),
    }
}

pub(crate) fn validate_serialization(
    declaration: &StructDecl,
    errors: &mut Vec<Diagnostic>,
) -> bool {
    if declaration
        .fields
        .iter()
        .all(|field| field.serialization.is_none())
    {
        return true;
    }
    let before = errors.len();
    let mut names = BTreeMap::new();
    for (name, span) in declaration.fields.iter().filter_map(wire_name) {
        if let Some(&previous) = names.get(name) {
            let mut diagnostic = Diagnostic::error(
                "HUE-X015",
                format!("serialized field name {name:?} is used more than once"),
                span,
            );
            diagnostic.related.push(Related {
                span: previous,
                message: "First serialized field with this name".into(),
            });
            diagnostic
                .help
                .push("Give the fields distinct wire names, or skip one of them.".into());
            errors.push(diagnostic);
        } else {
            names.insert(name, span);
        }
    }
    before == errors.len()
}

pub struct RecordTypes(Vec<Type>);

impl RecordTypes {
    pub fn resolve(project: &Project) -> (Self, Vec<Diagnostic>) {
        let mut errors = Vec::new();
        let types = crate::sema::record_types(project, &mut errors);
        (Self(types), errors)
    }

    pub(crate) fn get<'a>(&'a self, project: &'a Project, id: usize) -> Option<RecordShape<'a>> {
        let Type::Record(record) = self.0.get(id)? else {
            return None;
        };
        let source = &project.records[id];
        let mut next_index = 0;
        Some(RecordShape {
            name: record.display_name().into_owned(),
            span: source.span,
            visibility: source.visibility,
            fields: record
                .fields
                .iter()
                .zip(&source.declaration.fields)
                .map(|(field, source)| {
                    let wire_name = wire_name(source).map(|(name, _)| name);
                    let index = wire_name.map(|_| {
                        let index = next_index;
                        next_index += 1;
                        index
                    });
                    FieldShape {
                        name: &field.name,
                        span: source.span,
                        type_span: source.ty.span,
                        visibility: field.visibility,
                        ty: &field.ty,
                        default: source.default.as_ref(),
                        serialization: Serialization {
                            skipped: wire_name.is_none(),
                            wire_name,
                            index,
                        },
                    }
                })
                .collect(),
            c_layout: record.c_layout.as_ref(),
            has_invariants: !source.declaration.invariants.is_empty(),
        })
    }

    pub fn records<'a>(&'a self, project: &'a Project) -> impl Iterator<Item = RecordShape<'a>> {
        (0..self.0.len()).filter_map(|id| self.get(project, id))
    }
}
