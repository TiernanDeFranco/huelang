use std::collections::{BTreeMap, BTreeSet};

use crate::diag::{Diagnostic, Related};
use crate::syntax::{FunctionKind, InherentImplDecl, Type, TypeKind, Visibility};
use crate::traits;

use super::{FunctionEntry, Loader, Project};

/// The ordinary function signatures retain full receiver types. The registry
/// indexes their nominal identities and checks overlap of receiver arguments.
#[derive(Debug, Default)]
pub(super) struct Methods {
    by_receiver: BTreeMap<String, BTreeMap<String, Vec<Method>>>,
}

#[derive(Debug)]
struct Method {
    head: Head,
    function: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Head {
    record: usize,
    args: Vec<Argument>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Argument {
    Parameter(usize),
    Concrete(String),
}

impl Head {
    fn overlaps(&self, other: &Self) -> bool {
        self.record == other.record
            && self
                .args
                .iter()
                .zip(&other.args)
                .all(|(left, right)| match (left, right) {
                    (Argument::Concrete(left), Argument::Concrete(right)) => left == right,
                    _ => true,
                })
    }

    fn display(&self, name: &str, generics: &[String]) -> String {
        if self.args.is_empty() {
            return name.to_owned();
        }
        let args = self
            .args
            .iter()
            .map(|arg| match arg {
                Argument::Parameter(index) => generics[*index].as_str(),
                Argument::Concrete(name) => name.as_str(),
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("{name}<{args}>")
    }
}

fn resolve_head(
    project: &Project,
    module: usize,
    target: &Type,
    generics: &[String],
) -> Result<Head, Diagnostic> {
    let error = |message| Diagnostic::error("HUE-R009", message, target.span);
    let (path, args) = traits::trait_reference(target)
        .ok_or_else(|| error("an inherent implementation needs a nominal receiver type".into()))?;
    let record = project.lookup_record(module, path).map_err(error)?;
    let declaration = &project.records[record].declaration;
    let arity = declaration.generics.len();
    if args.len() != arity {
        return Err(error(format!(
            "inherent receiver '{}' expects {arity} type argument(s), found {}",
            declaration.name,
            args.len(),
        )));
    }
    let mut seen = BTreeSet::new();
    let mut head = Vec::with_capacity(args.len());
    for argument in args {
        if let TypeKind::Named(path) = &argument.kind
            && let [name] = path.as_slice()
            && let Some(index) = generics.iter().position(|parameter| parameter == name)
        {
            if !seen.insert(index) {
                return Err(Diagnostic::error(
                    "HUE-R009",
                    format!("inherent receiver parameter '{name}' must appear exactly once"),
                    argument.span,
                ));
            }
            head.push(Argument::Parameter(index));
        } else {
            let key = traits::concrete_type_key(argument, &|path| project.record_key(module, path))
                .ok_or_else(|| {
                    Diagnostic::error(
                        "HUE-R009",
                        "receiver arguments need a concrete type or a direct implementation parameter",
                        argument.span,
                    )
                })?;
            head.push(Argument::Concrete(key));
        }
    }
    if let Some((_, name)) = generics
        .iter()
        .enumerate()
        .find(|(index, _)| !seen.contains(index))
    {
        return Err(error(format!(
            "implementation parameter '{name}' must occur directly in the receiver type",
        )));
    }
    Ok(Head { record, args: head })
}

impl Project {
    /// Candidate functions for an exact receiver template, in declaration order.
    /// Callers check the candidate's receiver arguments and visibility.
    pub(crate) fn inherent_methods<'a>(
        &'a self,
        receiver_template_name: &str,
        method: &str,
    ) -> impl Iterator<Item = usize> + use<'a> {
        self.inherent_methods
            .by_receiver
            .get(receiver_template_name)
            .and_then(|methods| methods.get(method))
            .into_iter()
            .flatten()
            .map(|method| method.function)
    }
}

impl Loader<'_> {
    pub(super) fn resolve_inherent_impls(&mut self) {
        for (module, block_visibility, implementation) in std::mem::take(&mut self.inherent_impls) {
            self.resolve_inherent_impl(module, block_visibility, implementation);
        }
    }

    fn resolve_inherent_impl(
        &mut self,
        module: usize,
        block_visibility: Visibility,
        implementation: InherentImplDecl,
    ) {
        let InherentImplDecl {
            generics,
            target,
            methods,
        } = implementation;
        let head = match resolve_head(&self.project, module, &target, &generics) {
            Ok(head) => head,
            Err(error) => {
                self.diagnostics.push(error);
                return;
            }
        };
        let receiver = &self.project.records[head.record];
        let owner = receiver.module;
        if !self.project.visible(module, owner, Visibility::Package) {
            self.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "define the inherent implementation in the receiver type's package",
                target.span,
            ));
            return;
        }
        let cap = receiver.visibility;
        let name = format!(
            "{}::{}",
            self.project.qualified_module(owner),
            receiver.declaration.name,
        );
        let label = head.display(&name, &generics);
        for method in methods {
            let mut function = method.function;
            if !method.has_body || function.kind != FunctionKind::Runtime {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "an inherent method needs a runtime function body",
                    method.span,
                ));
                continue;
            }
            let Some(receiver) = function.params.first().filter(|first| first.name == "self")
            else {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "an inherent method needs a self receiver",
                    function.header,
                ));
                continue;
            };
            let receiver = match &receiver.ty.kind {
                TypeKind::Pointer { inner, .. } => inner,
                _ => &receiver.ty,
            };
            if !matches!(&receiver.kind, TypeKind::Named(path) if path == &["Self"])
                && !resolve_head(&self.project, module, receiver, &generics)
                    .is_ok_and(|receiver| receiver == head)
            {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "an inherent method receiver must match the implementing type",
                    receiver.span,
                ));
                continue;
            }
            if let Some(name) = function
                .generics
                .iter()
                .find(|name| generics.contains(name))
            {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    format!("method type parameter '{name}' repeats an implementation parameter"),
                    function.header,
                ));
                continue;
            }
            let methods = self
                .project
                .inherent_methods
                .by_receiver
                .entry(name.clone())
                .or_default()
                .entry(function.name.clone())
                .or_default();
            if let Some(previous) = methods.iter().find(|method| method.head.overlaps(&head)) {
                let mut diagnostic = Diagnostic::error(
                    "HUE-R009",
                    format!(
                        "overlapping inherent method '{}' for {label}",
                        function.name
                    ),
                    method.span,
                );
                diagnostic.related.push(Related {
                    span: self.project.functions[previous.function].span,
                    message: "first overlapping method declared here".into(),
                });
                self.diagnostics.push(diagnostic);
                continue;
            }
            let mut visibility = method.visibility.unwrap_or(block_visibility).min(cap);
            if block_visibility == Visibility::Package {
                visibility = visibility.min(block_visibility);
            }
            traits::substitute_inherent_self(&mut function, &target);
            function.generics.splice(0..0, generics.iter().cloned());
            function
                .copy_generics
                .splice(0..0, generics.iter().cloned());
            function.name = format!("impl({label})::{}", function.name);
            let id = self.project.functions.len();
            methods.push(Method {
                head: head.clone(),
                function: id,
            });
            self.project
                .method_visibility
                .insert(id, (module, visibility));
            self.project.functions.push(FunctionEntry {
                module,
                function,
                span: method.span,
                visibility,
                trait_contract: None,
                trait_allocation: None,
                trait_ensures: None,
                bound_instance: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::diag::Sources;

    use super::super::{LoadOptions, load_cached_with_externs};
    use super::*;

    fn resolve(source: &str) -> (Project, Vec<Diagnostic>) {
        let anchor =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/valid/checked_lookup.hue");
        load_cached_with_externs(
            &anchor,
            &mut Sources::default(),
            None,
            &BTreeMap::new(),
            None,
            Some(source.into()),
            LoadOptions::default(),
        )
    }

    #[test]
    fn registers_methods_for_all_variant_shapes_and_their_parent() {
        let (project, diagnostics) = resolve(
            "
            export enum Event<T> { Quit, pkg Data(T), Move { x: f32, y: f32 } }
            impl<T> Event<T>::Quit {
                export fn inspect(&self) -> bool { true }
            }
            impl<T> Event<T>::Data {
                export fn inspect(self) -> T { self.0 }
            }
            impl<T> Event<T>::Move {
                export fn inspect(&self) -> f32 { self.x }
            }
            impl<T> Event<T> {
                fn inspect(self) -> Self { self }
            }
            ",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
        let module = project.qualified_module(0);
        for (receiver, visibility) in [
            ("Event::Quit", Visibility::Export),
            ("Event::Data", Visibility::Package),
            ("Event::Move", Visibility::Export),
            ("Event", Visibility::Private),
        ] {
            let [method] = project
                .inherent_methods(&format!("{module}::{receiver}"), "inspect")
                .collect::<Vec<_>>()[..]
            else {
                panic!("expected one method for {receiver}")
            };
            let entry = &project.functions[method];
            assert_eq!(entry.visibility, visibility);
            assert_eq!(entry.function.generics, ["T"]);
            assert_eq!(entry.function.copy_generics, ["T"]);
            let ty = &entry.function.params[0].ty;
            let ty = match &ty.kind {
                TypeKind::Pointer { inner, .. } => inner,
                _ => ty,
            };
            let TypeKind::Generic(path, args) = &ty.kind else {
                panic!("expected substituted receiver type, got {ty:?}");
            };
            assert_eq!(path.join("::"), receiver);
            assert!(matches!(&args[0].kind, TypeKind::Named(path) if path == &["T"]));
        }
    }

    #[test]
    fn keeps_concrete_instantiations_distinct_and_diagnoses_overlap() {
        let (project, diagnostics) = resolve(
            "
            enum Event<T> { Quit }
            type Word = usize;
            impl Event<bool>::Quit { fn size(self) -> i32 { 1 } }
            impl Event<Word>::Quit { fn size(self) -> i32 { 8 } }
            impl Event<u64>::Quit { fn size(self) -> i32 { 8 } }
            impl<T> Event<T>::Quit { fn size(self) -> i32 { 0 } }
            ",
        );
        let methods: Vec<_> = project
            .inherent_methods(
                &format!("{}::Event::Quit", project.qualified_module(0)),
                "size",
            )
            .collect();
        assert_eq!(methods.len(), 2);
        assert_eq!(diagnostics.len(), 2, "{diagnostics:#?}");
        for error in diagnostics {
            assert_eq!(error.code, "HUE-R009");
            assert!(error.message.contains("overlapping inherent method"));
            assert_eq!(error.related.len(), 1);
        }
    }
}
