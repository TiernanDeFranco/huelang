//! Specialize one-output traits to ordinary, concrete Hue trait implementations.
//! The output is a type, not a compiler-known converter. All method bodies
//! still go through trait checking, verification and the usual backends.
use super::{Binding, Loader, Project, RecordEntry, Symbol, Target};
use crate::{
    diag::{Diagnostic, Related, Span},
    syntax::{
        AssociatedValue, ExprKind as E, ImplDecl, StructDecl, Type, TypeKind as T, Visibility,
    },
    traits::{self, Node},
};
use std::collections::{BTreeMap, BTreeSet};

type Impl = (usize, Span, Visibility, ImplDecl);
type Key = (usize, String);
type Bindings = BTreeMap<String, Type>;

#[derive(Default)]
struct Specializations {
    patterns: BTreeMap<usize, Vec<Impl>>,
    pending: BTreeSet<Key>,
    outputs: BTreeMap<Key, (usize, Type)>,
    repeated_locals: usize,
    // Only actual projections through a selected layout contribute field names.
    // This path is diagnostic context, not part of specialization identity.
    layout_path: String,
}

pub(super) fn lower(loader: &mut Loader<'_>) {
    if !loader
        .impls
        .iter()
        .any(|(_, _, _, i)| i.associated.is_some())
        && !loader
            .project
            .traits
            .iter()
            .any(|t| t.declaration.associated.is_some())
    {
        return;
    }
    let mut state = Specializations::default();
    let mut concrete = Vec::new();
    for (module, span, visibility, item) in std::mem::take(&mut loader.impls) {
        let maybe_trait = traits::trait_reference(&item.trait_ty)
            .and_then(|(path, _)| associated(&loader.project, module, path));
        let Some(def) = &item.associated else {
            if let Some(id) = maybe_trait {
                loader.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    format!(
                        "implementation must define associated type '{}'",
                        loader.project.traits[id]
                            .declaration
                            .associated
                            .as_ref()
                            .unwrap()
                    ),
                    span,
                ));
            } else {
                loader.impls.push((module, span, visibility, item));
            }
            continue;
        };
        let Some(id) = maybe_trait else {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!(
                    "expected a visible trait declaring associated type '{}'",
                    def.name
                ),
                span,
            ));
            continue;
        };
        let decl = &loader.project.traits[id].declaration;
        if decl.associated.as_ref() != Some(&def.name)
            || !matches!(&item.trait_ty.kind, T::Named(_))
            || !visibility.is_private()
        {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!(
                    "use an unscoped impl of '{}' and define type '{}'",
                    decl.name,
                    decl.associated.as_ref().unwrap()
                ),
                span,
            ));
            continue;
        }
        let mut names = BTreeSet::new();
        if def.generics.iter().any(|name| {
            name == "Self"
                || name == &def.name
                || traits::is_named_concrete(name)
                || !names.insert(name)
        }) {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "duplicate or reserved implementation parameter",
                span,
            ));
            continue;
        }
        if let Some(n) = &def.capacity
            && (names.contains(n)
                || n == &def.name
                || n == "Self"
                || !matches!(&item.target.kind,T::ArrayParam(_,name) if name==n))
        {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "an extent parameter must be distinct and bind the outer fixed-array length",
                span,
            ));
            continue;
        }
        if def.generics.is_empty() {
            concrete.push((id, module, item.target.clone(), span));
        }
        state
            .patterns
            .entry(id)
            .or_default()
            .push((module, span, visibility, item));
    }
    for (id, module, ty, span) in concrete {
        state.project(loader, module, id, ty, span);
    }
    for i in 0..loader.project.type_aliases.len() {
        let (module, _, mut ty) = loader.project.type_aliases[i].clone();
        traits::visit_type(&mut ty, &mut |n| state.rewrite(loader, module, n));
        loader.project.type_aliases[i].2 = ty;
    }
    for i in 0..loader.project.records.len() {
        let module = loader.project.records[i].module;
        let mut fields = loader.project.records[i].declaration.fields.clone();
        for field in &mut fields {
            traits::visit_type(&mut field.ty, &mut |n| state.rewrite(loader, module, n));
        }
        loader.project.records[i].declaration.fields = fields;
    }
    let mut functions = std::mem::take(&mut loader.project.functions);
    for entry in &mut functions {
        traits::visit_function(&mut entry.function, |n| {
            state.rewrite(loader, entry.module, n)
        });
    }
    export_adapters(loader, &mut state, &mut functions);
    loader.project.functions = functions;
}

fn associated(p: &Project, module: usize, path: &[String]) -> Option<usize> {
    let (Target::Trait(id), _) = p.lookup(module, path).ok()? else {
        return None;
    };
    p.traits[id].declaration.associated.as_ref().map(|_| id)
}

fn key(p: &Project, m: usize, t: &Type) -> Option<String> {
    traits::concrete_type_key(t, &|path| p.record_key(m, path))
}

/// Bind an unspellable name to an already resolved record. A type argument
/// from another package must keep its identity, even under a local alias.
fn bind_record(p: &mut Project, module: usize, id: usize) -> String {
    let name = format!("<associated record {id}>");
    let span = p.records[id].span;
    p.modules[module]
        .names
        .entry(name.clone())
        .or_insert(Binding {
            span,
            visibility: Visibility::Private,
            symbol: Symbol::Definition(Target::Record(id)),
        });
    name
}

fn rebind(p: &mut Project, from: usize, to: usize, ty: Type) -> Type {
    // Expand aliases while they are still meaningful in their home module.
    // Bound total work as well as depth for alias trees, not just cycles.
    fn expand(p: &mut Project, from: usize, to: usize, mut ty: Type, left: &mut usize) -> Type {
        traits::visit_type(&mut ty, &mut |n| {
            let Node::Ty(t) = n else { return };
            if let T::Named(path) = &t.kind
                && let Some((owner, value)) = p.lookup_alias(from, path)
            {
                if *left == 0 {
                    t.kind = T::Error;
                    return;
                }
                *left -= 1;
                t.kind = expand(p, owner, to, value.clone(), left).kind;
            } else if from != to
                && let T::Named(path) | T::Generic(path, _) = &mut t.kind
                && let Ok(id) = p.lookup_record(from, path)
            {
                *path = vec![bind_record(p, to, id)];
            }
        });
        ty
    }
    expand(p, from, to, ty, &mut 64)
}

fn unify(
    p: &Project,
    m: usize,
    pattern: &Type,
    source: usize,
    actual: &Type,
    names: &[String],
    args: &mut Bindings,
) -> bool {
    let mut child = |pat: &Type, ty: &Type| unify(p, m, pat, source, ty, names, args);
    match (&pattern.kind, &actual.kind) {
        (T::Named(path), _) if path.len() == 1 && names.contains(&path[0]) => {
            match args.get(&path[0]) {
                Some(old) => key(p, source, old) == key(p, source, actual),
                None => {
                    args.insert(path[0].clone(), actual.clone());
                    true
                }
            }
        }
        (T::Option(a), T::Option(b)) => child(a, b),
        (T::ArrayParam(a, _), T::InlineArray(b, _)) => child(a, b),
        (T::InlineArray(a, n), T::InlineArray(b, k)) => n == k && child(a, b),
        (T::Tuple(a), T::Tuple(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| child(a, b))
        }
        (T::Generic(x, a), T::Generic(y, b)) => {
            p.record_key(m, x)
                .is_some_and(|k| Some(k) == p.record_key(source, y))
                && a.len() == b.len()
                && a.iter().zip(b).all(|(a, b)| child(a, b))
        }
        _ => key(p, m, pattern).is_some_and(|k| Some(k) == key(p, source, actual)),
    }
}

impl Specializations {
    fn rewrite(&mut self, loader: &mut Loader<'_>, module: usize, node: Node<'_>) {
        match node {
            Node::Ty(t) => {
                if let T::Generic(path, args) = &t.kind
                    && let Some((name, trait_path)) = path.split_last()
                    && let [arg] = args.as_slice()
                    && !trait_path.is_empty()
                    && let Some(id) = associated(&loader.project, module, trait_path)
                    && loader.project.traits[id].declaration.associated.as_ref() == Some(name)
                {
                    t.kind = self.project(loader, module, id, arg.clone(), t.span).kind;
                }
            }
            Node::Expr(e) => {
                if let E::TraitMethodPath(call) = &mut e.kind
                    && let [arg] = call.arguments.as_slice()
                    && call.target.is_none()
                    && let Some(id) = associated(&loader.project, module, &call.trait_path)
                {
                    call.target = key(&loader.project, module, arg);
                    call.arguments = vec![self.project(loader, module, id, arg.clone(), e.span)];
                }
            }
        }
    }

    fn project(
        &mut self,
        loader: &mut Loader<'_>,
        source: usize,
        id: usize,
        ty: Type,
        span: Span,
    ) -> Type {
        let mut ty = rebind(&mut loader.project, source, source, ty);
        let error = Type {
            kind: T::Error,
            span,
        };
        let name = &loader.project.traits[id].declaration.name;
        let mut nodes = 0;
        traits::visit_type(&mut ty, &mut |_| nodes += 1);
        if nodes > 512 {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!("excessive type expansion for {name}"),
                span,
            ));
            return error;
        }
        let Some(receiver) = key(&loader.project, source, &ty) else {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!("'{name}' needs a concrete implementing type"),
                span,
            ));
            return error;
        };
        let k = (id, receiver.clone());
        if let Some((owner, output)) = self.outputs.get(&k) {
            return rebind(&mut loader.project, *owner, source, output.clone());
        }
        if self.pending.len() >= 32 || self.outputs.len() >= 1024 || self.pending.contains(&k) {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!(
                    "cyclic or excessive associated type specialization: {name} for {receiver}"
                ),
                span,
            ));
            return error;
        }
        let mut matches = self
            .patterns
            .get(&id)
            .into_iter()
            .flatten()
            .filter_map(|item| {
                let def = item.3.associated.as_ref()?;
                let mut args = Bindings::new();
                (unify(
                    &loader.project,
                    item.0,
                    &item.3.target,
                    source,
                    &ty,
                    &def.generics,
                    &mut args,
                ) && args.len() == def.generics.len())
                .then_some((item, args))
            });
        let Some((item, mut args)) = matches.next() else {
            self.outputs.insert(k, (source, error.clone()));
            let mut diagnostic = Diagnostic::error(
                "HUE-R009",
                format!("no implementation of {name} for {receiver}"),
                span,
            );
            if loader.project.qualified_trait(id) == "std::ffi::CRepr" {
                if !self.layout_path.is_empty() {
                    diagnostic
                        .reason
                        .push(format!("CRepr field path: {}", self.layout_path));
                }
                if ty.span != span {
                    diagnostic.related.push(Related {
                        span: ty.span,
                        message: "this type needs its own C representation".into(),
                    });
                }
                diagnostic.help.push(match &ty.kind {
                    T::Owner(_) | T::HeapArray(_) =>
                        "Keep ownership in Hue. Expose a handle with an explicit lifetime, or use a call-scoped view for a supported import.".into(),
                    T::Slice(_) | T::Pointer { .. } =>
                        "A borrowed view needs a call-scoped import; return a by-value copy or an explicit handle instead.".into(),
                    T::Named(path) if loader.project.lookup_record(source, path).is_ok() =>
                        format!("Implement std::ffi::CRepr for {receiver} with a by-value Repr, to_c, from_c and inactive_c."),
                    _ => "Use a supported by-value representation or implement std::ffi::CRepr for a local wrapper type.".into(),
                });
            }
            loader.diagnostics.push(diagnostic);
            return error;
        };
        if matches.next().is_some() {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!("overlapping implementations of {name} for {receiver}"),
                span,
            ));
            return error;
        }
        let (module, decl_span, visibility, mut item) = item.clone();
        let def = *item.associated.take().unwrap();
        let T::Named(path) = item.trait_ty.kind.clone() else {
            unreachable!()
        };
        let extent = match (&def.capacity, &ty.kind) {
            (Some(name), T::InlineArray(_, n)) if (1..=256).contains(n) => {
                Some((name.as_str(), *n))
            }
            (Some(_), _) => {
                loader.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "fixed-array specialization needs 1 to 256 elements (verification budget)",
                    span,
                ));
                return error;
            }
            _ => None,
        };
        let specialize_length = |ty: &mut Type| {
            if let T::ArrayParam(inner, param) = &ty.kind
                && let Some((name, n)) = extent
                && name == param
            {
                ty.kind = T::InlineArray(inner.clone(), n);
            }
        };
        let initial_errors = loader.diagnostics.len();
        self.pending.insert(k.clone());
        for value in args.values_mut() {
            *value = rebind(&mut loader.project, source, module, value.clone());
        }
        item.target = rebind(&mut loader.project, source, module, ty);
        let mut substitute = |ty: &mut Type, field: Option<&str>| {
            let mark = self.layout_path.len();
            if let Some(field) = field {
                if mark == 0 {
                    self.layout_path.push_str(&def.name);
                }
                self.layout_path.push('.');
                self.layout_path.push_str(field);
                let mut element = &ty.kind;
                while let T::InlineArray(inner, _) | T::ArrayParam(inner, _) = element {
                    self.layout_path.push_str("[]");
                    element = &inner.kind;
                }
            }
            traits::visit_type(ty, &mut |node| {
                if let Node::Ty(t) = node {
                    specialize_length(t);
                    if let T::Named(p) = &t.kind {
                        match p.as_slice() {
                            [param] if args.contains_key(param) => {
                                t.kind = args[param].kind.clone()
                            }
                            [param, output] if output == &def.name && args.contains_key(param) => {
                                t.kind = self
                                    .project(loader, module, id, args[param].clone(), span)
                                    .kind;
                            }
                            [s] if s == "Self" => t.kind = item.target.kind.clone(),
                            _ => {}
                        }
                    }
                    self.rewrite(loader, module, Node::Ty(t));
                }
            });
            self.layout_path.truncate(mark);
        };
        let output = match def.value {
            AssociatedValue::Type(mut value) => {
                substitute(&mut value, None);
                value
            }
            AssociatedValue::CLayout(mut fields) => {
                for f in &mut fields {
                    substitute(&mut f.ty, Some(&f.name));
                }
                let index = loader.project.records.len();
                let signature = format!("{}:{receiver}", loader.project.qualified_trait(id));
                let hash = blake3::hash(signature.as_bytes()).to_hex();
                let tag = format!("HueLayout_{}", &hash[..24]);
                loader.project.records.push(RecordEntry {
                    module,
                    span: decl_span,
                    visibility: Visibility::Export,
                    declaration: StructDecl {
                        name: tag,
                        invariants: Vec::new(),
                        generics: vec![],
                        capacity_param: None,
                        c_layout: true,
                        minimum_align: None,
                        fields,
                    },
                });
                Type {
                    kind: T::Named(vec![bind_record(&mut loader.project, module, index)]),
                    span: decl_span,
                }
            }
        };
        if loader.diagnostics.len() != initial_errors {
            self.pending.remove(&k);
            self.outputs.insert(k, (module, error.clone()));
            return error;
        }
        self.outputs.insert(k.clone(), (module, output.clone()));
        item.trait_ty.kind = T::Generic(path, vec![output.clone()]);
        args.insert(def.name.clone(), output.clone());
        // A method may project unrelated values outside its associated layout.
        let enclosing_path = std::mem::take(&mut self.layout_path);
        for method in &mut item.methods {
            traits::visit_function(&mut method.function, |node| match node {
                Node::Ty(t) => {
                    specialize_length(t);
                    if let T::Named(p) = &t.kind
                        && let [param] = p.as_slice()
                        && let Some(value) = args.get(param)
                    {
                        t.kind = value.kind.clone();
                    }
                    self.rewrite(loader, module, Node::Ty(t));
                }
                Node::Expr(e) => {
                    if let E::RepeatLocal(local, param) = &e.kind
                        && let Some((name, count)) = extent
                        && param == name
                    {
                        // Materialize only references to a local. An initializer with
                        // side effects must never be evaluated multiple times.
                        self.repeated_locals += count;
                        if self.repeated_locals > 65536 {
                            loader.diagnostics.push(Diagnostic::error(
                                "HUE-R009",
                                "array specialization exceeds the repeated-local budget",
                                span,
                            ));
                            e.kind = E::Error;
                        } else {
                            e.kind = E::Array(vec![
                                crate::syntax::Expr {
                                    kind: E::Path(vec![local.clone()]),
                                    span: e.span
                                };
                                count
                            ]);
                        }
                    }
                    if let E::Record(p, _) = &mut e.kind
                        && p.as_slice() == [def.name.as_str()]
                        && let T::Named(actual) = &output.kind
                    {
                        p.clone_from(actual);
                    }
                    self.rewrite(loader, module, Node::Expr(e));
                }
            });
        }
        self.layout_path = enclosing_path;
        self.pending.remove(&k);
        loader.impls.push((module, decl_span, visibility, item));
        rebind(&mut loader.project, module, source, output)
    }
}

// This is the single standard protocol used for automatic native returns.
// Container names, tags and payload policies belong to the Hue impls.
pub(super) fn protocol_path() -> Vec<String> {
    ["std", "ffi", "CRepr"].map(String::from).into()
}

pub(super) fn may_need_protocol(f: &crate::syntax::Function) -> bool {
    f.ffi
        .as_ref()
        .is_some_and(|ffi| ffi.export && !ffi.trusted_caller)
        && f.foreign.is_none()
        && f.generics.is_empty()
        && f.trait_bound.is_none()
        && f.ret.as_ref().is_some_and(|ty| match &ty.kind {
            T::Named(path) => {
                path.as_slice() == ["bool"]
                    || !matches!(path.as_slice(),[name] if traits::is_named_concrete(name))
            }
            T::Unit
            | T::Error
            | T::Pointer { .. }
            | T::RawPointer { .. }
            | T::Owner(_)
            | T::HeapArray(_)
            | T::Slice(_)
            | T::Function { .. } => false,
            _ => true,
        })
}

/// Keep the original Hue function, including its result contracts, as the
/// sole source-level binding. Only the synthetic adapter owns the C symbol.
/// Its body is checked as ordinary Hue, including the native export checks
/// on the combined effects of the implementation and the selected encoder.
fn export_adapters(
    loader: &mut Loader<'_>,
    state: &mut Specializations,
    functions: &mut Vec<super::FunctionEntry>,
) {
    use crate::syntax::{AllocationEffect, Block, Expr, TraitMethodPath};
    use std::sync::Arc;
    let path = protocol_path();
    let base = functions.len();
    let mut adapters = Vec::new();
    for (original_id, entry) in functions.iter_mut().enumerate() {
        let module = entry.module;
        if !may_need_protocol(&entry.function) {
            continue;
        }
        let Some(id) = associated(&loader.project, module, &path) else {
            continue;
        };
        let result = rebind(
            &mut loader.project,
            module,
            module,
            entry.function.ret.clone().unwrap(),
        );
        // Do not adapt scalars, imported C type names or direct layout
        // records, including aliases and explicit associated projections.
        if let T::Named(p) = &result.kind
            && p.as_slice() != ["bool"]
        {
            let Ok(record) = loader.project.lookup_record(module, p) else {
                continue;
            };
            if loader.project.records[record].declaration.c_layout {
                continue;
            }
        }
        let span = result.span;
        let Some(receiver) = key(&loader.project, module, &result) else {
            continue;
        };
        state.layout_path = format!("{}.return", entry.function.name);
        let projected = state.project(loader, module, id, result, span);
        state.layout_path.clear();
        if matches!(projected.kind, T::Error) {
            continue;
        }
        let mut adapter = entry.clone();
        let original = &mut entry.function;
        if !original.requires.is_empty() || !original.ensures.is_empty() {
            // Preserve this fact before erasing logical postconditions. A C ABI
            // contract cannot silently describe the adapter as unconstrained.
            loader
                .project
                .projected_contract_exports
                .insert(base + adapters.len());
        }
        original.ffi = None;
        let f = &mut adapter.function;
        let native = f.ffi.as_mut().unwrap();
        native.symbol.get_or_insert_with(|| original.name.clone());
        f.name = format!("<native return of {}>", original.name);
        adapter.visibility = Visibility::Private;
        f.ret = Some(projected.clone());
        // Postconditions and costs refer to the logical result, not its C
        // representation. The original function retains and proves both.
        f.ensures.clear();
        f.cost = None;
        let alias = format!("<export source {original_id}>");
        loader.project.modules[module].names.insert(
            alias.clone(),
            Binding {
                span: entry.span,
                visibility: Visibility::Private,
                symbol: Symbol::Definition(Target::Function(original_id)),
            },
        );
        let args = f
            .params
            .iter()
            .map(|p| Expr {
                kind: E::Path(vec![p.name.clone()]),
                span: p.span,
            })
            .collect();
        let invoke = Expr {
            kind: E::Call(
                Box::new(Expr {
                    kind: E::Path(vec![alias]),
                    span,
                }),
                args,
                f.allocation,
            ),
            span,
        };
        let encode = Expr {
            kind: E::TraitMethodPath(TraitMethodPath {
                trait_path: path.clone(),
                arguments: vec![projected],
                target: Some(receiver),
                method: "to_c".to_owned(),
            }),
            span,
        };
        f.body = Arc::new(Block {
            stmts: vec![],
            tail: Some(Box::new(Expr {
                kind: E::Call(Box::new(encode), vec![invoke], AllocationEffect::Free),
                span,
            })),
            span: original.body.span,
        });
        if let Some(headers) = loader.project.c_header_functions.remove(&original_id) {
            loader
                .project
                .c_header_functions
                .insert(base + adapters.len(), headers);
        }
        adapters.push(adapter);
    }
    functions.extend(adapters);
}
