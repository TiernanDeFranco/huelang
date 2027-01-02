use super::{Project,Target};
use crate::{
    diag::{Diagnostic, Related, Span},
    syntax::{ImplDecl, Method, Type, TypeKind},
    traits,
};
use std::collections::BTreeMap;

/// Split the syntactic grouping of variant methods before normal trait coherence.
/// Ordinary and standalone variant implementations retain their original target.
pub(super) fn split_variant_impl(
    project: &Project,
    module: usize,
    implementation: ImplDecl,
    span: Span,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<ImplDecl> {
    let record = |ty: &Type| {
        let (path, _) = traits::trait_reference(ty)?;
        project.lookup_record(module, path).ok()
    };
    let target = record(&implementation.target);
    if target.is_some_and(|id| project.variant_records.contains_key(&id)) {
        return vec![implementation];
    }
    let starts_with_enum = |ty: &Type| {
        let Some((path, _)) = traits::trait_reference(ty) else {
            return false;
        };
        let Some((_, container)) = path.split_last() else {
            return false;
        };
        !container.is_empty()
            && project
                .lookup_record(module, container)
                .is_ok_and(|id| project.enums.contains_key(&id))
    };
    let grouped = implementation
        .methods
        .iter()
        .filter_map(receiver_type)
        .any(|ty| {
            record(ty).is_some_and(|id| project.variant_records.contains_key(&id))
                || starts_with_enum(ty)
        });
    if !grouped {
        return vec![implementation];
    }
    let declaration_constraints=traits::trait_reference(&implementation.trait_ty).and_then(|(path,_)|
        match project.lookup(module,path).ok()?.0 {Target::Trait(id)=>Some(id),_=>None}
    ).is_some_and(|id|{
        let decl=&project.traits[id].declaration;
        !decl.where_predicates.is_empty()||decl.input_parameters.iter().chain(&decl.associated_parameters).any(|param|param.bound.is_some())
    });
    if declaration_constraints||!implementation.where_predicates.is_empty()||implementation.generic_parameters.iter().any(|param|param.bound.is_some()||param.default.is_some()){
        diagnostics.push(Diagnostic::error("HUE-R009","where or bounded/defaulted parameters on a grouped variant implementation need standalone variant implementations",span));
        return Vec::new();
    }
    let Some(parent) = target.filter(|id| project.enums.contains_key(id)) else {
        diagnostics.push(Diagnostic::error(
            "HUE-R009",
            "an implementation with variant receivers must target their parent enum",
            implementation.target.span,
        ));
        return Vec::new();
    };
    let parent_decl = &project.records[parent].declaration;
    let argument_keys = |ty: &Type| {
        let (_, args) = traits::trait_reference(ty)?;
        let key = |path: &[String]| project.record_key(module, path);
        args.iter()
            .map(|argument| traits::concrete_type_key(argument, &key))
            .collect::<Option<Vec<_>>>()
    };
    let target_arguments = argument_keys(&implementation.target);
    let mut groups = BTreeMap::<usize, (Type, Vec<Method>)>::new();
    let old_error_count = diagnostics.len();
    for method in implementation.methods {
        let Some(ty) = receiver_type(&method) else {
            mixed_receivers(&method, span, &parent_decl.name, diagnostics);
            continue;
        };
        let Some((path, _)) = traits::trait_reference(ty) else {
            mixed_receivers(&method, span, &parent_decl.name, diagnostics);
            continue;
        };
        let variant = match project.lookup_record(module, path) {
            Ok(id) if project.variant_records.contains_key(&id) => id,
            Err(message) if starts_with_enum(ty) => {
                diagnostics.push(Diagnostic::error("HUE-R009", message, ty.span));
                continue;
            }
            _ => {
                mixed_receivers(&method, span, &parent_decl.name, diagnostics);
                continue;
            }
        };
        let (owner, _) = project.variant_records[&variant];
        let receiver_arguments = argument_keys(ty);
        if owner != parent || target_arguments.is_none() || receiver_arguments != target_arguments {
            let mut error = Diagnostic::error(
                "HUE-R009",
                format!(
                    "variant receiver '{}' does not belong to this '{}' implementation",
                    path.join("::"),
                    parent_decl.name,
                ),
                ty.span,
            );
            error.related.push(Related {
                span: implementation.target.span,
                message: "grouped implementation target declared here".into(),
            });
            diagnostics.push(error);
            continue;
        }
        groups
            .entry(variant)
            .or_insert_with(|| (ty.clone(), Vec::new()))
            .1
            .push(method);
    }
    if diagnostics.len() != old_error_count {
        return Vec::new();
    }
    groups
        .into_values()
        .map(|(target, methods)| ImplDecl {
            associated: None,
                plain_generics: Vec::new(), plain_capacity: None,
                generic_parameters:Vec::new(),where_predicates:Vec::new(),
            trait_ty: implementation.trait_ty.clone(),
            target,
            methods,
        })
        .collect()
}

fn receiver_type(method: &Method) -> Option<&Type> {
    let first = method
        .function
        .params
        .first()
        .filter(|p| p.name == "self")?;
    Some(match &first.ty.kind {
        TypeKind::Pointer { inner, .. } => inner,
        _ => &first.ty,
    })
}

fn mixed_receivers(method: &Method, group: Span, parent: &str, diagnostics: &mut Vec<Diagnostic>) {
    let mut error = Diagnostic::error(
        "HUE-R009",
        format!(
            "every method in a grouped variant implementation needs a '{parent}::Variant' receiver"
        ),
        method.function.header,
    );
    error.related.push(Related {
        span: group,
        message: "grouped variant implementation declared here".into(),
    });
    error
        .help
        .push("Declare enum-wide methods separately.".into());
    diagnostics.push(error);
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::{LoadOptions, load_cached_with_externs};
    use super::*;
    use crate::diag::Sources;

    fn resolve(implementation: &str) -> (Project, Vec<Diagnostic>) {
        let source = format!(
            "enum Shape {{ Dot, Circle {{ radius: i32 }}, Rect(i32, i32) }}
            enum Other {{ Dot }}
            enum Event<T> {{ Quit, Data(T), Move {{ x: f32 }} }}
            type Word = usize;
            trait Measure {{ fn measure(&self) -> i32; }}
            {implementation}"
        );
        // The loader requires a file identity for unsaved snapshots.
        let anchor =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/valid/checked_lookup.hue");
        load_cached_with_externs(
            &anchor,
            &mut Sources::default(),
            None,
            &BTreeMap::new(),
            None,
            Some(source),
            LoadOptions::default(),
        )
    }

    #[test]
    fn grouped_variants_register_separate_coherence_keys() {
        let (project, diagnostics) = resolve(
            "impl Measure for Shape {
                fn measure(&self: Shape::Circle) -> i32 { self.radius }
                fn measure(&self: Shape::Rect) -> i32 { self.0 }
            }
            impl Measure for Shape::Dot { fn measure(&self) -> i32 { 0 } }
            impl Measure for Other { fn measure(&self) -> i32 { 1 } }",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let receivers: Vec<_> = project
            .scoped
            .implementations
            .iter()
            .map(|implementation| implementation.key.receiver.as_str())
            .collect();
        assert_eq!(receivers.len(), 4);
        for expected in [
            "::Shape::Circle",
            "::Shape::Rect",
            "::Shape::Dot",
            "::Other",
        ] {
            assert!(
                receivers
                    .iter()
                    .any(|receiver| receiver.ends_with(expected))
            );
        }
    }

    #[test]
    fn grouped_variants_reject_mixed_receivers_and_different_parents() {
        for (methods, message) in [
            (
                "fn measure(&self: Shape::Dot) -> i32 { 0 }
                 fn measure(&self) -> i32 { 0 }",
                "every method in a grouped variant implementation",
            ),
            (
                "fn measure(&self: Other::Dot) -> i32 { 0 }",
                "does not belong to",
            ),
        ] {
            let (project, diagnostics) =
                resolve(&format!("impl Measure for Shape {{ {methods} }}"));
            assert!(project.scoped.implementations.is_empty());
            assert!(
                diagnostics
                    .iter()
                    .any(|error| error.message.contains(message)),
                "{diagnostics:?}"
            );
        }
    }

    #[test]
    fn generic_variant_coherence_keeps_phantom_arguments_and_canonicalizes_aliases() {
        let (project, diagnostics) = resolve(
            "impl Measure for Event<Word> {
                fn measure(&self: Event<u64>::Quit) -> i32 { 0 }
                fn measure(&self: Event<u64>::Move) -> i32 { 1 }
            }
            impl Measure for Event<bool>::Quit { fn measure(&self) -> i32 { 2 } }
            impl Measure for Event<f32>::Quit { fn measure(&self) -> i32 { 3 } }",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
        let receivers: Vec<_> = project
            .scoped
            .implementations
            .iter()
            .map(|implementation| implementation.key.receiver.as_str())
            .collect();
        assert_eq!(receivers.len(), 4);
        for suffix in [
            "::Event::Quit<u64>",
            "::Event::Move<u64>",
            "::Event::Quit<bool>",
            "::Event::Quit<f32>",
        ] {
            assert!(
                receivers.iter().any(|receiver| receiver.ends_with(suffix)),
                "{receivers:?}"
            );
        }

        let (_, diagnostics) = resolve(
            "impl Measure for Event<Word>::Quit { fn measure(&self) -> i32 { 0 } }
             impl Measure for Event<u64>::Quit { fn measure(&self) -> i32 { 1 } }",
        );
        assert!(
            diagnostics
                .iter()
                .any(|error| error.code == "HUE-R009" && error.coherence.is_some()),
            "{diagnostics:#?}"
        );
    }

    #[test]
    fn grouped_generic_implementation_rejects_receiver_from_different_instantiation() {
        let (_, diagnostics) = resolve(
            "impl Measure for Event<i32> {
                fn measure(&self: Event<bool>::Quit) -> i32 { 0 }
            }",
        );
        assert!(
            diagnostics
                .iter()
                .any(|error| error.code == "HUE-R009"
                    && error.message.contains("does not belong to")),
            "{diagnostics:#?}"
        );
    }

    #[test]
    fn generic_variant_dot_calls_and_bounds_use_the_same_receiver_identity() {
        let anchor =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/valid/checked_lookup.hue");
        let check = crate::Session::check_entry_text(
            &anchor,
            crate::Settings::default(),
            &BTreeMap::new(),
            r"
                enum Event<T> { Quit, Data(T) }
                type FloatQuit = Event<f32>::Quit;
                trait Measure { fn measure(&self) -> i32 ens: [result >= 0]; }
                impl Measure for Event<f32>::Quit {
                    fn measure(&self) -> i32 ens: [result == 31] { 31 }
                }
                impl Measure for Event<bool>::Quit {
                    fn measure(&self) -> i32 { 17 }
                }
                fn score<T: Measure>(value: &T) -> i32 ens: [result >= 0] { value.measure() }
                fn main() -> i32 {
                    let single: Event<f32>::Quit = Event::Quit;
                    let flag: Event<bool>::Quit = Event::Quit;
                    let direct = (&single).measure();
                    #[assert(direct == 31)];
                    let qualified = Measure::FloatQuit::measure(&single);
                    #[assert(qualified == 31)];
                    let bounded = score(&flag);
                    #[assert(bounded >= 0)];
                    0
                }
            "
            .into(),
        );
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
        assert!(crate::native::emit_cranelift(&check, false, false).is_ok());
    }
}
