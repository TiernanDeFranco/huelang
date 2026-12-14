//! Read-only compiler phase events. A host can retain snapshots explicitly;
//! the borrowed compiler state cannot be changed between type checking and proof.
use crate::{
    Check,
    diag::Sources,
    ir::{Function, Type},
    resolve::Project,
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

pub const SCHEMA_VERSION: u32 = 1;

pub enum CompilerEvent<'a> {
    Started {
        entry: &'a Path,
    },
    Resolved {
        project: &'a Project,
        sources: &'a Sources,
    },
    Typed {
        project: &'a Project,
        sources: &'a Sources,
        functions: &'a [Arc<Function>],
        records: &'a [Type],
        deferred_templates: &'a std::collections::BTreeSet<usize>,
    },
    Finished {
        check: &'a Check,
    },
}

impl CompilerEvent<'_> {
    /// Make a versioned, serializable view. The native host API exposes the
    /// richer borrowed typed IR; the wire format does not stabilize Rust IR.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Started { entry } => json!({
                "schema": SCHEMA_VERSION, "event": "started", "entry": entry,
            }),
            Self::Resolved { project, sources } => {
                let modules = project
                    .modules
                    .iter()
                    .enumerate()
                    .map(|(id, module)| {
                        json!({
                            "id": id, "name": project.qualified_module(id),
                            "source": sources.files.get(module.file).map(|source| &source.path),
                        })
                    })
                    .collect::<Vec<_>>();
                json!({"schema": SCHEMA_VERSION, "event": "resolved", "modules": modules})
            }
            Self::Typed {
                project,
                sources,
                functions,
                records,
                deferred_templates,
            } => {
                let functions =
                    functions
                        .iter()
                        .map(|f| {
                            let declaration = &project.functions[f.id];
                            let signature = &f.signature;
                            let params = signature.params.iter().map(|p| json!({
                        "name": p.name, "type": p.ty.to_string(), "mutable": p.mutable,
                    })).collect::<Vec<_>>();
                            json!({
                                "id": f.id, "module": declaration.module, "name": signature.name,
                                "location": sources.location(signature.declaration),
                                "parameters": params, "return_type": signature.ret.to_string(),
                                "generic_parameters": signature.type_params,
                                "deferred": deferred_templates.contains(&f.id),
                                "callees": f.callees, "blocks": f.blocks.len(),
                            })
                        })
                        .collect::<Vec<_>>();
                let records = records.iter().zip(&project.records).filter_map(|(ty, entry)| {
                    let Type::Record(record) = ty else { return None };
                    let fields = record.fields.iter().enumerate().map(|(index, f)| json!({
                        "index": index, "name": f.name, "type": f.ty.to_string(), "visibility": f.visibility,
                    })).collect::<Vec<_>>();
                    Some(json!({
                        "module": entry.module, "name": entry.declaration.name, "qualified_name": record.name,
                        "location": sources.location(entry.span), "fields": fields,
                    }))
                }).collect::<Vec<_>>();
                json!({
                    "schema": SCHEMA_VERSION, "event": "typed", "functions": functions,
                    "records": records,
                })
            }
            Self::Finished { check } => {
                let diagnostics = check
                    .diagnostics
                    .iter()
                    .map(|d| {
                        json!({
                            "diagnostic": d, "location": check.sources.location(d.span),
                        })
                    })
                    .collect::<Vec<_>>();
                json!({
                    "schema": SCHEMA_VERSION, "event": "finished",
                    "ok": diagnostics.is_empty(), "diagnostics": diagnostics,
                })
            }
        }
    }
}
