use std::collections::{BTreeMap, btree_map::Entry};

use crate::diag::{CoherenceConflict, Diagnostic, ImplementationLocation, Related, Sources, Span};

use super::Project;

/// The resolver supplies canonical concrete type keys, including nested type
/// constructors and nominal identities. There are no open impl headers yet.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ImplementationKey {
    pub trait_id: usize,
    pub receiver: String,
    pub arguments: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Origin {
    pub module: usize,
    pub span: Span,
}

#[derive(Default)]
pub(super) struct Coherence {
    first: BTreeMap<ImplementationKey, Origin>,
    conflicts: BTreeMap<ImplementationKey, Vec<Origin>>,
}

impl Coherence {
    /// A declaration is registered once. Imports and re-exports refer to it.
    pub fn claim(&mut self, key: ImplementationKey, origin: Origin) -> bool {
        match self.first.entry(key) {
            Entry::Vacant(entry) => {
                entry.insert(origin);
                true
            }
            Entry::Occupied(entry) => {
                let first = *entry.get();
                if first != origin {
                    let origins = self
                        .conflicts
                        .entry(entry.key().clone())
                        .or_insert_with(|| vec![first]);
                    if !origins.contains(&origin) {
                        origins.push(origin);
                    }
                }
                false
            }
        }
    }

    pub fn report(self, project: &Project, sources: &Sources, diagnostics: &mut Vec<Diagnostic>) {
        for (key, origins) in self.conflicts {
            let trait_path = project.qualified_trait(key.trait_id);
            let mut implementations = origins
                .into_iter()
                .map(|origin| {
                    let root = project.modules[origin.module].root;
                    ImplementationLocation {
                        package: project.modules[root].name.clone(),
                        module: project.qualified_module(origin.module),
                        span: origin.span,
                    }
                })
                .collect::<Vec<_>>();
            implementations.sort_unstable_by(|a, b| {
                let order = |location: &ImplementationLocation| {
                    (
                        &sources.files[location.span.file].path,
                        location.span.start,
                        location.span.end,
                    )
                };
                a.module
                    .cmp(&b.module)
                    .then_with(|| order(a).cmp(&order(b)))
            });
            let (primary, others) = implementations
                .split_last()
                .expect("conflicting declarations");
            let applied_trait = super::trait_application(trait_path.clone(), &key.arguments);
            let mut diagnostic = Diagnostic::error(
                "HUE-R009",
                format!(
                    "overlapping implementation of '{applied_trait}' for {} in package '{}'",
                    key.receiver, primary.package
                ),
                primary.span,
            );
            diagnostic
                .related
                .extend(others.iter().map(|origin| Related {
                    span: origin.span,
                    message: format!(
                        "conflicting implementation in package '{}' (module '{}')",
                        origin.package, origin.module
                    ),
                }));
            diagnostic.help.push("Assemble one implementation for this trait and receiver, or use distinct concrete trait arguments for distinct operations.".into());
            diagnostic.coherence = Some(Box::new(CoherenceConflict {
                trait_path,
                trait_arguments: key.arguments,
                receiver: key.receiver,
                implementations,
            }));
            diagnostics.push(diagnostic);
        }
    }
}
