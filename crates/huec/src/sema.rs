use crate::{
    diag::{Diagnostic, Related, Span},
    ffi::{self, CAbi, CScalar, ForeignSignature, ForeignTrust},
    generics,
    ir::{
        self, Expr, ExprKind as K, Function, Instr, InstrKind as I, Int, Local, SharedOp,
        SharingMode, Signature, SlotOp, Terminator as T, Type, record_cost,
    },
    resolve::{BoundFunction, Project, StandardItem, TraitLookupError},
    syntax::{self as ast, AllocationEffect, AssignOp, BinOp, ExprKind as E, StmtKind as S, UnOp},
};
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

mod adts;
mod contracts;
mod data_stack_capacity;
mod existential;
mod frames;
pub(crate) mod provider_effects;
mod hash_map;
mod invariants;
mod numeric_literal;
mod iteration;
mod option_variants;
mod owned_string;
mod range;
mod resources;
mod staged_control;
mod staged_generics;
mod statics;
mod typed_store;
mod variant_dispatch;
mod variant_methods;

#[derive(Default)]
pub(crate) struct TypeCache {
    c_abi: CAbi,
    bodies: HashMap<usize, CachedBody>,
    staged: crate::verify::StageCache,
    pub(crate) disk_hits: usize,
    pub(crate) body_lowering_workers: usize,
}

impl TypeCache {
    pub(crate) fn inventory(&self) -> (usize, usize) {
        (self.bodies.len(), self.staged.len())
    }
}

struct CachedBody {
    ast: ast::Function,
    ir: Arc<Function>,
    dependencies: BodyDependencies,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct BodyDependencies {
    module_allocator: ir::AllocatorMode,
    allocator_refs: Vec<(Vec<String>, ir::AllocatorMode)>,
    witness: Option<Box<crate::resolve::BoundInstance>>,
    callees: Vec<CachedCall>,
    types: BTreeMap<Vec<String>, TypeDependency>,
    c_constants: BTreeMap<(usize, Vec<String>), (Int, i128)>,
    static_refs: BTreeMap<(usize, Vec<String>), Arc<ir::Static>>,
    variants: BTreeMap<(usize, Vec<String>), (usize, usize, Type)>,
    restricted_fields: BTreeSet<(usize, usize, ast::Visibility, bool)>,
    trait_queries:BTreeSet<(usize,Vec<String>,String,Vec<String>,bool)>,
}

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum TypeDependency {
    Record(Type),
    CAlias(Type),
    Trait(existential::Interface),
    Standard(StandardItem),
    Parameter(usize),
    Denied(String),
}

#[derive(serde::Serialize, serde::Deserialize)]
enum CallPath {
    Named(Vec<String>),
    Trait(Box<ast::TraitMethodPath>),
    Bound {
        path: Vec<String>,
        receiver: Box<Type>,
    },
    Witness(String),
    WitnessLocal { index:usize, method:String },
    BoundPair { path:Vec<String>, first:Box<Type>, second:Box<Type>, first_impl:usize, second_impl:usize },
    Dot {
        method: String,
        receiver: Box<Type>,
    },
    Iteration {
        step: iteration::Step,
        receiver: Box<Type>,
    },
    Inherent {
        method: String,
        receiver: Box<Type>,
    },
    Existential {
        trait_id: usize,
        receiver: String,
        method: String,
    },
    Value {
        path: Vec<String>,
        arguments: Vec<Option<Type>>,
    },
    AssociatedRecord {
        path: Box<ast::TraitMethodPath>,
        permutation: Vec<usize>,
        actual: Vec<Type>,
    },
    MethodBound {
        method: String, receiver: Box<Type>, input: Box<Type>,
        outer: crate::resolve::BoundMethodOwner, inner: usize, input_index: usize, forwarded_local:Option<usize>,
    },
}

impl CallPath {
    fn lookup(&self, project: &Project, signatures: &[Signature], caller: usize) -> Option<usize> {
        let entry = &project.functions[caller];
        let module = entry.module;
        match self {
            Self::Named(path) => project.lookup_function(module, path).ok(),
            Self::Value { path, arguments } => {
                let n = project.infer_value_extent(module, path, arguments).ok()?;
                let mut selected = path.clone();
                selected.push(ast::value_member(&n));
                project.lookup_function(module, &selected).ok()
            }
            Self::Trait(path) => project.lookup_explicit_trait_method(module, path).ok(),
            Self::MethodBound {method,receiver,input,outer,inner,input_index,forwarded_local} => {
                if !matches!(variant_methods::inherent_target(project,signatures,module,caller,receiver,method),Ok(None)){
                    return None;
                }
                let Some(crate::resolve::DotSelection::Bound(template))=dot_selection(project,signatures,caller,receiver,method).ok()? else{return None;};
                let forward=match forwarded_local {
                    Some(local)=>{
                        let witness=entry.bound_instance.as_ref()?.secondary.as_ref()?;
                        if witness.method_input!=Some(*local) || &signatures[caller].params.get(*local)?.ty!=input.as_ref(){return None;}
                        Some(witness.implementation)
                    },None=>None,
                };
                let selected=bound_method_instance(project,signatures,caller,template,receiver,input,forward).ok()??;
                let current=&project.bound_methods[template];
                let witness=project.functions[selected].bound_instance.as_ref()?;
                (current.outer==*outer && current.input_index==*input_index && witness.implementation==*inner).then_some(selected)
            }
            Self::AssociatedRecord {path,permutation,actual} => {
                let (id,current)=project.inherent_generic_associated(module,caller,path,actual).ok()?;
                (current==*permutation).then_some(id)
            }
            Self::Bound { path, receiver } => {
                let template = project.lookup_bound_function(module, path)?;
                bound_call_target(project, signatures, caller, template, receiver).ok()?
            }
            Self::BoundPair {path,first,second,first_impl,second_impl}=>{
                let template=project.lookup_bound_function(module,path)?;
                let id=bound_pair_target(project,signatures,caller,template,first,second).ok()??;
                let a=project.functions[id].bound_instance.as_ref()?;let b=a.secondary.as_ref()?;
                (a.implementation==*first_impl && b.implementation==*second_impl).then_some(id)
            }
            Self::WitnessLocal {index,method}=>{
                let a=entry.bound_instance.as_ref()?;let b=a.secondary.as_ref()?;
                let witness=if a.method_input==Some(*index){a.as_ref()}else if b.method_input==Some(*index){b.as_ref()}else{return None;};
                witness.methods.get(method).copied().filter(|&id|project.method_denial(module,id).is_none())
            }
            Self::Witness(method) => entry
                .bound_instance
                .as_ref()?
                .methods
                .get(method)
                .copied()
                .filter(|&id| project.method_denial(module, id).is_none()),
            Self::Dot { method, receiver } => {
                if !matches!(
                    variant_methods::inherent_target(project, signatures, module, caller, receiver, method),
                    Ok(None)
                ) {
                    return None;
                }
                dot_call_target(project, signatures, caller, receiver, method).ok()?
            }
            Self::Iteration { step, receiver } => {
                iteration::call_target(project, signatures, caller, receiver, *step).ok()?
            }
            Self::Inherent { method, receiver } => {
                variant_methods::inherent_target(project, signatures, module, caller, receiver, method)
                    .ok()??
                    .id
                    .into()
            }
            Self::Existential {
                trait_id,
                receiver,
                method,
            } => project
                .lookup_existential_method(module, *trait_id, receiver, method)
                .ok(),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CachedCall {
    path: CallPath,
    id: usize,
    params: Vec<Type>,
    type_params: usize,
    foreign: Option<ForeignSignature>,
    result: Type,
    allocation: AllocationEffect,
}

pub fn lower(project: &Project) -> (Vec<Signature>, Vec<Function>, Vec<Diagnostic>) {
    let (signatures, functions, diagnostics, _, _) =
        lower_cached(project, &mut TypeCache::default(), false, None, 1);
    (
        signatures,
        functions.into_iter().map(Arc::unwrap_or_clone).collect(),
        diagnostics,
    )
}

/// Layouts for source records whose C representation passed semantic checks.
pub fn c_layouts(project: &Project) -> BTreeMap<(usize, String), ffi::CLayout> {
    record_types(project, &mut Vec::new())
        .into_iter()
        .zip(&project.records)
        .filter_map(|(ty, entry)| {
            let Type::Record(record) = ty else {
                return None;
            };
            Some((
                (entry.module, entry.declaration.name.clone()),
                record.c_layout.clone()?,
            ))
        })
        .collect()
}

pub(crate) fn empty_staged_metadata() -> staged_generics::Metadata {
    staged_generics::Metadata {
        entries: Vec::new(),
        records: Vec::new(),
        templates: BTreeSet::new(),
    }
}

pub(crate) fn lower_cached(
    project: &Project,
    cache: &mut TypeCache,
    retain: bool,
    shared: Option<&std::path::Path>,
    jobs: usize,
) -> (
    Vec<Signature>,
    Vec<Arc<Function>>,
    Vec<Diagnostic>,
    usize,
    staged_generics::Metadata,
) {
    if cache.c_abi != project.c_abi {
        *cache = TypeCache {
            c_abi: project.c_abi,
            ..TypeCache::default()
        };
    }
    let mut errors = Vec::new();
    let records = record_types(project, &mut errors);
    // Check Copy using actual typed, resolved layouts on every pass, not a
    // source spelling or potentially stale cached function proof.
    for (module,ty,name,span) in &project.associated_copy_checks {
        let actual=resolved_type(ty,&mut errors,project,*module,&records,&[],&mut BTreeMap::new());
        if actual!=Type::Error&&!actual.is_copy() {
            errors.push(Diagnostic::error("HUE-T002",format!("{name} violates declared Copy bound"),*span));
        }
    }
    for (module, _, ty) in &project.type_aliases {
        resolved_type(
            ty,
            &mut errors,
            project,
            *module,
            &records,
            &[],
            &mut BTreeMap::new(),
        );
    }
    if !project.statics.is_empty() {
        let definitions = statics::definitions(project, &records, &mut errors);
        let _ = project.typed_statics.set(definitions);
    }
    let has_mutable_statics = project.statics.iter().any(|item| item.declaration.mutable);
    for template in project
        .bound_functions
        .iter()
        .filter(|template| template.instances.is_empty() && template.pair_instances.is_empty())
    {
        let f = &template.function;
        let mut dependencies = BTreeMap::new();
        let mut abstract_params = f.generics.clone();
        for ty in f.params.iter().map(|param| &param.ty).chain(f.ret.as_ref()) {
            let ty=project.abstract_bound_signature_type(template,ty.clone(),&mut abstract_params,&mut errors);
            resolved_type(
                &ty,
                &mut errors,
                project,
                template.module,
                &records,
                &abstract_params,
                &mut dependencies,
            );
        }
    }
    // Typed selection identity, not the generated function name. A
    // candidate's body effect is verified before it becomes a no-heap fact.
    let provider_candidates: BTreeSet<usize>=project.providers.iter()
        .flat_map(|provider|provider.implementations.iter().filter_map(|(&index,&id)|
            (provider.declaration.methods[index].function.allocation==AllocationEffect::MayAllocate
                && project.functions[id].function.allocation==AllocationEffect::Free).then_some(id)))
        .collect();
    let mut foreign_symbols = BTreeMap::new();
    let mut signatures: Vec<_> = project
        .functions
        .iter()
        .enumerate()
        .map(|(id, entry)| {
            let f = &entry.function;
            if f.async_contract.is_some() {
                errors.push(Diagnostic::error(
                    "HUE-A001",
                    "This async declaration could not be lowered",
                    f.header,
                ));
            }
            let bound_receiver = entry.bound_instance.as_ref().map(|instance| {
                resolved_type(
                    &instance.receiver,
                    &mut errors,
                    project,
                    instance.receiver_module,
                    &records,
                    &[],
                    &mut BTreeMap::new(),
                )
            });
            let second_receiver=entry.bound_instance.as_ref().and_then(|instance|instance.secondary.as_ref()).map(|instance|
                resolved_type(&instance.receiver,&mut errors,project,instance.receiver_module,&records,&[],&mut BTreeMap::new()));
            let function_type = |ty: &ast::Type, errors: &mut Vec<Diagnostic>| {
                let resolved = resolved_type(
                    ty,
                    errors,
                    project,
                    entry.module,
                    &records,
                    &f.generics,
                    &mut BTreeMap::new(),
                );
                substitute_bound_receiver(substitute_bound_receiver(resolved, bound_receiver.as_ref()),second_receiver.as_ref())
            };
            if !f.ensures.is_empty()
                && let Some(parameter) = f.params.iter().find(|p| p.name == "result")
            {
                errors.push(Diagnostic::error(
                    "HUE-T012",
                    "postconditions reserve result for the returned value; rename this parameter",
                    parameter.span,
                ));
            }
            let mut names = BTreeSet::new();
            for (index, name) in f.generics.iter().enumerate() {
                if !(index==0&&bound_receiver.is_some() || index==1&&second_receiver.is_some()) && !f.copy_generics.contains(name) {
                    errors.push(Diagnostic::error(
                        "HUE-T015",
                        format!("type parameter '{name}' needs a Copy bound in this frontend"),
                        f.header,
                    ));
                }
                if !names.insert(name)
                    || crate::traits::is_named_concrete(name)
                    || matches!(name.as_str(), "Option" | "Self")
                {
                    errors.push(Diagnostic::error(
                        "HUE-T015",
                        format!("duplicate or reserved type parameter '{name}'"),
                        f.header,
                    ));
                }
            }
            let mut signature = Signature {
                generated_thread_copy: matches!(f.origin, ast::FunctionOrigin::ThreadCopyBridge(_)),
                provider_allocation: if provider_candidates.contains(&id) {ir::ProviderAllocation::Candidate} else {ir::ProviderAllocation::None},
                trait_handle_contract: ir::TraitHandleContract::None,
                trait_memory_contract: ir::TraitMemoryContract::None,
                unavailable_effect_closers: Vec::new(),
                name: f.name.clone(),
                foreign: None,
                ffi: None,
                type_params: f.generics.len().saturating_sub(usize::from(bound_receiver.is_some())+usize::from(second_receiver.is_some())),
                allocation: entry.trait_allocation.unwrap_or(f.allocation),
                body_allocation: f.allocation,
                declaration: f.header,
                params: f
                    .params
                    .iter()
                    .map(|p| Local {
                        name: p.name.clone(),
                        ty: function_type(&p.ty, &mut errors),
                        mutable: p.mutable,
                        span: p.span,
                    })
                    .collect(),
                ret: f
                    .ret
                    .as_ref()
                    .map_or(Type::Unit, |ty| function_type(ty, &mut errors)),
                span: f.body.span,
                requires: Vec::new(),
                inferred_requirement: false,
                inferred_origins: Vec::new(),
                call_write_footprint: None,
                permission_frame: None,
                call_permissions: None,
                call_memory: None,
                dispatch_ready: false,
                static_effects: None,
                starts_program: has_mutable_statics && project.is_runtime_entry(entry),
                mutable_statics: has_mutable_statics,
                ensures: Vec::new(),
                declared_ensures: entry
                    .trait_ensures
                    .or_else(|| entry.bound_instance.as_ref().map(|_| f.ensures.len())),
            };
            if (signature.ret.contains_subset_reference()||signature.params.iter().any(|p|p.ty.contains_subset_reference()))
                && (!f.generics.is_empty()||!f.value_params.is_empty()||entry.bound_instance.is_some()
                    ||entry.trait_contract.is_some()||f.trait_bound.is_some()||f.second_trait_bound.is_some()
                    ||f.origin!=ast::FunctionOrigin::Authored||f.ffi.is_some()||f.foreign.is_some()){
                errors.push(Diagnostic::error("HUE-T016","Shared enum subset references require an ordinary monomorphic Hue function",f.header));
            }
            // The generated bridge uses inline storage through 128 bytes
            // (INLINE_BLOCK_BYTES in std/thread/channel.c). Larger copies
            // must participate in Hue's ordinary allocation effect checks.
            if signature.generated_thread_copy
                && let Some(Local { ty: Type::Ptr { inner, .. }, .. }) = signature.params.get(2)
                && crate::layout::value(inner).is_some_and(|l| l.size > 128)
            {
                signature.allocation = AllocationEffect::MayAllocate;
                signature.body_allocation = AllocationEffect::MayAllocate;
            }
            if signature.ret.contains_data_array() {
                errors.push(data_stack_position(signature.declaration));
            }
            for parameter in &signature.params {
                if parameter.ty.contains_data_array() {
                    errors.push(data_stack_position(parameter.span));
                }
            }
            if let Some(interface) = &f.ffi {
                let selected=project.thread_copy_adapter().filter(|_|signature.generated_thread_copy);
                let symbol=selected.map(|(_,_,s)|s).unwrap_or_else(||interface.symbol.as_deref().unwrap_or(&f.name));
                if signature.generated_thread_copy && (selected.is_none() || f.foreign.is_none())
                    || !signature.generated_thread_copy && symbol=="hue_std_thread_dispatch_copy"
                {
                    errors.push(Diagnostic::error("HUE-F019", "Reserved thread payload bridge", f.header));
                }
                if !valid_ffi_symbol(symbol) {
                    errors.push(Diagnostic::error(
                        "HUE-F019",
                        "FFI symbols must be ASCII C identifiers",
                        f.header,
                    ));
                }
                let library = interface.library.as_ref().and_then(|source| {
                    let library = ffi::FfiLibrary::parse(source, project.c_abi);
                    if library.is_none() {
                        let mut error = Diagnostic::error(
                            "HUE-F019",
                            format!("Unsupported FFI library name '{source}' for this target"),
                            f.header,
                        );
                        error.help.push("Use a linker library name or a supported target library basename. Configure search paths in the package or at build time.".into());
                        errors.push(error);
                    }
                    library
                });
                if (f.foreign.is_some() || interface.export)
                    && !project.is_generated_c_function(id)
                    // Each private typed block has a distinct Hue signature.
                    // The native queue sees the same erased byte-copy ABI.
                    && !signature.generated_thread_copy
                    && let Some(previous) = foreign_symbols.insert(symbol, f.header)
                {
                    let mut diagnostic = Diagnostic::error(
                        "HUE-F001",
                        format!("FFI symbol '{symbol}' has more than one declaration"),
                        f.header,
                    );
                    diagnostic.related.push(Related {
                        span: previous,
                        message: "Other declaration here".into(),
                    });
                    diagnostic.help.push("Declare the native symbol in one module and import it where needed.".into());
                    errors.push(diagnostic);
                }
                signature.ffi = Some(Box::new(ffi::FfiInterface {
                    symbol: symbol.into(),
                    library,
                    abi: interface.abi,
                    export: interface.export,
                    trusted_caller: interface.trusted_caller,
                    thread_copy: interface.thread_copy.clone(),
                    thread_copy_dispatch: selected.map(|(id,module,_)|(id,project.modules[module].path.clone())),
                }));
                if f.foreign.is_none() {
                    check_ffi_definition(f, &signature, &mut errors);
                }
            }
            if let Some(external) = &f.foreign {
                signature.foreign = Some(check_foreign_declaration(
                    f,
                    external,
                    &signature,
                    project.c_abi,
                    &mut errors,
                ));
            }
            if !matches!(&signature.ret, Type::TraitInline(_) if f.foreign.is_none() && f.generics.is_empty()) {
                existential::unsupported_position(
                    &signature.ret,
                    "as a function result",
                    signature.declaration,
                    &mut errors,
                );
            }
            for parameter in &signature.params {
                if matches!(&parameter.ty, Type::HeapArray(item) if item.contains_trait_handle()) {
                    existential::unsupported_position(
                        &parameter.ty,
                        "as a growable array parameter; pass a read-only slice of trait references",
                        parameter.span,
                        &mut errors,
                    );
                } else if matches!(parameter.ty, Type::TraitOwner(_)) {
                    existential::unsupported_position(
                        &parameter.ty,
                        "as an owning function parameter; pass a read-only trait reference",
                        parameter.span,
                        &mut errors,
                    );
                } else if f.foreign.is_some() || !f.generics.is_empty() {
                    existential::unsupported_position(
                        &parameter.ty,
                        "in a foreign or generic signature",
                        parameter.span,
                        &mut errors,
                    );
                } else if matches!(&parameter.ty, Type::Inline(..)) {
                    existential::unsupported_position(
                        &parameter.ty,
                        "as a by-value array parameter; borrow the array as a slice",
                        parameter.span,
                        &mut errors,
                    );
                }
            }
            signature
        })
        .collect();
    // Compare canonical semantic types, not source spelling. Provider methods
    // lower directly to the selected verified ordinary function; no cast
    // or phantom receiver is involved.
    for provider in &project.providers {
        for (index, declaration) in provider.declaration.methods.iter().enumerate() {
            let f = &declaration.function;
            let ty = |t: &ast::Type, errors: &mut Vec<Diagnostic>| resolved_type(t, errors, project, provider.module, &records, &[], &mut BTreeMap::new());
            let params = f.params.iter().map(|p| ty(&p.ty, &mut errors)).collect::<Vec<_>>();
            let ret = f.ret.as_ref().map_or(Type::Unit, |t| ty(t, &mut errors));
            if let Some(&id) = provider.implementations.get(&index) {
                let actual = &signatures[id];
                if params.len() != actual.params.len()
                    || params.iter().zip(&actual.params).any(|(a,b)| a != &b.ty)
                    || ret != actual.ret || f.allocation != actual.allocation
                    || f.allocation==AllocationEffect::Free && actual.body_allocation!=AllocationEffect::Free
                {
                    let mut diagnostic = Diagnostic::error("HUE-T017",format!("implementation of provider '{}::{}' does not match its typed signature or allocation marker",provider.declaration.name,f.name),actual.declaration);
                    diagnostic.related.push(crate::diag::Related { span: declaration.span, message: "provider signature declared here".into() });
                    errors.push(diagnostic);
                }
            }
        }
    }
    validate_c_headers(project, &signatures, &records, &mut errors);
    contracts::validate(project, &signatures, &records, &mut errors);
    let contracts: Vec<_> = project
        .functions
        .iter()
        .enumerate()
        .map(|(id, entry)| {
            // Small contract-free signatures need no predicate frame. Keep
            // the ordinary diagnostics path for duplicate parameter names.
            let params = &signatures[id].params;
            let (requires, ensures) = if entry.function.requires.is_empty()
                && entry.function.ensures.is_empty()
                && params.len() <= INLINE_BINDINGS
                && params
                    .iter()
                    .enumerate()
                    .all(|(i, p)| params[..i].iter().all(|q| q.name != p.name))
            {
                (Vec::new(), Vec::new())
            } else {
                let mut cx = Lower::new(project, &signatures, &records, id, &mut errors);
                let requires = entry
                    .function
                    .requires
                    .iter()
                    .map(|e| cx.predicate(e))
                    .collect();
                cx.result_visible = entry.function.kind != ast::FunctionKind::Lemma;
                let ensures = entry
                    .function
                    .ensures
                    .iter()
                    .map(|e| cx.postcondition(e))
                    .collect();
                (requires, ensures)
            };
            let trusted_c = signatures[id].foreign.is_some_and(|foreign| {
                matches!(foreign.trust, Some(ForeignTrust::Declared { .. }))
            });
            let frame_error_start = errors.len();
            let mut matched_trait_handle = false;
            let mut declared_empty_memory = false;
            let mut permission_frame = entry.function.permissions.as_deref().map(|clause| {
                let mut frame = frames::lower_permissions(
                    project,
                    entry.module,
                    &signatures[id].params,
                    clause,
                    trusted_c,
                    &mut errors,
                );
                // The declaration's allocation marker is the single source of
                // allocation permission. Keep legacy explicit Alloc accepted
                // on @fn, but never let it override an allocation-free fn.
                let may_allocate = signatures[id].allocation == AllocationEffect::MayAllocate;
                if frame.allocates && !may_allocate {
                    errors.push(Diagnostic::error(
                        "HUE-F008",
                        "An allocation-free fn cannot declare Alloc; use @fn",
                        entry.span,
                    ));
                }
                frame.allocates = may_allocate;
                Box::new(frame)
            });
            // Native handle effects on a statically resolved trait must be
            // exactly the trait's declared protocol. Lower both declarations
            // using the selected concrete types, but the declaring module's
            // names, so aliases and renamed parameter bindings cannot evade it.
            if let Some(span)=entry.trait_contract {
                let declared=project.traits.iter().find_map(|t|t.declaration.methods.iter()
                    .find(|m|m.span==span).map(|m|(t.module,&m.function)));
                if let Some((module,method))=declared {
                    declared_empty_memory=crate::traits::empty_trait_memory_clause(method);
                    let expected=method.permissions.as_deref().map(|clause|{
                        let mut params=signatures[id].params.clone();
                        for (actual,formal) in params.iter_mut().zip(&method.params) {
                            actual.name=formal.name.clone();
                        }
                        let mut frame=frames::lower_permissions(project,module,&params,clause,false,&mut errors);
                        frame.allocates=method.allocation==AllocationEffect::MayAllocate;
                        Box::new(frame)
                    });
                    match (&mut permission_frame,expected) {
                        (Some(actual),Some(mut expected))=>{
                            expected.span=actual.span;
                            if **actual!=*expected {
                                errors.push(Diagnostic::error("HUE-F013","A trait implementation must preserve its published native handle effects",actual.span));
                            } else {
                                matched_trait_handle = !expected.handle_borrows.is_empty();
                            }
                        }
                        (None,Some(expected))=>{
                            matched_trait_handle = !expected.handle_borrows.is_empty();
                            permission_frame=Some(expected);
                        },
                        (Some(actual),None)=>errors.push(Diagnostic::error("HUE-F013","Native handle effects must appear on the trait method declaration",actual.span)),
                        (None,None)=>{}
                    }
                } else if let Some(actual)=&permission_frame {
                    errors.push(Diagnostic::error("HUE-F013","Could not resolve the native handle effect contract of this trait method",actual.span));
                }
            }
            if trusted_c {
                if let Some(frame) = &permission_frame {
                    check_c_frame(&signatures[id].params, frame, &mut errors);
                } else {
                    errors.push(missing_foreign_effects(entry.span));
                }
            }
            let trait_handle_contract = if matched_trait_handle
                && errors.len() == frame_error_start
                && signatures[id].foreign.is_none() && signatures[id].ffi.is_none()
                && signatures[id].type_params == 0
                && entry.function.kind == ast::FunctionKind::Runtime
            {
                ir::TraitHandleContract::Matched
            } else {
                ir::TraitHandleContract::None
            };
            (requires, ensures, permission_frame, trait_handle_contract,declared_empty_memory,errors.len()==frame_error_start)
        })
        .collect();
    for (id,(signature, (requires, ensures, permission_frame, trait_handle_contract,declared_empty_memory,frame_valid))) in signatures.iter_mut().zip(contracts).enumerate() {
        signature.requires = requires;
        signature.ensures = ensures;
        signature.permission_frame = permission_frame;
        signature.trait_handle_contract = trait_handle_contract;
        if declared_empty_memory {
            if frame_valid && signature.empty_trait_memory_shape()
                && project.functions[id].trait_contract.is_some()
                && project.functions[id].function.kind==ast::FunctionKind::Runtime
            {
                signature.trait_memory_contract=ir::TraitMemoryContract::Matched;
            } else {
                errors.push(Diagnostic::error("HUE-R009",
                    "An empty trait memory contract requires an exact ordinary closed Copy projection and empty declared frame",signature.declaration));
            }
        }
    }
    validate_c_handles(project, &mut signatures, &mut errors);
    provider_effects::validate(project,&signatures,&mut errors);
    // No declaration match may authorize an invalid concrete protocol.
    if !errors.is_empty() {
        for signature in &mut signatures {
            signature.trait_handle_contract = ir::TraitHandleContract::None;
            signature.trait_memory_contract = ir::TraitMemoryContract::None;
        }
    }
    let specializations = RefCell::new(staged_generics::Instances::new(project, &signatures));
    let staged_templates = specializations.borrow().templates.clone();
    let mut hits = 0;
    cache.bodies.retain(|id, _| *id < project.functions.len());
    let signatures_valid = errors.is_empty();
    cache.disk_hits = 0;
    cache.body_lowering_workers = 1;
    let mut disk = shared
        .filter(|_| signatures_valid && !retain)
        .and_then(|root| typed_store::Batch::open(root, project, &signatures));

    // Independent non-staged bodies can lower using only immutable
    // resolver/signature data. Retain the sequential path for typed caches,
    // staged generic worklists and initial diagnostic recovery.
    let mut functions: Vec<_> = if signatures_valid && !retain
        && disk.is_none() && cache.bodies.is_empty()
        && staged_templates.is_empty() && project.functions.len()>=256 && jobs>1 {
        let workers=jobs.min(16);
        let chunk=project.functions.len().div_ceil(workers);
        cache.body_lowering_workers=project.functions.len().div_ceil(chunk);
        let signatures=&signatures;
        let records=&records;
        std::thread::scope(|scope|{
            let mut tasks=Vec::new();
            for (group,entries) in project.functions.chunks(chunk).enumerate(){
                tasks.push(scope.spawn(move||{
                    let mut functions=Vec::with_capacity(entries.len());
                    let mut diagnostics=Vec::new();
                    for (index,entry) in entries.iter().enumerate(){
                        let id=group*chunk+index;
                        let mut cx=Lower::new(project,signatures,records,id,&mut diagnostics);
                        cx.lower_body(&entry.function);
                        let iteration_bound=cx.iteration_cost
                            .and_then(|cost|cost.verify(cx.errors)).map(Box::new);
                        let mut function=Function{
                            id,signature:signatures[id].clone(),locals:cx.locals,blocks:cx.blocks,
                            trait_contract:entry.trait_contract,effects:ir::Effects::default(),
                            callees:Vec::new(),address_taken:Vec::new(),has_staging:false,iteration_bound,
                        };
                        function.summarize();
                        functions.push(Arc::new(function));
                    }
                    (functions,diagnostics)
                }));
            }
            let mut result=Vec::with_capacity(project.functions.len());
            for task in tasks{
                let (functions,diagnostics)=task.join().expect("body lowering worker completed");
                result.extend(functions);errors.extend(diagnostics);
            }
            result
        })
    }else{project
        .functions
        .iter()
        .enumerate()
        .map(|(id, entry)| {
            let restored = disk
                .as_mut()
                .and_then(|batch| batch.take(id, &signatures[id], entry.trait_contract));
            let candidate = cache
                .bodies
                .get(&id)
                .filter(|cached| {
                    cached.ast == entry.function
                        && cached.ir.signature == signatures[id]
                        && cached.ir.trait_contract == entry.trait_contract
                })
                .map(|cached| (&cached.ir, &cached.dependencies))
                .or_else(|| restored.as_ref().map(|(ir, deps)| (ir, deps)));
            if signatures_valid
                && !staged_templates.contains(&id)
                && let Some((ir, body)) = candidate
                && body.module_allocator == project.module_allocator_mode(entry.module)
                && body.allocator_refs.iter().all(|(path, mode)| {
                    project.allocator_mode(entry.module, path) == Some(*mode)
                        && (*mode != ir::AllocatorMode::Heap
                            || project.target == crate::resolve::TargetKind::Hosted)
                })
                && body.witness == entry.bound_instance
                && body
                    .restricted_fields
                    .iter()
                    .all(|&(from, owner, visibility, expected)| project.visible(from, owner, visibility) == expected)
                && body.trait_queries.iter().all(|(module,path,receiver,args,expected)|
                    project.query_trait_implementation(*module,path,receiver,args).ok()==Some(*expected))
                && body.types.iter().all(|(path, previous)| {
                    lookup_type(
                        project,
                        entry.module,
                        path,
                        0,
                        &mut |id, _| records[id].clone(),
                        &mut Vec::new(),
                    )
                    .as_ref()
                        == Some(previous)
                })
                && body.c_constants.iter().all(|((module, path), previous)| {
                    project.lookup_c_constant(*module, path) == Some(*previous)
                })
                && body.static_refs.iter().all(|((module, path), previous)| {
                    project
                        .lookup_static(*module, path)
                        .and_then(|id| project.typed_statics.get()?[id].as_ref())
                        == Some(previous)
                })
                && body
                    .variants
                    .iter()
                    .all(|((module, path), (record, tag, ty))| {
                        project.lookup_variant(*module, path) == Some((*record, *tag))
                            && records.get(*record) == Some(ty)
                    })
                && body.callees.iter().all(|call| {
                    !staged_templates.contains(&call.id)
                        && call.path.lookup(project, &signatures, id) == Some(call.id)
                        && signatures[call.id].type_params == call.type_params
                        && signatures[call.id].foreign == call.foreign
                        && signatures[call.id].ret == call.result
                        && signatures[call.id].allocation == call.allocation
                        && signatures[call.id]
                            .params
                            .iter()
                            .map(|p| &p.ty)
                            .eq(&call.params)
                })
            {
                hits += 1;
                cache.disk_hits += usize::from(restored.is_some());
                return Arc::clone(ir);
            }
            let errors_before = errors.len();
            let mut cx = Lower::new(project, &signatures, &records, id, &mut errors);
            cx.specializations = Some(&specializations);
            if staged_templates.contains(&id) {
                cx.end(T::Unreachable);
            } else {
                cx.lower_body(&entry.function);
            }
            let callees = || {
                cx.callees
                    .into_iter()
                    .map(|(path, callee)| (CallPath::Named(path), callee))
                    .chain(
                        cx.explicit_trait_callees
                            .into_iter()
                            .map(|(path, callee)| (CallPath::Trait(Box::new(path)), callee)),
                    )
                    .chain(cx.scoped_callees)
                    .map(|(path, callee)| {
                        let signature = &signatures[callee];
                        CachedCall {
                            path,
                            id: callee,
                            params: signature.params.iter().map(|p| p.ty.clone()).collect(),
                            result: signature.ret.clone(),
                            type_params: signature.type_params,
                            foreign: signature.foreign,
                            allocation: signature.allocation,
                        }
                    })
                    .collect()
            };
            let type_refs = cx.type_refs;
            let c_constants = cx.c_constants;
            let static_refs = cx.static_refs;
            let variants = cx.variants;
            let restricted_fields = cx.restricted_fields;
            let trait_queries=cx.trait_queries;
            let used_proof_call = cx.used_proof_call;
            let iteration_bound = cx
                .iteration_cost
                .and_then(|cost| cost.verify(cx.errors))
                .map(Box::new);
            let mut function = Function {
                id,
                signature: signatures[id].clone(),
                locals: cx.locals,
                blocks: cx.blocks,
                trait_contract: entry.trait_contract,
                effects: ir::Effects::default(),
                callees: Vec::new(),
                address_taken: Vec::new(),
                has_staging: false,
                iteration_bound,
            };
            function.summarize();
            let function = Arc::new(function);
            if (retain || disk.as_ref().is_some_and(|batch| batch.wants(id)))
                && signatures_valid
                && cx.errors.len() == errors_before
                && !used_proof_call
                && !cx.used_variant_dispatch
                // Worklist IDs are local to this check, not stable cache keys.
                && !cx.used_staged_specialization
                && !staged_templates.contains(&id)
            {
                let dependencies = BodyDependencies {
                    module_allocator: project.module_allocator_mode(entry.module),
                    allocator_refs: cx.allocator_refs,
                    witness: entry.bound_instance.clone(),
                    callees: callees(),
                    types: type_refs,
                    c_constants,
                    static_refs,
                    variants,
                    restricted_fields,
                    trait_queries,
                };
                if let Some(disk) = &mut disk {
                    disk.record(&function, &dependencies);
                } else {
                    cache.bodies.insert(
                        id,
                        CachedBody {
                            ast: entry.function.clone(),
                            ir: Arc::clone(&function),
                            dependencies,
                        },
                    );
                }
            } else {
                cache.bodies.remove(&id);
            }
            function
        })
        .collect()};
    let mut metadata = staged_generics::lower_instances(
        project,
        &records,
        &specializations,
        &mut signatures,
        &mut functions,
        &mut errors,
    );
    if has_mutable_statics
        && let Some(entry) = signatures
            .iter()
            .position(|signature| signature.starts_program)
    {
        for function in &functions {
            if function.callees.contains(&entry) {
                errors.push(Diagnostic::error("HUE-T045", "A program entry with mutable statics cannot be called or used as a function value", function.signature.span));
            }
        }
    }
    let functions = if errors.is_empty() {
        let mut transient;
        let staged = if retain {
            &mut cache.staged
        } else {
            transient = Default::default();
            &mut transient
        };
        crate::verify::fold_staged(functions, &signatures, project, staged, &mut errors)
    } else {
        functions
    };
    if errors.is_empty()
        && let Some(batch) = disk
    {
        batch.publish();
    }
    metadata.records = records;
    (signatures, functions, errors, hits, metadata)
}

pub(crate) fn record_types(project: &Project, errors: &mut Vec<Diagnostic>) -> Vec<Type> {
    let mut layouts = vec![None; project.records.len()];
    for id in 0..layouts.len() {
        if project.records[id].declaration.capacity_param.is_some() {
            layouts[id] = Some(Type::Error);
        } else {
            record_type(project, &mut layouts, id, 0, errors);
        }
    }
    layouts.into_iter().map(Option::unwrap).collect()
}

fn record_type(
    project: &Project,
    layouts: &mut [Option<Type>],
    id: usize,
    depth: usize,
    errors: &mut Vec<Diagnostic>,
) -> Type {
    let entry = &project.records[id];
    if depth == 32 {
        errors.push(Diagnostic::error(
            "HUE-T016",
            "record layout exceeds the dependency depth limit",
            entry.span,
        ));
        return Type::Error;
    }
    if let Some(ty) = &layouts[id] {
        if *ty == Type::Error {
            errors.push(Diagnostic::error(
                "HUE-T016",
                "type layout contains a recursive or invalid dependency; break an inline cycle with an arena index",
                entry.span,
            ));
        }
        return ty.clone();
    }
    // An in-progress slot rejects every recursive layout, including pointer cycles.
    layouts[id] = Some(Type::Error);
    let declaration = &entry.declaration;
    let enum_payloads = project.enums.get(&id).map(|variants| {
        let mut payload = 1;
        variants
            .iter()
            .map(|variant| {
                (!variant.fields.is_empty()).then(|| {
                    let field = payload;
                    payload += 1;
                    field
                })
            })
            .collect::<Vec<_>>()
    });
    let enum_variant = project.variant_records.get(&id).map(|&(parent, tag)| {
        (
            format!(
                "{}::{}",
                project.qualified_module(entry.module),
                project.records[parent].declaration.name
            ),
            tag,
        )
    });
    if crate::traits::is_named_concrete(&declaration.name)
        || matches!(declaration.name.as_str(), "Option" | "Self")
    {
        errors.push(Diagnostic::error(
            "HUE-T016",
            "record name is reserved by a built-in type",
            entry.span,
        ));
        return Type::Error;
    }
    if declaration.capacity_param.is_some() || declaration.fields.is_empty() {
        errors.push(Diagnostic::error(
            "HUE-T016",
            "records require named fields and cannot have generic capacity parameters",
            entry.span,
        ));
        return Type::Error;
    }
    let generic_record =
        !declaration.generics.is_empty() && enum_payloads.is_none() && enum_variant.is_none();
    if generic_record {
        let mut params = BTreeSet::new();
        if declaration.c_layout || declaration.minimum_align.is_some() {
            errors.push(Diagnostic::error(
                "HUE-T016",
                "generic records require automatic private layout",
                entry.span,
            ));
            return Type::Error;
        }
        for name in &declaration.generics {
            if !params.insert(name)
                || crate::traits::is_named_concrete(name)
                || matches!(name.as_str(), "Option" | "Self")
            {
                errors.push(Diagnostic::error(
                    "HUE-T016",
                    format!("duplicate or reserved generic parameter '{name}'"),
                    entry.span,
                ));
                return Type::Error;
            }
        }
    }
    let mut names = BTreeSet::new();
    if !crate::reflection::validate_serialization(declaration, errors) {
        return Type::Error;
    }
    let mut fields = Vec::with_capacity(declaration.fields.len());
    let mut cost = 0usize;
    for field in &declaration.fields {
        if !names.insert(&field.name) {
            errors.push(Diagnostic::error(
                "HUE-T016",
                format!("duplicate record field '{}'", field.name),
                field.span,
            ));
            return Type::Error;
        }
        let ty = type_of(
            &field.ty,
            errors,
            false,
            project.c_abi,
            &mut |path, errors| {
                if let [name] = path
                    && let Some(index) = declaration.generics.iter().position(|param| param == name)
                {
                    return Some(TypeDependency::Parameter(index));
                }
                lookup_type(
                    project,
                    entry.module,
                    path,
                    0,
                    &mut |dependency, errors| {
                        record_type(project, layouts, dependency, depth + 1, errors)
                    },
                    errors,
                )
            },
        );
        if ty == Type::Error {
            return Type::Error;
        }
        if ty.contains_subset_reference(){
            errors.push(Diagnostic::error("HUE-T016","Shared enum subset references cannot be stored in records",field.span));
            return Type::Error;
        }
        if ty.contains_owning_enum_subset() && !direct_owning_subset_field(&ty){
            errors.push(Diagnostic::error("HUE-T016","An owning enum subset field must be a direct by-value field; nested owner-subset containers are not supported",field.span));
            return Type::Error;
        }
        let direct_prefix_child = matches!(&ty, Type::Record(record) if record.prefix.is_some());
        if ty.contains_inline_prefix() && !direct_prefix_child {
            errors.push(Diagnostic::error(
                "HUE-T049",
                "only a direct initialized-prefix record field may be stored in an in-place aggregate",
                field.span,
            ));
            return Type::Error;
        }
        let closed_generic_owner = !declaration.c_layout && enum_payloads.is_none()
            && enum_variant.is_none()
            && !declaration.name.starts_with(crate::resolve::SCHEDULED_TASK_PREFIX)
            && generic_record_owner_template(&ty);
        if generic_record && !direct_prefix_child && !generics::supported_argument(&ty) && !closed_generic_owner {
            errors.push(Diagnostic::error(
                "HUE-T016",
                "generic record fields require self-contained Copy data or a closed supported owner",
                field.span,
            ));
            return Type::Error;
        }
        if enum_variant.is_some() && adts::uninhabited_product(&ty) {
            errors.push(Diagnostic::error(
                "HUE-T016",
                "this variant has an uninhabited payload; omit the variant or use an inhabitable payload type",
                field.span,
            ));
            return Type::Error;
        }
        if enum_variant.is_some() && !enum_copy_payload(&ty)
            && !(matches!(&ty, Type::OwnedString) || matches!(&ty, Type::Owner(inner) if inner.heap_payload()))
        {
            errors.push(Diagnostic::error(
                "HUE-T016",
                "enum payloads require self-contained Copy data or a supported unique owner",
                field.span,
            ));
            return Type::Error;
        }
        if ty.contains_data_array() {
            errors.push(data_stack_position(field.span));
            return Type::Error;
        }
        if existential::unsupported_position(&ty, "inside a record", field.span, errors) {
            return Type::Error;
        }
        cost = cost.saturating_add(record_cost(&ty));
        if cost > 256 {
            errors.push(Diagnostic::error(
                "HUE-T016",
                "record layout exceeds the projected field budget",
                field.span,
            ));
            return Type::Error;
        }
        if field.forward && !matches!(&ty, Type::Record(record) if !record.is_enum_type() && !record.tuple)
            && !matches!(&ty, Type::TypeParam(_))
        {
            errors.push(Diagnostic::error("HUE-T016", "#forward requires an embedded struct value", field.span));
            return Type::Error;
        }
        fields.push(ir::RecordField {
            forward: field.forward,
            name: field.name.clone(),
            ty,
            visibility: field.visibility,
        });
    }
    let owning_subset_fields=fields.iter().filter(|field|direct_owning_subset_field(&field.ty)).count();
    if owning_subset_fields!=0 && (owning_subset_fields!=1
        ||generic_record||declaration.capacity_param.is_some()||declaration.c_layout||enum_payloads.is_some()||enum_variant.is_some()
        ||!declaration.invariants.is_empty()||declaration.minimum_align.is_some()
        ||declaration.name.starts_with(crate::resolve::SCHEDULED_TASK_PREFIX)
        ||fields.iter().any(|field|!direct_owning_subset_field(&field.ty)
            && !(field.ty.is_copy()&&enum_copy_payload(&field.ty)&&crate::layout::value(&field.ty).is_some())))
    {
        errors.push(Diagnostic::error("HUE-T016",
            "Owning enum subset fields require one direct by-value field in a concrete ordinary Hue struct; all other fields must be self-contained Copy data",entry.span));
        return Type::Error;
    }
    let in_place_aggregate = fields
        .iter()
        .any(|field| matches!(&field.ty, Type::Record(record) if record.prefix.is_some()));
    if in_place_aggregate
        && (declaration.c_layout
            || enum_payloads.is_some()
            || enum_variant.is_some()
            || declaration
                .name
                .starts_with(crate::resolve::SCHEDULED_TASK_PREFIX)
            || fields.iter().any(|field| {
                matches!(&field.ty, Type::Record(record) if record.prefix.is_some() && record.scheduled_task)
            })
            || fields.iter().any(|field| {
                !matches!(&field.ty, Type::Record(record) if record.prefix.is_some())
                    && !matches!(field.ty, Type::Int(_))
            }))
    {
        errors.push(Diagnostic::error(
            "HUE-T049",
            "an in-place aggregate needs direct initialized-prefix fields and integer metadata",
            entry.span,
        ));
        return Type::Error;
    }
    let c_layout = if declaration.c_layout {
        match ffi::record_layout(&fields) {
            Some(layout) => Some(layout),
            None => {
                let mut error = Diagnostic::error(
                    "HUE-F002",
                    "struct has a field without C layout or exceeds the target layout limit",
                    entry.span,
                );
                // If only total layout arithmetic overflowed, no individual
                // field is known to be responsible.
                if let Some((index, field)) = fields
                    .iter()
                    .enumerate()
                    .find(|(_, f)| ffi::type_layout(&f.ty).is_none())
                {
                    let name = if declaration.name.starts_with("HueLayout_") {
                        "CLayout"
                    } else {
                        &declaration.name
                    };
                    explain_ffi_value(
                        &mut error,
                        format!("{name}.{}", field.name),
                        &field.ty,
                        FfiUse::Field,
                    );
                    error.related.push(Related {
                        span: declaration.fields[index].span,
                        message: "field without a supported C layout".into(),
                    });
                }
                errors.push(error);
                return Type::Error;
            }
        }
    } else {
        None
    };
    let scheduled_task = declaration
        .name
        .starts_with(crate::resolve::SCHEDULED_TASK_PREFIX);
    let private_layout = if declaration.c_layout {
        None
    } else if enum_payloads.is_some() {
        crate::layout::sum(&fields)
    } else if fields.iter().all(|field| {
        field.ty.is_copy()
            || field.ty.needs_drop()
            || in_place_aggregate
                && matches!(&field.ty, Type::Record(record) if record.prefix.is_some())
            || scheduled_task && matches!(&field.ty, Type::Record(child) if child.scheduled_task)
    }) {
        crate::layout::record(&fields, u64::from(declaration.minimum_align.unwrap_or(1)))
    } else {
        None
    };
    if declaration.minimum_align.is_some()
        && (private_layout.is_none() || fields.iter().any(|field| field.ty.needs_drop()))
    {
        errors.push(Diagnostic::error(
            "HUE-T044",
            "Explicit alignment needs a concrete Copy record with native layout",
            entry.span,
        ));
        return Type::Error;
    }
    let prefix = invariants::inline_prefix(
        entry,
        &fields,
        enum_payloads.is_some() || enum_variant.is_some(),
        errors,
    );
    let ty = Type::Record(Arc::new(ir::Record::new(ir::RecordDefinition {
        invariants: invariants::lower(project, entry, &fields, prefix.as_ref(), errors),
        prefix,
        c_layout,
        private_layout,
        minimum_align: declaration.minimum_align,
        module: entry.module,
        name: format!(
            "{}::{}",
            project.qualified_module(entry.module),
            declaration.name
        ),
        fields,
        unit_enum: enum_payloads
            .as_ref()
            .is_some_and(|payloads| payloads.iter().all(Option::is_none)),
        enum_payloads,
        enum_variant,
        type_args: (0..declaration.generics.len())
            .map(Type::TypeParam)
            .collect(),
        tuple: false,
        scheduled_task,
        cost,
    })));
    if owning_subset_fields!=0 && !crate::verify::can_transfer_owner(&ty){
        errors.push(Diagnostic::error("HUE-T016","Owning enum subset record needs a supported native by-value transfer layout",entry.span));
        return Type::Error;
    }
    layouts[id] = Some(ty.clone());
    ty
}

fn direct_owning_subset_field(ty:&Type)->bool{
    matches!(ty,Type::Record(record) if record.enum_subset().is_some())
        &&ty.needs_drop()&&crate::verify::can_transfer_owner(ty)
}

fn enum_copy_payload(ty: &Type) -> bool {
    match ty {
        Type::CFloat(_) | Type::TypeParam(_) => true,
        Type::Record(record) => {
            record.enum_subset().is_none()
                && record.prefix.is_none()
                && record
                    .fields
                    .iter()
                    .all(|field| enum_copy_payload(&field.ty))
        }
        Type::Inline(inner, _) | Type::Option(inner) => enum_copy_payload(inner),
        ty => slot_payload(ty),
    }
}

fn resolved_type(
    ty: &ast::Type,
    errors: &mut Vec<Diagnostic>,
    project: &Project,
    module: usize,
    layouts: &[Type],
    params: &[String],
    dependencies: &mut BTreeMap<Vec<String>, TypeDependency>,
) -> Type {
    type_of(ty, errors, false, project.c_abi, &mut |path, errors| {
        if let [name] = path
            && let Some(index) = params.iter().position(|param| param == name)
        {
            return Some(TypeDependency::Parameter(index));
        }
        let resolved = lookup_type(
            project,
            module,
            path,
            0,
            &mut |id, _| layouts[id].clone(),
            errors,
        )?;
        dependencies.insert(path.to_vec(), resolved.clone());
        Some(resolved)
    })
}

fn lookup_type(
    project: &Project,
    module: usize,
    path: &[String],
    depth: usize,
    record: &mut impl FnMut(usize, &mut Vec<Diagnostic>) -> Type,
    errors: &mut Vec<Diagnostic>,
) -> Option<TypeDependency> {
    if let Ok(id) = project.lookup_record(module, path) {
        if project.records[id].declaration.capacity_param.is_some() {
            return Some(TypeDependency::Denied(format!("capacity record '{}' needs an explicit compile-time extent",path.join("::"))));
        }
        return Some(TypeDependency::Record(record(id, errors)));
    }
    if let Some((owner, target)) = project.lookup_alias(module, path) {
        if depth >= 128 {
            errors.push(Diagnostic::error(
                "HUE-T016",
                "type alias cycle or dependency chain exceeds the checker limit",
                target.span,
            ));
            return Some(TypeDependency::CAlias(Type::Error));
        }
        let ty = if let ast::TypeKind::COpaque {
            tag,
            header,
            is_union,
        } = &target.kind
        {
            Type::COpaque {
                tag: tag.clone(),
                is_union: *is_union,
                header: header.clone(),
                file: target.span.file,
            }
        } else {
            type_of(target, errors, false, project.c_abi, &mut |path, errors| {
                lookup_type(project, owner, path, depth + 1, record, errors)
            })
        };
        return Some(TypeDependency::CAlias(ty));
    }
    project
        .lookup_standard(module, path)
        .map(TypeDependency::Standard)
        .or_else(|| {
            let id = project.lookup_existential_trait(module, path)?;
            Some(TypeDependency::Trait(existential::Interface::new(
                project, id,
            )))
        })
        .or_else(|| {
            project
                .path_denial(module, path)
                .map(TypeDependency::Denied)
        })
}

fn validate_c_headers(
    project: &Project,
    signatures: &[Signature],
    records: &[Type],
    errors: &mut Vec<Diagnostic>,
) {
    let resolve = |module, ty: &ast::Type, errors: &mut Vec<Diagnostic>| {
        resolved_type(
            ty,
            errors,
            project,
            module,
            records,
            &[],
            &mut BTreeMap::new(),
        )
    };
    for (&id, headers) in &project.c_header_functions {
        let signature = &signatures[id];
        let module = project.functions[id].module;
        for header in headers {
            let result = header
                .declaration
                .ret
                .as_ref()
                .map_or(Type::Unit, |ty| resolve(module, ty, errors));
            let params = header
                .declaration
                .params
                .iter()
                .map(|p| resolve(module, &p.ty, errors))
                .collect::<Vec<_>>();
            let compatible = |hue: &Type, c: &Type| match (hue, c) {
                (
                    Type::Ptr {
                        inner: a,
                        mutable: x,
                    },
                    Type::RawPtr {
                        inner: b,
                        mutable: y,
                    },
                ) => a == b && x == y,
                (a, b) => a == b,
            };
            if !compatible(&signature.ret, &result)
                || signature.params.len() != params.len()
                || !signature
                    .params
                    .iter()
                    .zip(&params)
                    .all(|(hue, c)| compatible(&hue.ty, c))
            {
                let mut diagnostic = Diagnostic::error(
                    "HUE-F010",
                    format!(
                        "Hue declaration of '{}' does not match its C header signature",
                        signature.name
                    ),
                    signature.declaration,
                );
                diagnostic.known.push(format!(
                    "C header ({}) -> {result}",
                    params
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                diagnostic.related.push(Related {
                    span: header.origin,
                    message: "C declaration here".into(),
                });
                diagnostic.help.push("Match the C argument count, widths, signedness, return type and pointer permissions.".into());
                errors.push(diagnostic);
            }
        }
    }
    for (&id, headers) in &project.c_header_records {
        let Type::Record(record) = &records[id] else {
            continue;
        };
        for header in headers {
            let fields = &header.declaration.fields;
            let mismatch = record.fields.iter().zip(fields).find(|(hue, c)| {
                hue.name != c.name || hue.ty != resolve(record.module, &c.ty, errors)
            });
            if record.c_layout.is_none()
                || fields.len() != record.fields.len()
                || mismatch.is_some()
            {
                let field =
                    mismatch.map_or(String::new(), |(_, c)| format!(" at field '{}'", c.name));
                let mut diagnostic = Diagnostic::error(
                    "HUE-F010",
                    format!(
                        "Hue record '{}' does not match its C header layout{field}",
                        header.declaration.name
                    ),
                    project.records[id].span,
                );
                diagnostic.related.push(Related {
                    span: header.origin,
                    message: "C record defined here".into(),
                });
                diagnostic.help.push("Use the imported record or match its field order and exact types with #[abi(C)].".into());
                errors.push(diagnostic);
            }
        }
    }
}

fn substitute_bound_receiver(ty: Type, receiver: Option<&Type>) -> Type {
    match receiver {
        Some(receiver) => {
            generics::substitute(&ty, &|index| Some(if index == 0 {
                receiver.clone()
            } else {
                Type::TypeParam(index - 1)
            })).expect("receiver specialization preserves the remaining Copy parameters")
        }
        None => ty,
    }
}

fn named_receiver_key(receiver: &Type) -> Option<Cow<'_, str>> {
    let receiver = match receiver {
        Type::Ptr { inner, .. } => inner.as_ref(),
        other => other,
    };
    match receiver {
        Type::Owner(_) | Type::HeapArray(_) | Type::OwnedString => crate::traits::typed_type_key(receiver).map(Cow::Owned),
        Type::Record(record) if !record.type_args.is_empty() => {
            crate::traits::typed_type_key(receiver).map(Cow::Owned)
        }
        Type::Record(record) => Some(Cow::Borrowed(record.name.as_str())),
        Type::Int(_) => Some(Cow::Owned(receiver.to_string())),
        Type::Bool => Some(Cow::Borrowed("bool")),
        Type::Char => Some(Cow::Borrowed("char")),
        Type::Str => Some(Cow::Borrowed("str")),
        Type::String => Some(Cow::Borrowed("string")),
        Type::CFloat(32) => Some(Cow::Borrowed("f32")),
        Type::CFloat(64) => Some(Cow::Borrowed("f64")),
        _ => None,
    }
}

fn dot_selection(project: &Project, signatures: &[Signature], caller: usize,
    receiver: &Type, method: &str) -> Result<Option<crate::resolve::DotSelection>,TraitLookupError> {
    if method=="len" && text_view(receiver){return Ok(None);}
    let Some(key)=named_receiver_key(receiver) else{return Ok(None);};
    let module=project.functions[caller].module;
    project.lookup_dot_selection(module,&key,None,method,|id|signatures[id].params.first().is_some_and(|param|&param.ty==receiver),
        matches!(receiver,Type::Record(_)))
}

fn dot_call_target(project: &Project, signatures: &[Signature], caller: usize,
    receiver: &Type, method: &str) -> Result<Option<usize>, TraitLookupError> {
    match dot_selection(project,signatures,caller,receiver,method)? {
        Some(crate::resolve::DotSelection::Ordinary(id))=>Ok(Some(id)),
        Some(crate::resolve::DotSelection::Bound(_))=>Err("method-bound selector requires its concrete input".to_owned().into()),
        None=>Ok(None),
    }
}

fn bound_method_instance(project: &Project, signatures:&[Signature], caller:usize,
    template:usize, receiver:&Type, input:&Type, forwarding:Option<usize>)->Result<Option<usize>,TraitLookupError>{
    if !generics::supported_argument(input) || !generics::supported_argument(receiver){return Ok(None);}
    let Some(key)=crate::traits::typed_type_key(input) else{return Ok(None);};
    let Some(candidates)=project.bound_methods[template].instances.get(&key) else{return Ok(None);};
    // Select the inner witness using exact current input and caller scope.
    // The outer selector was already resolved independently.
    project.choose_bound_instance(project.functions[caller].module,
        candidates.iter().copied().filter(|&id|{
            let sig=&signatures[id];
            let slot=project.bound_methods[template].input_index;
            sig.type_params==0 && sig.params.len()==project.bound_methods[template].arity
                && &sig.params[0].ty==receiver && sig.params.get(slot).is_some_and(|p|&p.ty==input)
                // A fixed validated UTF-8 view is not a generic Copy argument.
                // Inherent methods may carry it in a non-witness slot, where
                // ordinary entry/call text provenance and the actual abstract
                // trait effects still govern every read. Do not admit pointers,
                // owners, text containers, trait method signatures or new
                // borrowing return channels through generic selection.
                && sig.params.iter().enumerate().all(|(index,p)|
                    generics::supported_argument(&p.ty) ||
                    (index!=0 && index!=slot && p.ty==Type::String
                        && matches!(project.bound_methods[template].outer,crate::resolve::BoundMethodOwner::Inherent{..})
                        && generics::supported_argument(&sig.ret)))
                && forwarding.is_none_or(|wit|project.functions[id].bound_instance.as_ref().is_some_and(|instance|instance.implementation==wit))
        }),forwarding)
}

fn bound_pair_target(project:&Project,signatures:&[Signature],caller:usize,template:&BoundFunction,
    first:&Type,second:&Type)->Result<Option<usize>,TraitLookupError> {
    let closed=|ty:&Type|generics::supported_argument(ty)&&generics::substitute(ty,&|_|None).is_some();
    if project.functions[caller].bound_instance.is_some() || !closed(first)||!closed(second){return Ok(None);}
    let (Some(a),Some(b))=(crate::traits::typed_type_key(first),crate::traits::typed_type_key(second)) else{return Ok(None);};
    let Some(slot)=template.pair_input else{return Ok(None);};
    let from=project.functions[caller].module;
    let left=project.choose_pair_side(from,template.pair_witnesses[0].get(&a).map(Vec::as_slice).unwrap_or(&[]),"first generic trait bound")?;
    let right=project.choose_pair_side(from,template.pair_witnesses[1].get(&b).map(Vec::as_slice).unwrap_or(&[]),"second generic trait bound")?;
    let (Some((left,left_valid)),Some((right,right_valid)))=(left,right)else{return Ok(None);};
    if !left_valid{return Err("selected implementation for first generic trait bound does not satisfy its associated output constraint".to_owned().into());}
    if !right_valid{return Err("selected implementation for second generic trait bound does not satisfy its associated output constraint".to_owned().into());}
    let Some(candidates)=template.pair_instances.get(&(a,b)) else{return Ok(None);};
    project.choose_bound_pair(from,candidates.iter().copied().filter(|&id| {
        let Some(primary)=project.functions[id].bound_instance.as_ref()else{return false;};
        let Some(secondary)=primary.secondary.as_ref()else{return false;};
        let sig=&signatures[id];primary.implementation==left&&secondary.implementation==right&&
            sig.type_params==0&&sig.params.len()==template.function.params.len()
            && &sig.params[0].ty==first && &sig.params[slot].ty==second && sig.params.iter().all(|p|closed(&p.ty))
    }))
}

fn bound_call_target(
    project: &Project,
    signatures: &[Signature],
    caller: usize,
    template: &BoundFunction,
    receiver: &Type,
) -> Result<Option<usize>, TraitLookupError> {
    let element = bound_view_element(receiver);
    let record_argument = crate::resolve::bound_receiver_record_argument(&template.function);
    let witness = if let Some(index) = record_argument {
        let record = match receiver {
            Type::Ptr { inner, .. } => inner.as_ref(),
            other => other,
        };
        let Type::Record(record) = record else { return Ok(None); };
        let Some(argument) = record.type_args.get(index) else { return Ok(None); };
        argument
    } else {
        element.unwrap_or(receiver)
    };
    let Some(witness_key)=named_receiver_key(witness) else{return Ok(None);};
    let instances=template.instances.get(witness_key.as_ref()).map(Vec::as_slice).unwrap_or(&[]);
    let rejected=template.rejected_associated_witnesses.get(witness_key.as_ref()).map(Vec::as_slice).unwrap_or(&[]);
    let caller = &project.functions[caller];
    let candidates=instances.iter().copied().filter(|&id| {
                let parameter = &signatures[id].params[0].ty;
                if record_argument.is_some() {
                    // Compare the full nominal receiver and all remaining Copy
                    // arguments; only the bound witness itself was projected.
                    let mut types = vec![None; signatures[id].type_params];
                    generics::infer_parameter(parameter, receiver, &mut types)
                } else {
                    parameter == receiver || matches!(parameter,
                        Type::Ptr { mutable: false, inner }
                        if matches!(inner.as_ref(), Type::Slice(item) if element == Some(item.as_ref())))
                }
            });
    let forwarding=caller.bound_instance.as_ref().filter(|instance|instance.secondary.is_none()).map(|instance|instance.implementation);
    if rejected.is_empty(){project.choose_bound_instance(caller.module,candidates,forwarding)}
    else{project.choose_associated_bound_instance(caller.module,candidates,rejected,forwarding)}
}

fn bound_view_element(ty: &Type) -> Option<&Type> {
    let Type::Ptr { inner, .. } = ty else {
        return None;
    };
    match inner.as_ref() {
        Type::Slice(element) | Type::Inline(element, _) => Some(element),
        _ => None,
    }
}

fn slot_payload(ty: &Type) -> bool {
    match ty {
        Type::Int(_) | Type::Bool | Type::Char | Type::Unit | Type::SlotKey => true,
        Type::Inline(inner, _) | Type::Option(inner) => slot_payload(inner),
        Type::Record(record) => {
            record.prefix.is_none() && record.fields.iter().all(|field| slot_payload(&field.ty))
        }
        _ => false,
    }
}

// No shared handles or user pointers may be stored in this subset. This
// keeps payload cleanup deterministic and rules out count-retaining cycles.
fn shared_payload(ty: &Type) -> bool {
    match ty {
        Type::Int(_) | Type::Bool | Type::Char | Type::Unit | Type::Str | Type::TypeParam(_) => {
            true
        }
        Type::Inline(inner, _)
        | Type::HeapArray(inner)
        | Type::Owner(inner)
        | Type::Option(inner) => shared_payload(inner),
        Type::Record(record) => {
            (record.enum_subset().is_none()||!ty.needs_drop()) && record.prefix.is_none() && record.fields.iter().all(|field| shared_payload(&field.ty))
        }
        _ => false,
    }
}

fn valid_ffi_symbol(symbol: &str) -> bool {
    let mut bytes = symbol.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

#[derive(Clone, Copy)]
enum FfiUse {
    Field,
    Incoming,
    Outgoing,
}

/// Follow only proven layout failures. In particular, the fields of an
/// ordinary Hue record do not tell us what its C representation would be.
fn explain_ffi_value(error: &mut Diagnostic, mut path: String, mut ty: &Type, site: FfiUse) {
    let incompatible = |t: &Type| match site {
        FfiUse::Field => ffi::type_layout(t).is_none(),
        FfiUse::Incoming | FfiUse::Outgoing => !ffi::c_copy_value(t),
    };
    loop {
        match ty {
            Type::Inline(inner, n) if *n > 0 && incompatible(inner) => {
                path.push_str("[]");
                ty = inner;
            }
            Type::Record(record) if record.c_layout.is_some() => {
                let Some(field) = record.fields.iter().find(|f| incompatible(&f.ty)) else {
                    break;
                };
                path.push('.');
                path.push_str(&field.name);
                ty = &field.ty;
            }
            _ => break,
        }
    }
    if matches!(ty, Type::Error) {
        return;
    }
    error
        .reason
        .push(format!("incompatible FFI value: {path} ({ty})"));
    let help = match ty {
        Type::Owner(_)
        | Type::HeapArray(_)
        | Type::Shared(..)
        | Type::Watch(..)
        | Type::TraitOwner(_) => {
            "Keep ownership in Hue. Expose a handle with an explicit lifetime, or use a call-scoped view for a supported import."
        }
        Type::Ptr { .. } | Type::Slice(_) | Type::Str | Type::CStr => {
            "Use a call-scoped view for a supported import, or pass a by-value copy or an explicit handle."
        }
        Type::RawPtr { .. } => {
            "A raw address is not a by-value Copy field. Use an explicit handle, or pass a supported raw address as a separate parameter."
        }
        Type::Inline(_, 0) => "Use a positive fixed array length.",
        _ => match site {
            FfiUse::Field => {
                "Use a C-layout field type or project a supported CRepr<T>::Repr and convert the value explicitly."
            }
            FfiUse::Incoming => {
                error.help.push(format!(
                    "If {ty} implements CRepr, use CRepr<{ty}>::Repr and call CRepr::<{ty}>::from_c(raw). Handle invalid input explicitly."
                ));
                return;
            }
            FfiUse::Outgoing => {
                "Use a supported by-value type. For an explicit CRepr<T>::Repr boundary, call CRepr::<T>::to_c(value) before crossing it."
            }
        },
    };
    error.help.push(help.into());
}

fn check_ffi_definition(
    function: &ast::Function,
    signature: &Signature,
    errors: &mut Vec<Diagnostic>,
) {
    let interface = function.ffi.as_ref().expect("typed FFI definition");
    if signature.ret.contains_enum_subset()||signature.ret.contains_mixed_owner_enum()
        ||signature.params.iter().any(|p|p.ty.contains_enum_subset()||p.ty.contains_mixed_owner_enum()){
        errors.push(Diagnostic::error("HUE-F002","Enum subset values cannot cross a native FFI boundary",function.header));
        return;
    }
    if !function.generics.is_empty() || function.trait_bound.is_some() {
        errors.push(Diagnostic::error(
            "HUE-F019",
            "Hue FFI definitions must be monomorphic and verified",
            function.header,
        ));
    }
    if interface.symbol.is_some() && !interface.export {
        errors.push(Diagnostic::error(
            "HUE-F019",
            "A custom native symbol on a Hue definition requires export",
            function.header,
        ));
    }
    let by_value = |ty: &Type| {
        ffi::c_scalar(ty)
            || matches!(ty, Type::Error)
            || matches!(ty, Type::Record(_)) && ffi::c_copy_value(ty)
    };
    // A trusted native *definition* can transfer a unique, closed Hue
    // heap owner as one opaque pointer. This grants no layout access to
    // the foreign caller and does not turn the payload into CRepr.
    let opaque_owner = |ty: &Type| {
        interface.export && interface.trusted_caller
            && ty.is_opaque_owner_transfer()
    };
    let opaque_borrow = |ty: &Type| interface.export && interface.trusted_caller && ty.is_opaque_owner_borrow();
    for param in &signature.params {
        if !by_value(&param.ty) && !ffi::c_raw_address(&param.ty) && !opaque_owner(&param.ty) && !opaque_borrow(&param.ty)
            && !(interface.export && interface.trusted_caller && param.ty.is_native_byte_span()) {
            let mut error = Diagnostic::error(
                "HUE-F002",
                "Hue FFI parameters need a scalar, raw address, or C-layout Copy record",
                param.span,
            );
            explain_ffi_value(
                &mut error,
                format!("parameter {}", param.name),
                &param.ty,
                FfiUse::Incoming,
            );
            errors.push(error);
        }
    }
    if signature.ret != Type::Unit && !by_value(&signature.ret) && !opaque_owner(&signature.ret) {
        let mut error = Diagnostic::error(
            "HUE-F002",
            "Hue FFI results need a scalar, C-layout Copy record, or void",
            function.header,
        );
        explain_ffi_value(
            &mut error,
            "return".into(),
            &signature.ret,
            FfiUse::Outgoing,
        );
        errors.push(error);
    }
}

fn check_foreign_declaration(
    function: &ast::Function,
    declaration: &ast::ForeignDeclaration,
    signature: &Signature,
    abi: CAbi,
    errors: &mut Vec<Diagnostic>,
) -> ForeignSignature {
    if signature.ret.contains_enum_subset()||signature.ret.contains_mixed_owner_enum()
        ||signature.params.iter().any(|p|p.ty.contains_enum_subset()||p.ty.contains_mixed_owner_enum()){
        errors.push(Diagnostic::error("HUE-F002","Enum subset values cannot cross a native FFI boundary",function.header));
    }
    if declaration.contract {
        if !function.generics.is_empty() || declaration.trust.is_some() {
            errors.push(Diagnostic::error(
                "HUE-F001",
                "Trusted FFI requires a monomorphic declaration with ordinary contracts",
                function.header,
            ));
        }
        for param in &signature.params {
            let private_copy = signature.generated_thread_copy && matches!(&param.ty,
                Type::Ptr { mutable:false, inner } if ffi::thread_data(inner));
            if ffi::copy_callback(&param.ty) && !signature.generated_thread_copy {
                errors.push(Diagnostic::error("HUE-F002", "Copied payload callbacks are private to #threaded", param.span));
            }
            if param.mutable || (!private_copy && !ffi::c_argument(&param.ty) && !param.ty.is_private_record_loan()) || matches!(param.ty, Type::Inline(..))
            {
                errors.push(Diagnostic::error(
                    "HUE-F002",
                    "Trusted FFI parameter has no supported ABI representation",
                    param.span,
                ));
            }
        }
        if signature.ret != Type::Unit
            && !ffi::c_handle_type(&signature.ret)
            && ffi::c_scoped_loan(&signature.ret).is_none()
            && (!ffi::c_copy_value(&signature.ret) || matches!(signature.ret, Type::Inline(..)))
        {
            errors.push(Diagnostic::error(
                "HUE-F002",
                "Trusted FFI returns a scalar or a C-layout record by value",
                function.header,
            ));
        }
        return ForeignSignature {
            abi,
            trust: Some(ForeignTrust::Declared {
                noalloc: signature.allocation == AllocationEffect::Free,
            }),
            trust_span: Some(function.header),
        };
    }
    if !function.generics.is_empty()
        || !(function.requires.is_empty() && function.ensures.is_empty())
    {
        errors.push(Diagnostic::error(
            "HUE-F001",
            "FFI declarations use monomorphic signatures and foreign trust directives for callable contracts",
            function.header,
        ));
    }
    let abi_value = |ty: &Type| {
        *ty == Type::Error || !matches!(ty, Type::Inline(..)) && ffi::type_layout(ty).is_some()
    };
    for parameter in &signature.params {
        if parameter.mutable || !(abi_value(&parameter.ty) || ffi::c_scalar_callback(&parameter.ty))
        {
            let mut error = Diagnostic::error(
                "HUE-F002",
                "parameter requires a by-value C ABI type",
                parameter.span,
            );
            if !parameter.mutable {
                explain_ffi_value(
                    &mut error,
                    format!("parameter {}", parameter.name),
                    &parameter.ty,
                    FfiUse::Outgoing,
                );
            }
            errors.push(error);
        }
    }
    if signature.ret != Type::Unit && !abi_value(&signature.ret) {
        let mut error = Diagnostic::error(
            "HUE-F002",
            "return type has no supported C ABI",
            function.header,
        );
        explain_ffi_value(
            &mut error,
            "return".into(),
            &signature.ret,
            FfiUse::Incoming,
        );
        errors.push(error);
    }
    let trust = declaration.trust.as_ref().and_then(|directive| {
        let parameters = &signature.params;
        let scalar = |ty: &Type| matches!(ty, Type::Int(_) | Type::CFloat(_));
        let index = |expression: &ast::Expr| {
                let E::Path(path) = &expression.kind else { return None };
                let [name] = path.as_slice() else { return None };
                parameters.iter().position(|parameter| parameter.name == *name)
        };
        let read = |pointer: &ast::Expr, count: &ast::Expr| {
            let pointer = index(pointer)?;
            let count = index(count)?;
            let Type::RawPtr { mutable: false, inner } = &parameters[pointer].ty else { return None };
            if parameters[count].ty != Type::USIZE
                || !scalar(inner)
                || !(signature.ret == Type::Unit || scalar(&signature.ret))
                || !parameters.iter().enumerate().all(|(i, parameter)| i == pointer || scalar(&parameter.ty))
            {
                return None;
            }
            Some((pointer, count))
        };
        let trust = match &directive.argument.kind {
            E::Path(path) if path.as_slice() == ["scalar"] || path.as_slice() == ["scalar_noalloc"] => {
                parameters.iter().all(|parameter| scalar(&parameter.ty)).then_some(
                    ForeignTrust::Scalar { noalloc: path[0] == "scalar_noalloc" })
            }
            E::Call(target, args, AllocationEffect::Free) => {
                match (&target.kind, args.as_slice()) {
                    (E::Path(path), [pointer, count]) if path.as_slice() == ["read"] || path.as_slice() == ["read_noalloc"] => {
                        read(pointer, count).map(|(pointer, count)| ForeignTrust::Read {
                            pointer, count, noalloc: path[0] == "read_noalloc",
                        })
                    }
                    (E::Path(path), [pointer]) if path.as_slice() == ["cstr"] || path.as_slice() == ["cstr_noalloc"] => {
                        index(pointer).filter(|&i| {
                            matches!(&parameters[i].ty, Type::RawPtr { mutable: false, inner } if **inner == Type::CStr)
                                && (signature.ret == Type::Unit || scalar(&signature.ret))
                                && parameters.iter().enumerate().all(|(j, p)| i == j || scalar(&p.ty))
                        }).map(|pointer| ForeignTrust::CStr { pointer, noalloc: path[0] == "cstr_noalloc" })
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        if trust.is_none() {
            errors.push(Diagnostic::error("HUE-F003", "foreign trust contract does not match the C signature", directive.span));
        }
        trust
    });
    if signature.allocation == AllocationEffect::Free && trust.is_some_and(|trust| !trust.noalloc())
    {
        errors.push(Diagnostic::error(
            "HUE-F004",
            "foreign code requires @fn unless its trust contract explicitly promises no allocation",
            function.header,
        ));
    }
    ForeignSignature {
        abi,
        trust,
        trust_span: declaration.trust.as_ref().map(|directive| directive.span),
    }
}

fn missing_foreign_effects(span: Span) -> Diagnostic {
    let mut diagnostic = Diagnostic::error(
        "HUE-F008",
        "Trusted foreign code needs explicit `effects` metadata",
        span,
    );
    diagnostic.help.push(
        "List the reviewed memory, resource and callback effects. Use `effects: []` when none apply."
            .into(),
    );
    diagnostic
}

fn check_c_frame(params: &[Local], frame: &ir::PermissionFrame, errors: &mut Vec<Diagnostic>) {
    for lend in &frame.lent_callbacks {
        let environment = lend.environment;
        let whole = |paths: &[ir::WritePath]| paths.iter().any(|path| path.parameter == environment && path.projections.is_empty());
        if frame.lent_callbacks.len() != 1 || frame.allocates || frame.deallocates
            || frame.handle.is_some() || !frame.handle_borrows.is_empty()
            || !frame.callbacks.is_empty() || !frame.spawned_callbacks.is_empty()
            || !frame.spawned_partitions.is_empty() || !frame.started_callbacks.is_empty()
            || !frame.static_reads.is_empty() || !frame.static_writes.is_empty()
            || !whole(&frame.reads) || !whole(&frame.writes)
            || !frame.reads.iter().chain(&frame.writes).all(|path| path.parameter == environment)
            || params.iter().enumerate().any(|(id, p)| id != environment && id != lend.callback && !ffi::c_scalar(&p.ty))
        {
            errors.push(Diagnostic::error("HUE-F023",
                "A synchronous Lend interface requires only its named callback, one tracked mutable environment with whole Read and Write, and optional scalar arguments; no other callbacks, pointers, handles or allocation effects",
                frame.span));
        }
    }
    if !(frame.spawned_callbacks.is_empty() && frame.spawned_partitions.is_empty())
        && (!frame.allocates || !frame.deallocates)
    {
        let mut diagnostic = Diagnostic::error(
            "HUE-F017",
            "Scoped worker interfaces need allocation permission and the Dealloc effect",
            frame.span,
        );
        diagnostic.help.push(
            "Use @fn and declare Dealloc for OS thread resources (inline C uses Alloc explicitly)."
                .into(),
        );
        errors.push(diagnostic);
    }
    // An existing queue copies scalar inputs. It may invoke the worker after
    // returning, so apply the independent-worker proof, never Call semantics.
    if !frame.dispatched_callbacks.is_empty() {
        let copied = matches!(params, [_, cb, input, _] if ffi::copy_callback(&cb.ty)
            && matches!(&cb.ty, Type::Function { params, .. } if params[0] == input.ty)
            && matches!(frame.reads.as_slice(), [p] if p.parameter == 2 && p.projections.is_empty()));
        let only_scalar_inputs = params.iter().enumerate().all(|(i, p)| {
            frame.dispatched_callbacks.contains(&i) || ffi::c_scalar(&p.ty)
        });
        if frame.dispatched_callbacks.len() != 1 || (!copied && !only_scalar_inputs)
            || frame.handle.is_some() || !frame.handle_borrows.is_empty()
            || (!copied && !frame.reads.is_empty()) || !frame.writes.is_empty()
            || !frame.static_reads.is_empty() || !frame.static_writes.is_empty()
            || !frame.callbacks.is_empty() || !frame.spawned_callbacks.is_empty()
            || !frame.spawned_partitions.is_empty() || !frame.lent_callbacks.is_empty()
            || !frame.started_callbacks.is_empty()
        {
            errors.push(Diagnostic::error("HUE-F022",
                "Dispatch requires one independent callback and copied scalar inputs only",
                frame.span));
        }
    }
    if !frame.started_callbacks.is_empty()
        && (frame.started_callbacks.len() != 1
            || !matches!(frame.handle, Some(ir::HandleEffect::Acquire { .. }))
            || !frame.allocates
            || !frame.reads.is_empty()
            || !frame.writes.is_empty()
            || !frame.handle_borrows.is_empty()
            || !frame.callbacks.is_empty()
            || !frame.spawned_callbacks.is_empty()
            || !frame.spawned_partitions.is_empty())
    {
        errors.push(Diagnostic::error(
            "HUE-F022",
            "A thread starter needs one Start callback, allocation permission and Acquire, and cannot borrow caller resources",
            frame.span,
        ));
    }
    if !frame.spawned_partitions.is_empty() {
        let covered = |path: &ir::WritePath| {
            frame
                .spawned_partitions
                .iter()
                .any(|effect| effect.slice == path.parameter)
        };
        let covers_slice = |paths: &[ir::WritePath], slice| {
            paths
                .iter()
                .any(|path| path.parameter == slice && path.projections.is_empty())
        };
        if !frame.reads.iter().chain(&frame.writes).all(covered)
            || frame.spawned_partitions.iter().any(|effect| {
                !covers_slice(&frame.reads, effect.slice)
                    || !covers_slice(&frame.writes, effect.slice)
            })
        {
            errors.push(Diagnostic::error(
                "HUE-F021",
                "A partitioned worker interface needs Read and Write for each partitioned slice and cannot access other borrowed memory",
                frame.span,
            ));
        }
    }
    for (index, param) in params.iter().enumerate() {
        if ffi::c_callback_type(&param.ty)
            && !frame.callbacks.contains(&index)
            && !frame.spawned_callbacks.contains(&index)
            && !frame
                .spawned_partitions
                .iter()
                .any(|effect| effect.callback == index)
            && !frame.lent_callbacks.iter().any(|effect| effect.callback == index)
            && !frame.started_callbacks.contains(&index)
            && !frame.dispatched_callbacks.contains(&index)
        {
            let mut diagnostic = Diagnostic::error(
                "HUE-F011",
                format!(
                    "C callback '{}' needs a Call, Spawn, Start, or Lend effect",
                    param.name
                ),
                param.span,
            );
            diagnostic.help.push(format!(
                "Use `Call({0})` for a synchronous same-thread callback. Use `Spawn({0})` when all calls on other threads finish and join before the interface returns.",
                param.name,
            ));
            errors.push(diagnostic);
        }
        if matches!(frame.handle, Some(ir::HandleEffect::EndLoan { parameter }) if parameter == index) { continue; }
        if ffi::c_handle_type(&param.ty) {
            if !matches!(frame.handle, Some(ir::HandleEffect::Release { parameter }) if index == parameter)
                && !frame
                    .handle_borrows
                    .iter()
                    .any(|borrow| borrow.parameter == index)
            {
                errors.push(Diagnostic::error(
                    "HUE-F013",
                    "Opaque C parameter needs a BorrowHandle or Release effect",
                    param.span,
                ));
            }
            continue;
        }
        if !matches!(param.ty, Type::Ptr { .. } | Type::RawPtr { .. }) {
            continue;
        }
        if !frame
            .reads
            .iter()
            .chain(&frame.writes)
            .any(|path| path.parameter == index)
        {
            errors.push(Diagnostic::error(
                "HUE-F008",
                format!(
                    "C pointer '{}' requires an explicit Read or Write effect",
                    param.name
                ),
                param.span,
            ));
        }
    }
}

fn validate_c_handles(project:&Project, signatures: &mut [Signature], errors: &mut Vec<Diagnostic>) {
    use ir::HandleEffect::*;
    let closing_interface = |id: usize| {
        let Some(signature) = signatures.get(id) else{return false};
        matches!(
            signature.foreign,
            Some(ForeignSignature {
                trust: Some(ForeignTrust::Declared { .. }),
                ..
            })
        ) && signature.allocation == AllocationEffect::Free
            && matches!(signature.params.as_slice(), [parameter] if ffi::c_owned_handle(&parameter.ty))
            && signature.ret == Type::Unit
            && signature.requires.is_empty()
            && signature.ensures.is_empty()
            && signature.permission_frame.as_ref().is_some_and(|frame| {
                frame.handle == Some(Release { parameter: 0 }) && frame.handle_borrows.is_empty()
            })
    };
    let closes = |closer: usize, handle: &Type| {
        closing_interface(closer)
            && signatures.get(closer).and_then(|s|s.params.first()).is_some_and(|parameter|
                ffi::c_handle_pointee(handle)==ffi::c_handle_pointee(&parameter.ty))
    };
    let loan_only = |frame: &ir::PermissionFrame| {
        !frame.allocates && !frame.deallocates && frame.reads.is_empty() && frame.writes.is_empty()
            && frame.static_reads.is_empty() && frame.static_writes.is_empty() && frame.callbacks.is_empty()
            && frame.spawned_callbacks.is_empty() && frame.spawned_partitions.is_empty()
            && frame.lent_callbacks.is_empty() && frame.started_callbacks.is_empty() && frame.handle_borrows.is_empty()
    };
    let closes_loan = |id: usize| {
        let s = &signatures[id];
        matches!(s.foreign, Some(ForeignSignature { trust: Some(ForeignTrust::Declared { .. }), .. }))
            && s.allocation == AllocationEffect::Free && s.ret == Type::Unit && s.requires.is_empty() && s.ensures.is_empty()
            && matches!(s.params.as_slice(), [parameter] if ffi::c_scoped_loan(&parameter.ty).is_some())
            && s.permission_frame.as_ref().is_some_and(|f| f.handle == Some(EndLoan { parameter: 0 }) && loan_only(f))
    };
    let mut unavailable_wrappers=Vec::new();
    for (id, signature) in signatures.iter().enumerate() {
        let Some(frame) = &signature.permission_frame else {
            continue;
        };
        // An ordinary wrapper establishes a caller obligation, not new
        // foreign authority. Opaque borrowed resources can alias; their
        // identity supplies neither a dereference nor a disjointness proof.
        if signature.foreign.is_none() {
            // Compiler-generated timer effect frames do not declare handles.
            if frame.handle_borrows.is_empty() {
                continue;
            }
            let mut missing=Vec::new();
            let valid = signature.ffi.is_none()
                && signature.declared_ensures.is_none_or(|count|count==0)
                && frame.handle.is_none()
                && !frame.handle_borrows.is_empty()
                && frame.handle_borrows.len() <= 8
                && frame.callbacks.is_empty()
                && frame.spawned_callbacks.is_empty()
                && frame.spawned_partitions.is_empty()
                && frame.lent_callbacks.is_empty()
                && frame.started_callbacks.is_empty()
                && !signature.params.iter().any(|p| p.mutable && ffi::c_handle_type(&p.ty))
                && signature.params.iter().filter(|p| matches!(p.ty, Type::RawPtr { .. })).count() == frame.handle_borrows.len()
                && frame.handle_borrows.iter().all(|borrow| {
                    let Some(parameter)=signature.params.get(borrow.parameter) else{return false};
                    if borrow.closer==id {return false}
                    if project.unavailable_provider_slots.contains_key(&borrow.closer) {
                        // Only an ordinary, concrete authored wrapper may have
                        // a signature dependency on a typed missing Release.
                        // Foreign, trait and generated contracts keep their
                        // existing hard requirements.
                        let Some(entry)=project.functions.get(id) else{return false};
                        if entry.function.kind!=ast::FunctionKind::Runtime
                            || entry.function.origin!=ast::FunctionOrigin::Authored
                            || entry.trait_contract.is_some() || entry.bound_instance.is_some()
                            || signature.type_params!=0
                            || !provider_effects::abstract_release_matches(project,signatures,borrow.closer,&parameter.ty) {
                            return false;
                        }
                        missing.push(borrow.closer);
                        true
                    } else {
                        closes(borrow.closer,&parameter.ty)
                    }
                })
                && !ffi::c_handle_type(&signature.ret);
            if !valid {
                errors.push(Diagnostic::error("HUE-F013",
                    "Hue BorrowHandle requires one to eight immutable handle bindings, each with its matching trusted C closer, in a synchronous ordinary function",
                    frame.span));
            } else if !missing.is_empty() {
                missing.sort_unstable();missing.dedup();
                unavailable_wrappers.push((id,missing));
            }
            continue;
        }
        if !matches!(signature.foreign, Some(ForeignSignature {
            trust: Some(ForeignTrust::Declared { .. }), ..
        })) {
            continue;
        }
        let opaque_result = ffi::c_handle_type(&signature.ret);
        let bad_borrow = frame.handle_borrows.iter().find(|borrow| {
            borrow.closer == id || !closes(borrow.closer, &signature.params[borrow.parameter].ty)
        });
        let result = match frame.handle {
            Some(Loan { closer }) if closer == id || !closes_loan(closer) || !loan_only(frame)
                || signature.allocation != AllocationEffect::Free || !signature.ensures.is_empty()
                || !signature.params.iter().all(|p| ffi::c_scalar(&p.ty))
                || ffi::c_scoped_loan(&signature.ret).is_none()
                || signatures[closer].params[0].ty != signature.ret => Err("Loan requires an allocation-free scalar-input opener returning a writable closed C-layout raw pointer and a matching EndLoan function."),
            Some(EndLoan { .. }) if !closes_loan(id) => Err("EndLoan requires exactly one matching typed raw loan pointer, unit result, and no other effects or contracts."),
            _ if signature.params.iter().any(|p| p.ty.is_private_record_loan()) && !matches!(frame.handle, Some(EndLoan { .. })) => Err("A private Hue record pointer parameter is accepted only by its matching EndLoan declaration."),
            _ if ffi::c_scoped_loan(&signature.ret).is_some() && !matches!(frame.handle, Some(Loan { .. })) => Err("A trusted typed raw pointer return requires Loan(close)."),
            Some(Acquire { closer })
                if !ffi::c_owned_handle(&signature.ret)
                    || !frame.allocates
                    || !signature.ensures.is_empty()
                    || closer == id
                    || !closes(closer, &signature.ret) =>
            {
                Err(
                    "Acquire needs @fn, a writable opaque result, no ensures, and a Release function for the same C type.",
                )
            }
            Some(Release { .. }) if !closing_interface(id) => Err(
                "Release needs an allocation-free declaration with one writable opaque pointer parameter, unit result, and no req or ens.",
            ),
            None if opaque_result => Err("A trusted opaque pointer return needs Acquire(close)."),
            _ if bad_borrow.is_some() => {
                Err("BorrowHandle needs a Release function for the same C type.")
            }
            _ => Ok(()),
        };
        if let Err(reason) = result {
            let mut diagnostic =
                Diagnostic::error("HUE-F013", "Invalid opaque C handle protocol", frame.span);
            diagnostic.reason.push(reason.into());
            diagnostic.help.push("Declare the closing function with `effects: [Release(handle)]` and name it in Acquire and BorrowHandle.".into());
            if let Some(closer) =
                bad_borrow
                    .map(|borrow| borrow.closer)
                    .or_else(|| match frame.handle {
                        Some(Acquire { closer } | Loan { closer }) => Some(closer),
                        _ => None,
                    })
            {
                diagnostic.related.push(Related {
                    span: signatures[closer].declaration,
                    message: "Named closing function declared here".into(),
                });
            }
            errors.push(diagnostic);
        }
    }
    // Strip the complete frame before body lowering (not just the handle
    // clause): no read/write/borrow permission or other proof premise can
    // survive an unavailable signature. Retain only target reachability.
    for (id,missing) in unavailable_wrappers {
        signatures[id].permission_frame=None;
        signatures[id].unavailable_effect_closers=missing;
    }
}

fn type_of(
    ty: &ast::Type,
    errors: &mut Vec<Diagnostic>,
    behind_pointer: bool,
    abi: CAbi,
    lookup: &mut impl FnMut(&[String], &mut Vec<Diagnostic>) -> Option<TypeDependency>,
) -> Type {
    type_in_context(ty, errors, behind_pointer, false, abi, lookup)
}

fn type_in_context(
    ty: &ast::Type,
    errors: &mut Vec<Diagnostic>,
    behind_pointer: bool,
    read_only_trait_reference: bool,
    abi: CAbi,
    lookup: &mut impl FnMut(&[String], &mut Vec<Diagnostic>) -> Option<TypeDependency>,
) -> Type {
    use ast::TypeKind as A;
    match &ty.kind {
        A::Unit => Type::Unit,
        A::Tuple(elements) => {
            let fields = elements
                .iter()
                .map(|element| type_of(element, errors, false, abi, lookup))
                .collect();
            adts::tuple_type(fields, ty.span, errors)
        }
        A::Error => Type::Error,
        A::EnumSubset(base,members) => {
            let parent=type_of(base,errors,false,abi,lookup);
            let Type::Record(record)=&parent else{
                if parent!=Type::Error {errors.push(Diagnostic::error("HUE-T016","Enum subset requires a named parent enum",ty.span));}
                return Type::Error;
            };
            let (path,args)=match &base.kind{
                A::Named(path)=>(path,Vec::new()),
                A::Generic(path,args)=>(path,args.clone()),
                _=>{errors.push(Diagnostic::error("HUE-T016","Enum subset requires the declared parent enum name",ty.span));return Type::Error;}
            };
            let Some(payloads)=record.enum_payloads.as_ref().filter(|_|record.enum_subset().is_none()) else{
                errors.push(Diagnostic::error("HUE-T016","Enum subset requires the original parent enum",ty.span));return Type::Error;
            };
            if members.is_empty()||payloads.len()>128{
                errors.push(Diagnostic::error("HUE-T016","Enum subsets currently require a nonempty selection in an enum of at most 128 variants",ty.span));return Type::Error;
            }
            let mut variants=BTreeMap::new();
            for member in members{
                let mut variant_path=path.clone();variant_path.push(member.clone());
                let variant=type_of(&ast::Type{kind:if args.is_empty(){A::Named(variant_path)}else{A::Generic(variant_path,args.clone())},span:ty.span},errors,false,abi,lookup);
                let Type::Record(v)=&variant else{return Type::Error};
                let Some((name,tag))=v.enum_variant.as_ref() else{
                    errors.push(Diagnostic::error("HUE-T016","Enum subset member is not a visible variant",ty.span));return Type::Error;
                };
                if name!=&record.name||v.module!=record.module||v.type_args!=record.type_args||*tag>=payloads.len(){
                    errors.push(Diagnostic::error("HUE-T016","Enum subset member must belong to the same parent and type arguments",ty.span));return Type::Error;
                }
                let name=v.name.rsplit("::").next().unwrap_or(member).to_owned();
                if variants.insert(*tag,(name,variant)).is_some(){
                    errors.push(Diagnostic::error("HUE-T016","Enum subset cannot list a variant twice",ty.span));return Type::Error;
                }
            }
            if variants.len()==1{return variants.into_values().next().unwrap().1;}
            if variants.len()==payloads.len(){return parent;}
            if !(parent.is_copy()&&enum_copy_payload(&parent))
                && !(parent.needs_drop()&&crate::verify::can_transfer_owner(&parent)){
                errors.push(Diagnostic::error("HUE-T016","Proper enum subsets require a self-contained Copy parent or a supported closed owning parent with verified by-value transfer",ty.span));return Type::Error;
            }
            let mask=variants.keys().fold(0u128,|mask,&tag|mask|(1u128<<tag));
            let names=variants.into_values().map(|(name,_)|name).collect();
            Type::Record(Arc::new(record.with_enum_subset(ir::EnumSubset{mask,names})))
        }
        A::Projection(base,member) => {
            // Trait-free modules do not run associated specialization. Only
            // an actually resolved nominal parent enum can interpret the
            // remaining single-member projection as an exact variant.
            let mut probe=Vec::new();
            if matches!(&base.kind,A::Named(..)|A::Generic(..))
                && matches!(type_of(base,&mut probe,false,abi,lookup),Type::Record(r) if r.enum_payloads.is_some()&&r.enum_subset().is_none())
                && probe.is_empty(){
                return type_of(&ast::Type{kind:A::EnumSubset(base.clone(),vec![member.clone()]),span:ty.span},errors,behind_pointer,abi,lookup);
            }
            errors.push(Diagnostic::error("HUE-R009",
                "An associated output requires a resolved trait witness; import the trait or constrain the receiver",ty.span));
            Type::Error
        },
        A::AssociatedRef { .. } => {
            errors.push(Diagnostic::error("HUE-R009",
                "An associated output requires a resolved trait witness; import the trait or constrain the receiver",ty.span));
            Type::Error
        },
        A::COpaque {
            tag,
            header,
            is_union,
        } => opaque_c_type(
            tag,
            *is_union,
            header,
            ty.span.file,
            behind_pointer,
            ty.span,
            errors,
        ),
        A::Named(path) => {
            if let [name] = path.as_slice() {
                let builtin = crate::traits::canonical_name(name);
                match builtin {
                    "bool" => return Type::Bool,
                    "f32" => return Type::CFloat(32),
                    "f64" => return Type::CFloat(64),
                    "char" => return Type::Char,
                    "string" => return Type::String,
                    "str" if behind_pointer => return Type::Str,
                    "str" => {
                        errors.push(Diagnostic::error(
                            "HUE-T001",
                            "str is unsized; use &str or @str",
                            ty.span,
                        ));
                        return Type::Error;
                    }
                    _ => {}
                }
                if let Some(int) = integer_type(name) {
                    return Type::Int(int);
                }
            }
            match lookup(path, errors) {
                Some(TypeDependency::CAlias(Type::COpaque {
                    tag,
                    header,
                    file,
                    is_union,
                })) => opaque_c_type(
                    &tag,
                    is_union,
                    &header,
                    file,
                    behind_pointer,
                    ty.span,
                    errors,
                ),
                Some(TypeDependency::Record(Type::Record(record)))
                    if !record.type_args.is_empty() =>
                {
                    errors.push(Diagnostic::error(
                        "HUE-T015",
                        format!(
                            "{} type '{}' needs {} type argument(s)",
                            record.kind_name(),
                            path.join("::"),
                            record.type_args.len()
                        ),
                        ty.span,
                    ));
                    Type::Error
                }
                Some(TypeDependency::Record(resolved) | TypeDependency::CAlias(resolved)) => {
                    resolved
                }
                Some(TypeDependency::Trait(interface)) => {
                    interface.resolve(read_only_trait_reference, ty.span, errors)
                }
                Some(TypeDependency::Parameter(index)) => Type::TypeParam(index),
                Some(TypeDependency::Denied(message)) => {
                    errors.push(Diagnostic::error("HUE-T016", message, ty.span));
                    Type::Error
                }
                Some(TypeDependency::Standard(StandardItem::HashSet)) => Type::HashMap(Box::new(Type::Unit)),
                Some(TypeDependency::Standard(StandardItem::SlotKey)) => Type::SlotKey,
                Some(TypeDependency::Standard(StandardItem::CScalar(kind))) => match kind {
                    CScalar::Int => Type::I32,
                    CScalar::UInt => Type::Int(Int {
                        signed: false,
                        bits: 32,
                    }),
                    CScalar::Long if abi.long_bytes() == 4 => Type::I32,
                    CScalar::Long => Type::Int(Int {
                        signed: true,
                        bits: 64,
                    }),
                    CScalar::Char => Type::Int(Int {
                        signed: true,
                        bits: 8,
                    }),
                    CScalar::Size => Type::USIZE,
                    CScalar::Float => Type::CFloat(32),
                    CScalar::Double => Type::CFloat(64),
                    CScalar::Str if behind_pointer => Type::CStr,
                    CScalar::Str => {
                        errors.push(Diagnostic::error(
                            "HUE-F002",
                            "CStr needs a raw pointer or an owner",
                            ty.span,
                        ));
                        Type::Error
                    }
                },
                other => {
                    let (code, message) = match other {
                        Some(TypeDependency::Standard(StandardItem::Shared | StandardItem::Watch)) => (
                        "HUE-T015",
                        "shared storage requires a payload and a mode, such as Shared<i32, Local>".into(),
                    ),
                    Some(TypeDependency::Standard(StandardItem::Local | StandardItem::Atomic)) => (
                        "HUE-T015", "Local and Atomic are compile-time mode arguments".into(),
                    ),
                    Some(TypeDependency::Standard(StandardItem::SlotMap)) => (
                            "HUE-T015",
                            "SlotMap requires a payload type and a capacity, such as SlotMap<i32; 256>".into(),
                        ),
                        Some(TypeDependency::Standard(StandardItem::String)) => (
                            "HUE-T015", "String requires the owning storage form @String".into(),
                        ),
                        Some(TypeDependency::Standard(StandardItem::InlineString)) => (
                            "HUE-T015", "InlineString needs a byte capacity, such as InlineString<32>".into(),
                        ),
                        Some(_) => ("HUE-T015", format!("std type '{}' has no implementation in this frontend", path.join("::"))),
                        None => ("HUE-T001", format!("unknown type '{}'", path.join("::"))),
                    };
                    errors.push(Diagnostic::error(code, message, ty.span));
                    Type::Error
                }
            }
        }
        A::CapacityExpression(..) => {
            errors.push(Diagnostic::error("HUE-T015", "capacity expression needs a statically resolved compile-time value", ty.span));
            Type::Error
        }
        A::CapacityGeneric(path, payload, capacity) => {
            let mut specialized = path.clone();
            specialized.push(crate::syntax::value_member(&[*capacity]));
            if matches!(lookup(&specialized, errors), Some(TypeDependency::Record(_))) {
                return type_of(&ast::Type { kind: A::Generic(specialized, payload.clone()), span: ty.span }, errors, behind_pointer, abi, lookup);
            }
            let dependency = lookup(path, errors);
            let [payload]=payload.as_slice() else {
                errors.push(Diagnostic::error("HUE-T015","this standard capacity type takes exactly one element type",ty.span));return Type::Error;
            };
            if matches!(
                dependency,
                Some(TypeDependency::Standard(
                    StandardItem::Simd | StandardItem::SimdMask
                ))
            ) {
                let lane = type_of(payload, errors, false, abi, lookup);
                if Type::simd_shape(&lane, *capacity) && !(dependency == Some(TypeDependency::Standard(StandardItem::SimdMask)) && matches!(&lane, Type::RawPtr{..})) {
                    return if dependency == Some(TypeDependency::Standard(StandardItem::Simd)) {
                        Type::Simd(Box::new(lane), *capacity)
                    } else {
                        Type::SimdMask(Box::new(lane), *capacity)
                    };
                }
                if lane != Type::Error {
                    errors.push(Diagnostic::error(
                        "HUE-T015",
                        "portable SIMD requires 1 to 64 numeric or thin raw-pointer lanes; masks require numeric lanes",
                        ty.span,
                    ));
                }
                return Type::Error;
            }
            if dependency != Some(TypeDependency::Standard(StandardItem::SlotMap)) {
                errors.push(Diagnostic::error(
                    "HUE-T015",
                    "capacity arguments require a specialized record, std::collections::SlotMap or std::simd::Simd",
                    ty.span,
                ));
                return Type::Error;
            }
            let payload = type_of(payload, errors, false, abi, lookup);
            if !slot_payload(&payload) {
                if payload != Type::Error {
                    errors.push(Diagnostic::error(
                        "HUE-T015", "SlotMap currently requires a Copy payload with no embedded pointers or ownership", ty.span,
                    ));
                }
                return Type::Error;
            }
            Type::SlotMap(Box::new(payload), *capacity)
        }
        A::Generic(path, args) => {
            if matches!(path.as_slice(), [family, case] if family == "Option" && matches!(case.as_str(), "Some" | "None"))
                && let [payload] = args.as_slice()
            {
                let payload = type_of(payload, errors, false, abi, lookup);
                return option_variants::option_variant_type(path, payload, ty.span, errors)
                    .expect("qualified Option variant");
            }
            let dependency = lookup(path, errors);
            if dependency == Some(TypeDependency::Standard(StandardItem::HashMap)) {
                return hash_map::value_type(args, ty.span, abi, lookup, errors);
            }
            if let Some(TypeDependency::Record(Type::Record(record))) = &dependency
                && !record.type_args.is_empty()
            {
                if args.len() != record.type_args.len() {
                    errors.push(Diagnostic::error(
                        "HUE-T015",
                        format!(
                            "{} type '{}' needs {} type argument(s)",
                            record.kind_name(),
                            path.join("::"),
                            record.type_args.len()
                        ),
                        ty.span,
                    ));
                    return Type::Error;
                }
                let types = args
                    .iter()
                    .map(|arg| type_of(arg, errors, false, abi, lookup))
                    .collect::<Vec<_>>();
                if types.contains(&Type::Error) {
                    return Type::Error;
                }
                // A closed, ordinary generic record may specialize a direct
                // field to a supported owned String or Copy-element growable
                // array. Do not widen generic function argument inference,
                // enum payloads, ABI representations, invariant templates,
                // or recursively embedded parameterized containers here.
                let direct_owner_record = types.iter().any(generic_record_owner_argument) && !record.is_enum_type() && record.enum_variant.is_none()
                    && record.c_layout.is_none() && record.invariants.is_empty()
                    && record.prefix.is_none() && !record.scheduled_task
                    && record.fields.iter().all(|field| {
                        let Some(concrete)=generics::substitute(&field.ty,&|index|types.get(index).cloned()) else {return false};
                        generics::supported_argument(&concrete)
                            || matches!(field.ty,Type::TypeParam(_)) && generic_record_owner_argument(&concrete)
                    });
                let copy_argument = if record.is_enum_type() {
                    enum_copy_payload
                } else {
                    generics::supported_argument
                };
                if !types.iter().all(copy_argument)
                    && !(direct_owner_record && types.iter().all(|ty|generics::supported_argument(ty)||generic_record_owner_argument(ty))) {
                    errors.push(Diagnostic::error(
                        "HUE-T016",
                        format!(
                            "{} type arguments currently require self-contained Copy data",
                            record.kind_name()
                        ),
                        ty.span,
                    ));
                    return Type::Error;
                }
                if types.iter().any(adts::uninhabited_product) {
                    errors.push(Diagnostic::error(
                        "HUE-T016",
                        format!(
                            "{} type arguments currently need an inhabitable payload type",
                            record.kind_name()
                        ),
                        ty.span,
                    ));
                    return Type::Error;
                }
                let template = Type::Record(record.clone());
                let concrete = generics::substitute(&template, &|index| types.get(index).cloned())
                    .expect("checked type arity");
                if let Type::Record(layout) = &concrete
                    && !layout.fields.iter().all(|field| {
                        // Parameterized owner templates get their definitive
                        // geometry and element validity at concrete instantiation.
                        let template_owner = generic_record_owner_template(&field.ty);
                        !field.ty.needs_drop() || generic_record_owner_argument(&field.ty)
                            || (template_owner && generics::substitute(&field.ty, &|_| None).is_none())
                    }) && !record.is_enum_type()
                        && record.fields.iter().any(|field| generic_record_owner_template(&field.ty))
                {
                    errors.push(Diagnostic::error(
                        "HUE-T016", "generic owning record requires closed native payloads with valid element layouts", ty.span));
                    return Type::Error;
                }
                if let Type::Record(layout) = &concrete
                    && layout.cost > 256
                {
                    errors.push(Diagnostic::error(
                        "HUE-T016",
                        "record layout exceeds the projected field budget",
                        ty.span,
                    ));
                    return Type::Error;
                }
                return concrete;
            }
            if let Some(TypeDependency::Standard(
                item @ (StandardItem::Shared | StandardItem::Watch),
            )) = dependency
            {
                let [payload, mode] = args.as_slice() else {
                    errors.push(Diagnostic::error(
                        "HUE-T015",
                        "expected a payload type and a shared mode",
                        ty.span,
                    ));
                    return Type::Error;
                };
                let mode_name = if let A::Named(path) = &mode.kind {
                    lookup(path, errors)
                } else {
                    None
                };
                let mode = match mode_name {
                    Some(TypeDependency::Standard(StandardItem::Local)) => SharingMode::Local,
                    Some(TypeDependency::Standard(StandardItem::Atomic)) => SharingMode::Atomic,
                    _ => {
                        errors.push(Diagnostic::error(
                            "HUE-T015",
                            "shared mode must be std::memory::Local or std::memory::Atomic",
                            mode.span,
                        ));
                        return Type::Error;
                    }
                };
                let payload = type_of(payload, errors, false, abi, lookup);
                if !shared_payload(&payload) {
                    if payload != Type::Error {
                        errors.push(Diagnostic::error(
                            "HUE-T015", "shared payloads currently exclude pointers, Shared, Watch, and custom destruction", ty.span,
                        ));
                    }
                    return Type::Error;
                }
                return if item == StandardItem::Shared {
                    Type::Shared(Box::new(payload), mode)
                } else {
                    Type::Watch(Box::new(payload), mode)
                };
            }
            errors.push(Diagnostic::error(
                "HUE-T015",
                format!(
                    "generic type '{}' requires library or generic lowering support",
                    path.join("::")
                ),
                ty.span,
            ));
            Type::Error
        }
        A::Function {
            params,
            ret,
            allocation,
        } => {
            let function = Type::Function {
                params: params
                    .iter()
                    .map(|ty| type_of(ty, errors, false, abi, lookup))
                    .collect(),
                ret: Box::new(type_of(ret, errors, false, abi, lookup)),
                allocation: *allocation,
            };
            if function.contains_owning_enum_subset()||function.contains_mixed_owner_enum()||function.contains_subset_reference(){
                errors.push(Diagnostic::error("HUE-T016","Owning enum subsets require direct verified calls",ty.span));
                return Type::Error;
            }
            if existential::unsupported_position(
                &function,
                "in a function value type",
                ty.span,
                errors,
            ) {
                return Type::Error;
            }
            function
        }
        A::ArrayParam(_, name) => {
            errors.push(Diagnostic::error("HUE-T015",format!("unresolved array extent '{name}'; bind it on an associated array implementation"),ty.span));
            Type::Error
        }
        A::ArrayExtent(inner, extent) => {
            match crate::syntax::computed_extent(extent, None) {
                Ok(n) => type_of(&ast::Type { kind: A::InlineArray(inner.clone(), n), span: ty.span }, errors, false, abi, lookup),
                Err(message) => { errors.push(Diagnostic::error("HUE-T015", message, extent.span)); Type::Error }
            }
        }
        A::InlineArray(inner, n) => {
            let item = type_of(inner, errors, false, abi, lookup);
            if item.contains_owning_enum_subset(){
                errors.push(Diagnostic::error("HUE-T016","Owning enum subsets are currently direct by-value values, not array elements",ty.span));
                return Type::Error;
            }
            if !matches!(item, Type::TraitRef(_) | Type::TraitInline(_))
                && existential::unsupported_position(
                    &item,
                    "inside a nested array element",
                    inner.span,
                    errors,
                )
            {
                return Type::Error;
            }
            Type::Inline(Box::new(item), *n)
        }
        A::Owner(inner) if matches!(&inner.kind, A::Named(path) if path == &["str"]) => {
            Type::Owner(Box::new(Type::Str))
        }
        A::Owner(inner) => {
            let named = match &inner.kind {
                A::Named(path) => lookup(path, errors),
                _ => None,
            };
            if named == Some(TypeDependency::Standard(StandardItem::String)) {
                return Type::OwnedString;
            }
            if let Some(TypeDependency::Trait(interface)) = named {
                return interface.resolve_owner(inner.span, errors);
            }
            let allow_unsized = named
                == Some(TypeDependency::Standard(StandardItem::CScalar(
                    CScalar::Str,
                )));
            let owner = type_of(inner, errors, allow_unsized, abi, lookup);
            if owner.contains_owning_enum_subset(){
                errors.push(Diagnostic::error("HUE-T016","Owning enum subsets cannot be boxed",ty.span));
                return Type::Error;
            }
            if existential::unsupported_position(
                &owner,
                "inside a heap allocation",
                inner.span,
                errors,
            ) {
                return Type::Error;
            }
            Type::Owner(Box::new(owner))
        }
        A::HeapArray(inner) => {
            let item = type_of(inner, errors, false, abi, lookup);
            if item.contains_owning_enum_subset(){
                errors.push(Diagnostic::error("HUE-T016","Owning enum subsets are currently direct by-value values, not array elements",ty.span));
                return Type::Error;
            }
            if !matches!(
                item,
                Type::TraitRef(_) | Type::TraitOwner(_) | Type::TraitInline(_)
            ) && existential::unsupported_position(
                &item,
                "inside a growable heap array",
                inner.span,
                errors,
            ) {
                return Type::Error;
            }
            Type::HeapArray(Box::new(item))
        }
        A::Slice(inner) if behind_pointer => {
            let item = type_of(inner, errors, false, abi, lookup);
            if !matches!(item, Type::TraitRef(_))
                && existential::unsupported_position(
                    &item,
                    "inside a nested slice element",
                    inner.span,
                    errors,
                )
            {
                return Type::Error;
            }
            Type::Slice(Box::new(item))
        }
        A::Slice(inner) => {
            let item = type_of(inner, errors, false, abi, lookup);
            if !item.is_copy() || !item.heap_payload() {
                errors.push(Diagnostic::error(
                    "HUE-T048",
                    "data-stack elements must have a fixed, pointer-free Copy layout",
                    inner.span,
                ));
                return Type::Error;
            }
            Type::DataArray(Box::new(item), DEFAULT_DATA_STACK_CAPACITY)
        }
        A::RawPointer { mutable, inner } => {
            let pointee = type_of(inner, errors, true, abi, lookup);
            if pointee.contains_enum_subset()||pointee.contains_subset_reference(){
                errors.push(Diagnostic::error("HUE-T016","Enum subset storage is currently by-value only; do not expose it through a raw pointer",ty.span));return Type::Error;
            }
            if existential::unsupported_position(
                &pointee,
                "through a raw pointer",
                inner.span,
                errors,
            ) {
                return Type::Error;
            }
            Type::RawPtr {
                mutable: *mutable,
                inner: Box::new(pointee),
            }
        }
        A::Pointer {
            mutable: true,
            inner,
        } if matches!(&inner.kind, A::Named(path) if path == &["str"]) => {
            errors.push(Diagnostic::error(
                "HUE-T015",
                "writable str views require checked UTF-8 mutation",
                ty.span,
            ));
            Type::Error
        }
        A::Pointer { mutable, inner } => {
            let direct_reference = !mutable && matches!(&inner.kind, A::Named(_));
            let inner = type_in_context(inner, errors, true, direct_reference, abi, lookup);
            if inner.contains_subset_reference()
                ||inner.contains_enum_subset() && (*mutable||inner.direct_copy_subset().is_none()){
                errors.push(Diagnostic::error("HUE-T016","Only direct shared references to closed Copy enum subsets are supported",ty.span));return Type::Error;
            }
            if direct_reference && matches!(inner, Type::TraitRef(_)) {
                return inner;
            }
            if (*mutable || !existential::descriptor_collection(&inner))
                && existential::unsupported_position(&inner, "behind this pointer", ty.span, errors)
            {
                return Type::Error;
            }
            if let Type::COpaque { tag, .. } = &inner {
                errors.push(Diagnostic::error(
                    "HUE-F016",
                    format!("incomplete C type '{tag}' needs a raw pointer, not a Hue reference"),
                    ty.span,
                ));
                return Type::Error;
            }
            if *mutable && inner == Type::CStr {
                errors.push(Diagnostic::error(
                    "HUE-F002",
                    "writable CStr views could invalidate termination",
                    ty.span,
                ));
                Type::Error
            } else {
                Type::Ptr {
                    mutable: *mutable,
                    inner: Box::new(inner),
                }
            }
        }
        A::Option(inner) => {
            let item = type_of(inner, errors, false, abi, lookup);
            if existential::unsupported_position(&item, "inside Option", inner.span, errors) {
                return Type::Error;
            }
            Type::Option(Box::new(item))
        }
    }
}

fn opaque_c_type(
    tag: &str,
    is_union: bool,
    header: &std::sync::Arc<std::path::PathBuf>,
    file: usize,
    behind_pointer: bool,
    span: Span,
    errors: &mut Vec<Diagnostic>,
) -> Type {
    if behind_pointer {
        Type::COpaque {
            tag: tag.into(),
            is_union,
            header: header.clone(),
            file,
        }
    } else {
        let mut error = Diagnostic::error(
            "HUE-F016",
            format!("incomplete C type '{tag}' has no Hue value layout"),
            span,
        );
        error.help.push(format!(
            "Use `^{tag}` or `^mut {tag}` and access it through the C interface."
        ));
        errors.push(error);
        Type::Error
    }
}

fn ex(kind: K, ty: Type, span: Span) -> Expr {
    Expr { kind, ty, span }
}
fn error_expr(span: Span) -> Expr {
    ex(K::Error, Type::Error, span)
}

fn integer_type(name: &str) -> Option<Int> {
    let (&prefix, width) = crate::traits::canonical_name(name)
        .as_bytes()
        .split_first()?;
    if !matches!(prefix, b'i' | b'u') {
        return None;
    }
    let bits = std::str::from_utf8(width).ok()?.parse().ok()?;
    matches!(bits, 8 | 16 | 32 | 64).then_some(Int {
        signed: prefix == b'i',
        bits,
    })
}

fn integer_bits_op(name: &str) -> Option<ir::IntBitsOp> {
    Some(match name {
        "shl" => ir::IntBitsOp::Shl,
        "shr" => ir::IntBitsOp::Shr,
        "bit_and" => ir::IntBitsOp::And,
        "bit_or" => ir::IntBitsOp::Or,
        "bit_xor" => ir::IntBitsOp::Xor,
        "wrapping_add" => ir::IntBitsOp::WrapAdd,
        "wrapping_sub" => ir::IntBitsOp::WrapSub,
        "wrapping_mul" => ir::IntBitsOp::WrapMul,
        _ => return None,
    })
}
// Only closed ownership shapes may appear in generic record templates.
// Type parameters stand for self-contained Copy data; their concrete native
// element layouts are validated after substitution, never assumed here.
fn generic_record_owner_template(ty: &Type) -> bool {
    match ty {
        Type::OwnedString => true,
        Type::HeapArray(item) => generics::supported_argument(item)
            && (generics::substitute(item, &|_| None).is_none()
                || (item.growable_element() && crate::layout::value(item).is_some_and(|l| l.size > 0))),
        Type::Option(payload) => generic_record_owner_template(payload),
        Type::Record(record) => ty.needs_drop() && !record.is_enum_type()
            && record.enum_variant.is_none() && record.c_layout.is_none()
            && record.invariants.is_empty() && record.prefix.is_none() && !record.scheduled_task
            && record.fields.iter().all(|field| generics::supported_argument(&field.ty)
                || generic_record_owner_template(&field.ty)),
        _ => false,
    }
}
fn generic_record_owner_argument(ty:&Type)->bool{
    match ty{
        Type::OwnedString=>true,
        Type::Option(payload)=>generic_record_owner_argument(payload)
            && crate::layout::value(ty).is_some(),
        Type::HeapArray(item)=>generics::supported_argument(item)
            && crate::layout::value(item).is_some_and(|layout|layout.size>0)
            && item.growable_element(),
        // A closed, ordinary owned record can transit through another
        // inline product without boxing or copying. Reject foreign layout,
        // open invariants, borrowed/raw storage, and resource-bearing enums.
        Type::Record(record)=>ty.needs_drop()
            && !record.is_enum_type() && record.enum_variant.is_none()
            && record.c_layout.is_none() && record.invariants.is_empty()
            && record.prefix.is_none() && !record.scheduled_task
            && record.native_layout().is_some()
            && record.fields.iter().all(|field|
                generics::supported_argument(&field.ty)||generic_record_owner_argument(&field.ty)),
        _=>false,
    }
}
const DEFAULT_DATA_STACK_CAPACITY: usize = 64;
const MAX_DATA_STACK_ELEMENTS: u128 = 4096;
const MAX_DATA_STACK_BYTES: u64 = 1024 * 1024;
const MAX_VIRTUAL_DATA_STACK_BYTES: u64 = 2 * 1024 * 1024 * 1024;

fn data_stack_position(span: Span) -> Diagnostic {
    let mut error = Diagnostic::error(
        "HUE-T048",
        "a data-stack array requires its own local binding",
        span,
    );
    error.help.push("Pass an initialized slice of the array, or use an inline fixed array or heap owner for transferable storage.".into());
    error
}

fn element(ty: &Type) -> Option<&Type> {
    match ty {
        Type::Inline(inner, _)
        | Type::HeapArray(inner)
        | Type::DataArray(inner, _)
        | Type::Slice(inner) => Some(inner),
        Type::Ptr { inner, .. } => match inner.as_ref() {
            Type::Inline(item, _) | Type::HeapArray(item) | Type::Slice(item) => Some(item),
            _ => None,
        },
        _ => None,
    }
}

// Most scopes bind only a few user names. Store their local indices
// directly, without copying names or exposing unnamed temporaries. Promote
// on the first overflow to bound lookup cost in generated functions.
const INLINE_BINDINGS: usize = 6;

enum Bindings {
    Inline {
        ids: [usize; INLINE_BINDINGS],
        len: usize,
    },
    Table(HashMap<String, usize>),
}

impl Default for Bindings {
    fn default() -> Self {
        Self::Inline {
            ids: [0; INLINE_BINDINGS],
            len: 0,
        }
    }
}

impl Bindings {
    fn find(&self, locals: &[Local], name: &str) -> Option<usize> {
        match self {
            Self::Inline { ids, len } => ids[..*len]
                .iter()
                .rev()
                .copied()
                .find(|&id| locals[id].name == name),
            Self::Table(map) => map.get(name).copied(),
        }
    }

    fn insert(&mut self, locals: &[Local], id: usize) -> Option<usize> {
        if let Self::Inline { ids, len } = self {
            if *len < INLINE_BINDINGS {
                let old = ids[..*len]
                    .iter()
                    .rev()
                    .copied()
                    .find(|&prev| locals[prev].name == locals[id].name);
                ids[*len] = id;
                *len += 1;
                return old;
            }
            let mut map = HashMap::with_capacity(INLINE_BINDINGS + 1);
            for &prev in ids.iter() {
                map.insert(locals[prev].name.clone(), prev);
            }
            *self = Self::Table(map);
        }
        let Self::Table(map) = self else {
            unreachable!()
        };
        map.insert(locals[id].name.clone(), id)
    }
}

#[derive(Default)]
struct Scope {
    stage_indices: HashMap<String, u64>,
    stage_fields: HashMap<String, staged_control::Field>,
    names: Bindings,
    locals: Vec<usize>,
    restore_allocator: ir::AllocatorMode,
}
struct LoopScope {
    next: usize,
    exit: usize,
    depth: usize,
    has_break: bool,
}

struct Lower<'a> {
    project: &'a Project,
    signatures: &'a [Signature],
    record_types: &'a [Type],
    errors: &'a mut Vec<Diagnostic>,
    id: usize,
    active_signature: Option<Signature>,
    type_arguments: Vec<Type>,
    specializations: Option<&'a RefCell<staged_generics::Instances>>,
    locals: Vec<Local>,
    blocks: Vec<ir::Block>,
    scopes: Vec<Scope>,
    allocator: ir::AllocatorMode,
    allocator_refs: Vec<(Vec<String>, ir::AllocatorMode)>,
    loops: Vec<LoopScope>,
    current: Option<usize>,
    result_visible: bool,
    result_override: Option<Type>,
    direct_postcondition: bool,
    proof_depth: usize,
    proof_fuel: usize,
    proof_frames: Vec<contracts::Frame>,
    proof_stack: Vec<contracts::Definition>,
    proof_module: Option<usize>,
    used_proof_call: bool,
    used_variant_dispatch: bool,
    used_staged_specialization: bool,
    scoped_callees: Vec<(CallPath, usize)>,
    proof_binders: Vec<(String, usize, Type)>,
    staged_block: bool,
    closure_loop_boundaries: Vec<usize>,
    expansion_budget: usize,
    callees: BTreeMap<Vec<String>, usize>,
    explicit_trait_callees: Vec<(ast::TraitMethodPath, usize)>,
    type_refs: BTreeMap<Vec<String>, TypeDependency>,
    c_constants: BTreeMap<(usize, Vec<String>), (Int, i128)>,
    static_refs: BTreeMap<(usize, Vec<String>), Arc<ir::Static>>,
    variants: BTreeMap<(usize, Vec<String>), (usize, usize, Type)>,
    restricted_fields: BTreeSet<(usize, usize, ast::Visibility, bool)>,
    trait_queries:BTreeSet<(usize,Vec<String>,String,Vec<String>,bool)>,
    iteration_cost: Option<resources::IterationCost>,
}

impl<'a> Lower<'a> {
    fn paired_local_witness(&self,index:usize)->Option<&crate::resolve::BoundInstance> {
        let a=self.project.functions[self.id].bound_instance.as_ref()?;let b=a.secondary.as_ref()?;
        if a.method_input==Some(index){Some(a)}else if b.method_input==Some(index){Some(b)}else{None}
    }
    fn second_bound_receiver(&self)->Option<&Type> {
        let slot=self.project.functions[self.id].bound_instance.as_ref()?.secondary.as_ref()?.method_input?;
        Some(&self.signatures[self.id].params.get(slot)?.ty)
    }
    fn bound_receiver(&self) -> Option<&Type> {
        self.project
            .functions
            .get(self.id)?
            .bound_instance
            .as_ref()?;
        let index=self.project.functions[self.id].bound_instance.as_ref()?.method_input.unwrap_or(0);
        let ty = &self.signatures[self.id].params.get(index)?.ty;
        Some(match ty {
            Type::Ptr { inner, .. } if matches!(inner.as_ref(), Type::Slice(_)) => {
                bound_view_element(ty)?
            }
            Type::Ptr { inner, .. } => inner.as_ref(),
            _ => ty,
        })
    }

    fn bound_method_target(&self, receiver: &Type, name: &str) -> Option<usize> {
        if self.project.functions[self.id].bound_instance.as_ref()?.method_input.is_some() {return None;}
        let bound = self.bound_receiver()?;
        if receiver != bound
            && !matches!(receiver, Type::Ptr { inner, .. } if inner.as_ref() == bound)
        {
            return None;
        }
        self.project.functions[self.id]
            .bound_instance
            .as_ref()?
            .methods
            .get(name)
            .copied()
    }

    fn new(
        project: &'a Project,
        signatures: &'a [Signature],
        record_types: &'a [Type],
        id: usize,
        errors: &'a mut Vec<Diagnostic>,
    ) -> Self {
        Self::with_frame(
            project,
            signatures,
            record_types,
            id,
            errors,
            signatures[id].params.clone(),
        )
    }

    fn with_frame(
        project: &'a Project,
        signatures: &'a [Signature],
        record_types: &'a [Type],
        id: usize,
        errors: &'a mut Vec<Diagnostic>,
        locals: Vec<Local>,
    ) -> Self {
        let mut cx = Self {
            project,
            signatures,
            record_types,
            errors,
            id,
            active_signature: None,
            type_arguments: Vec::new(),
            specializations: None,
            locals,
            blocks: Vec::new(),
            scopes: vec![Scope::default()],
            allocator: project
                .functions
                .get(id)
                .map_or(ir::AllocatorMode::Inherit, |entry| {
                    project.module_allocator_mode(entry.module)
                }),
            allocator_refs: Vec::new(),
            loops: Vec::new(),
            current: None,
            result_visible: false,
            result_override: None,
            direct_postcondition: false,
            proof_depth: 0,
            proof_fuel: 0,
            proof_frames: Vec::new(),
            proof_stack: Vec::new(),
            proof_module: None,
            used_proof_call: false,
            used_variant_dispatch: false,
            used_staged_specialization: false,
            scoped_callees: Vec::new(),
            proof_binders: Vec::new(),
            staged_block: false,
            closure_loop_boundaries: Vec::new(),
            expansion_budget: staged_control::MAX_EXPANSION,
            callees: BTreeMap::new(),
            explicit_trait_callees: Vec::new(),
            type_refs: BTreeMap::new(),
            c_constants: BTreeMap::new(),
            static_refs: BTreeMap::new(),
            variants: BTreeMap::new(),
            restricted_fields: BTreeSet::new(),
            trait_queries:BTreeSet::new(),
            iteration_cost: None,
        };
        cx.current = Some(cx.block());
        for param in 0..cx.locals.len() {
            if cx.scopes[0].names.insert(&cx.locals, param).is_some() {
                let name = &cx.locals[param].name;
                cx.error(
                    "HUE-T002",
                    format!("duplicate parameter '{name}'"),
                    cx.locals[param].span,
                );
            }
            cx.scopes[0].locals.push(param);
        }
        cx
    }

    fn current_signature(&self) -> &Signature {
        self.active_signature
            .as_ref()
            .unwrap_or(&self.signatures[self.id])
    }

    fn type_in_body(&mut self, ty: &ast::Type, module: usize) -> Type {
        let staged=self.staged_type_paths();
        let resolved=if staged.is_empty(){
            resolved_type(
                ty,self.errors,self.project,module,self.record_types,
                &self.project.functions[self.id].function.generics,&mut self.type_refs,
            )
        }else{
            let project=self.project;
            let layouts=self.record_types;
            let params=&project.functions[self.id].function.generics;
            let dependencies=&mut self.type_refs;
            type_of(ty,self.errors,false,project.c_abi,&mut |path,errors|{
                if let [binder,member]=path
                    && member=="Type"
                    && let Some(ty)=staged.get(binder)
                {
                    // The record reflected by fields_of is already a normal
                    // type dependency; this local alias is not a global symbol.
                    return Some(TypeDependency::CAlias(ty.clone()));
                }
                if let [name]=path
                    && let Some(index)=params.iter().position(|param|param==name)
                {return Some(TypeDependency::Parameter(index));}
                let resolved=lookup_type(project,module,path,0,&mut |id,_|layouts[id].clone(),errors)?;
                dependencies.insert(path.to_vec(),resolved.clone());
                Some(resolved)
            })
        };
        let resolved = substitute_bound_receiver(substitute_bound_receiver(resolved, self.bound_receiver()),self.second_bound_receiver());
        if self.type_arguments.is_empty() {
            resolved
        } else {
            generics::substitute(&resolved, &|index| self.type_arguments.get(index).cloned())
                .unwrap_or(Type::Error)
        }
    }

    fn lower_body(&mut self, function: &ast::Function) {
        if let Some(cost) = function.cost.as_deref() {
            self.iteration_cost = resources::IterationCost::start(
                cost,
                &self.current_signature().params.clone(),
                self.errors,
            );
        }
        let ret = self.current_signature().ret.clone();
        self.enter();
        if function.foreign.is_some() || self.project.is_unavailable_slot(self.id) {
            self.end(T::Unreachable);
        } else {
            self.statements(&function.body);
        }
        if self.current.is_some() {
            let span = function.body.span;
            let value = if let Some(tail) = &function.body.tail {
                self.value(tail, Some(&ret))
            } else {
                if ret != Type::Unit && ret != Type::Error {
                    self.error(
                        "HUE-T009",
                        "function can finish without returning a value",
                        span,
                    );
                }
                ex(K::Unit, Type::Unit, span)
            };
            self.return_value(value, span);
        } else if let Some(tail) = &function.body.tail {
            self.in_unreachable(|cx| {
                let value = cx.value(tail, Some(&ret));
                cx.emit(I::Eval(value), tail.span);
            });
        }
    }

    fn error(&mut self, code: &str, message: impl Into<String>, span: Span) {
        self.errors.push(Diagnostic::error(code, message, span));
    }

    fn block(&mut self) -> usize {
        let id = self.blocks.len();
        self.blocks.push(ir::Block {
            instructions: Vec::new(),
            end: T::Unreachable,
            allocator: self.allocator,
        });
        id
    }

    fn emit(&mut self, kind: I, span: Span) {
        if let Some(block) = self.current {
            self.blocks[block].instructions.push(Instr { kind, span });
        }
    }

    fn end(&mut self, term: T) {
        if let Some(block) = self.current.take() {
            self.blocks[block].end = term;
        }
    }

    fn enter(&mut self) {
        self.scopes.push(Scope {
            restore_allocator: self.allocator,
            ..Scope::default()
        });
    }

    fn cleanup(&mut self, depth: usize, span: Span) {
        let Some(block) = self.current else { return };
        let instructions = &mut self.blocks[block].instructions;
        for scope in self.scopes[depth..].iter().rev() {
            instructions.extend(scope.locals.iter().rev().map(|&id| Instr {
                kind: I::End(id),
                span,
            }));
        }
    }

    fn leave(&mut self, span: Span) {
        self.cleanup(self.scopes.len() - 1, span);
        let scope = self.scopes.pop().unwrap();
        self.switch_allocator(scope.restore_allocator);
    }

    fn reserve(&mut self, name: &str, ty: Type, mutable: bool, span: Span, scoped: bool) -> usize {
        let id = self.locals.len();
        self.locals.push(Local {
            name: name.into(),
            ty,
            mutable,
            span,
        });
        if scoped {
            self.scopes.last_mut().unwrap().locals.push(id);
        }
        id
    }

    fn bind(&mut self, name: &str, ty: Type, mutable: bool, init: Option<Expr>, span: Span) {
        let id = self.reserve(name, ty, mutable, span, true);
        self.scopes
            .last_mut()
            .unwrap()
            .names
            .insert(&self.locals, id);
        self.emit(I::Live(id, init), span);
    }

    fn local(&self, id: usize, span: Span) -> Expr {
        ex(K::Local(id), self.locals[id].ty.clone(), span)
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.names.find(&self.locals, name))
    }

    fn return_value(&mut self, value: Expr, span: Span) {
        if self.current.is_none() {
            return;
        }
        let slot = self.reserve("<return>", value.ty.clone(), false, span, false);
        self.emit(I::Live(slot, Some(value)), span);
        self.cleanup(0, span);
        self.end(T::Return(self.local(slot, span)));
    }

    fn statements(&mut self, block: &ast::Block) {
        for (index, stmt) in block.stmts.iter().enumerate() {
            if let S::Allocator(directive) = &stmt.kind {
                if index == 0 {
                    self.select_allocator(directive);
                } else {
                    self.error(
                        "HUE-T046",
                        "The allocator directive must be the first statement in a block",
                        directive.span,
                    );
                }
                continue;
            }
            let inferred=if let S::Let{name,ty:Some(ty),init:Some(init),..}=&stmt.kind
                && matches!(ty.kind,ast::TypeKind::Slice(_))
                && let E::Array(values)=&init.kind {
                let function=&self.project.functions[self.id].function;
                let immutable=function.params.iter().enumerate().filter(|(i,p)|!p.mutable && self.find(&p.name)==Some(*i)).map(|(_,p)|p.name.clone()).collect();
                let bounds=data_stack_capacity::parameter_bounds(&immutable,&function.requires,&block.stmts[..index]);
                data_stack_capacity::inferred_capacity(name,values.len(),&block.stmts[index+1..],block.tail.as_deref(),&bounds)
            } else {None};
            if self.current.is_some() {
                self.statement(stmt,inferred);
            } else {
                self.in_unreachable(|cx| cx.statement(stmt,inferred));
            }
        }
    }

    fn check_in_place_visibility(&mut self, layout: &ir::Record, span: Span) {
        let scope = self.proof_scope_module();
        for field in &layout.fields {
            if !field.visibility.is_exported() {
                self.restricted_fields
                    .insert((scope, layout.module, field.visibility, true));
                if !self.project.visible(scope, layout.module, field.visibility) {
                    self.error(
                        "HUE-T016",
                        format!("field '{}' {}", field.name, field.visibility.denial()),
                        span,
                    );
                }
            }
            if let Type::Record(child) = &field.ty
                && child.prefix.is_some()
            {
                self.check_in_place_visibility(child, span);
            }
        }
    }

    fn select_allocator(&mut self, directive: &ast::Directive) {
        let module = self
            .project
            .functions
            .get(self.id)
            .filter(|entry| entry.function.kind == ast::FunctionKind::Runtime)
            .map(|entry| entry.module);
        let Some(module) = module
            .filter(|_| !self.staged_block && self.proof_depth == 0 && self.proof_module.is_none())
        else {
            self.error(
                "HUE-T046",
                "Scoped allocation applies only to executable blocks",
                directive.span,
            );
            return;
        };
        let E::Path(path) = &directive.argument.kind else {
            self.error(
                "HUE-T046",
                "Expected an allocator provider path",
                directive.argument.span,
            );
            return;
        };
        let Some(mode) = self.project.allocator_mode(module, path) else {
            self.error(
                "HUE-M014",
                "Selected allocator has no verified adapter",
                directive.argument.span,
            );
            return;
        };
        if mode == ir::AllocatorMode::Heap
            && (self.project.target == crate::resolve::TargetKind::Freestanding
                || self.project.slot_provider().is_some())
        {
            self.error(
                "HUE-M013",
                "The hosted Heap provider requires a hosted target without a custom slot provider",
                directive.span,
            );
            return;
        }
        if matches!(mode, ir::AllocatorMode::SlotProvider(_))
            && self.project.slot_provider().is_none()
        {
            self.error(
                "HUE-M014",
                "Select a custom slot provider at the executable root before adding another pool",
                directive.span,
            );
            return;
        }
        self.allocator_refs.push((path.clone(), mode));
        self.switch_allocator(mode);
    }

    fn switch_allocator(&mut self, mode: ir::AllocatorMode) {
        if self.allocator == mode {
            return;
        }
        self.allocator = mode;
        if let Some(current) = self.current {
            if self.blocks[current].instructions.is_empty() {
                self.blocks[current].allocator = mode;
            } else {
                let next = self.block();
                self.end(T::Goto(next));
                self.current = Some(next);
            }
        }
    }

    fn in_unreachable(&mut self, check: impl FnOnce(&mut Self)) {
        let breaks: Vec<_> = self.loops.iter().map(|scope| scope.has_break).collect();
        self.current = Some(self.block());
        check(self);
        self.current = None;
        for (scope, has_break) in self.loops.iter_mut().zip(breaks) {
            scope.has_break = has_break;
        }
    }

    fn statement(&mut self, stmt: &ast::Stmt, inferred:Option<usize>) {
        if self.project.functions[self.id].function.kind == ast::FunctionKind::Lemma
            && !matches!(stmt.kind, S::Assert(_) | S::Expr(_))
        {
            self.error("HUE-T012", "verified contract bodies contain only assertions and verified contract applications", stmt.span);
            return;
        }
        match &stmt.kind {
            S::Allocator(_) => {
                unreachable!("block allocator is handled before lowering statements")
            }
            S::LetDestructure { pattern, ty, init } => {
                let declared = ty
                    .as_ref()
                    .map(|ty| self.type_in_body(ty, self.proof_scope_module()));
                let value = self.value(init, declared.as_ref());
                self.let_product(pattern, value, stmt.span);
            }
            S::Let {
                name,
                mutable,
                ty,
                init,
            } => {
                let declared = ty.as_ref().map(|ty| self.type_in_body(ty, self.project.functions[self.id].module));
                if let Some(Type::DataArray(item, capacity)) = declared.as_ref() {
                    if self.staged_block
                        || self.project.functions[self.id].function.kind
                            != ast::FunctionKind::Runtime
                    {
                        self.errors.push(data_stack_position(stmt.span));
                        return;
                    }
                    let Some(init) = init.as_ref() else {
                        self.error(
                            "HUE-T048",
                            "initialize a data-stack array with [] or data_stack(capacity)",
                            stmt.span,
                        );
                        return;
                    };
                    let value = self.data_stack_initializer(init, item, inferred, *capacity);
                    self.bind(name, value.ty.clone(), *mutable, Some(value), stmt.span);
                    return;
                }
                if declared.as_ref().is_some_and(Type::contains_data_array) {
                    self.errors.push(data_stack_position(stmt.span));
                    return;
                }
                let init = init.as_ref().map(|e| self.value(e, declared.as_ref()));
                if init
                    .as_ref()
                    .is_some_and(|expr| expr.ty.contains_data_array())
                {
                    self.errors.push(data_stack_position(stmt.span));
                    return;
                }
                let ty = declared
                    .or_else(|| init.as_ref().map(|e| e.ty.clone()))
                    .unwrap_or_else(|| {
                        self.error(
                            "HUE-T003",
                            "an uninitialized binding needs a type",
                            stmt.span,
                        );
                        Type::Error
                    });
                if init.is_none() && !*mutable {
                    self.error(
                        "HUE-T003",
                        "an uninitialized binding must be declared with let mut",
                        stmt.span,
                    );
                }
                if let Type::Record(layout) = &ty
                    && layout.in_place()
                {
                    if init.is_some()
                        || self.staged_block
                        || self.project.functions[self.id].function.kind
                            != ast::FunctionKind::Runtime
                    {
                        self.error("HUE-T049", "construct a record with an initialized prefix in place with let mut and zero length", stmt.span);
                        return;
                    }
                    // In-place construction requires the same access as a literal,
                    // including the array field that receives no initial store.
                    self.check_in_place_visibility(layout, stmt.span);
                }
                self.bind(name, ty, *mutable, init, stmt.span);
            }
            S::Expr(e)
                if self.project.functions[self.id].function.kind == ast::FunctionKind::Lemma =>
            {
                if !self.apply_contract(e) {
                    self.error(
                        "HUE-T012",
                        "use `#assert` or apply a named verified contract in this proof body",
                        e.span,
                    );
                }
            }
            S::Expr(e) => self.effect(e),
            S::Assert(predicate) => {
                if !self.apply_contract(predicate) {
                    let proof = self.predicate(predicate);
                    self.emit(I::AssertProof(proof), stmt.span);
                }
            }
            S::UncheckedRead {
                name,
                value,
                reason,
            } => {
                if self.staged_block
                    || self.proof_depth != 0
                    || self.project.functions[self.id].function.kind != ast::FunctionKind::Runtime
                    || reason.trim().is_empty()
                {
                    self.error(
                        "HUE-T012",
                        "an unchecked read needs a reason and an executable function body",
                        stmt.span,
                    );
                    return;
                }
                let read = self.value(value, None);
                // The source and lowered expressions must identify one read.
                // The base and index cannot contain calls.
                let direct = matches!(&value.kind, E::Index(base, index)
                    if matches!(index.kind, E::Path(_))
                    && (matches!(base.kind, E::Path(_)) || matches!(&base.kind, E::Unary(UnOp::Deref, p) if matches!(p.kind, E::Path(_)))));
                if !direct || read.unchecked_array_read().is_none() {
                    self.error("HUE-T012", "unchecked bounds require one nonempty fixed integer array, a usize local index and an immutable result binding", value.span);
                    return;
                }
                let id = self.reserve(name, read.ty.clone(), false, stmt.span, true);
                self.scopes
                    .last_mut()
                    .unwrap()
                    .names
                    .insert(&self.locals, id);
                self.emit(I::UncheckedRead(id, read, reason.clone()), stmt.span);
            }
            S::Trust(predicate, reason) => {
                if self.staged_block
                    || self.proof_depth != 0
                    || self.project.functions[self.id].function.kind != ast::FunctionKind::Runtime
                    || reason.trim().is_empty()
                {
                    self.error(
                        "HUE-T012",
                        "a local trust premise needs a reason and an executable function body",
                        stmt.span,
                    );
                    return;
                }
                // Keep this fragment total and directly instrumentable. No
                // dereferences, calls, implicit temporaries or arithmetic.
                let comparison = self.predicate(predicate);
                let operand = |source: &ast::Expr, expr: &Expr| {
                    matches!(expr.ty, Type::Int(_))
                        && matches!(
                            (&source.kind, &expr.kind),
                            (E::Int(_), K::Int(_)) | (E::Path(_), K::Local(_))
                        )
                };
                if !matches!((&predicate.kind, &comparison.kind),
                    (E::Binary(_, a, b), K::Binary(BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, left, right))
                    if operand(a, left) && operand(b, right))
                {
                    self.error(
                        "HUE-T012",
                        "local trust requires one comparison of integer locals or literals",
                        predicate.span,
                    );
                    return;
                }
                self.emit(I::Trust(comparison, reason.clone()), stmt.span);
            }
            S::Check(predicate) => {
                if self.staged_block
                    || self.proof_depth != 0
                    || self.project.functions[self.id].function.kind != ast::FunctionKind::Runtime
                {
                    self.error(
                        "HUE-T012",
                        "a runtime check needs an executable function body",
                        stmt.span,
                    );
                    return;
                }
                // A check must evaluate its operand under the incoming facts.
                // Only normal control flow across the true edge refines them.
                let condition = self.control_condition(predicate);
                let yes = self.block();
                let no = self.block();
                self.end(T::Branch { condition, yes, no });
                self.blocks[no].end = T::RequirementFailed;
                self.current = Some(yes);
            }
            S::Return(_) if !self.closure_loop_boundaries.is_empty() => {
                self.error("HUE-T013", "scoped closures currently yield a tail expression; return may not exit the enclosing function", stmt.span);
            }
            S::RequirementFailed if !self.closure_loop_boundaries.is_empty() => {
                self.error("HUE-T013", "a scoped closure may not exit its enclosing function", stmt.span);
            }
            S::Return(_) if self.staged_block => {
                self.error(
                    "HUE-C002",
                    "a compile-time block yields a tail expression; return exits only functions",
                    stmt.span,
                );
            }
            S::RequirementFailed => self.end(T::RequirementFailed),
            S::Return(value) => {
                let ret = self.current_signature().ret.clone();
                let value = if let Some(value) = value {
                    self.value(value, Some(&ret))
                } else {
                    self.coerce(ex(K::Unit, Type::Unit, stmt.span), &ret)
                };
                self.return_value(value, stmt.span);
            }
            S::While {
                condition,
                invariants,
                body,
            } => self.loop_body(Some(condition), invariants, body),
            S::Loop { invariants, body } => self.loop_body(None, invariants, body),
            S::For {
                binding,
                iterable,
                invariants,
                body,
            } => self.for_loop(binding, iterable, invariants, body),
            S::ForFields { name, source, body } => self.staged_fields(name, source, body),
            S::ForRange {
                staged: true,
                name,
                start,
                end,
                body,
                ..
            } => self.staged_range(name, start, end, body),
            S::ForRange {
                staged: false,
                name,
                start,
                end,
                invariants,
                body,
            } => self.for_range(name, start, end, invariants, body),
            S::Break | S::Continue if self.closure_loop_boundaries.last().is_some_and(|base| self.loops.len() <= *base) => {
                self.error("HUE-T010", "loop control may not escape a scoped closure", stmt.span);
            }
            S::Break | S::Continue => {
                if let Some(target) = self.loops.last_mut() {
                    let depth = target.depth;
                    let dest = if matches!(stmt.kind, S::Break) {
                        target.has_break = true;
                        target.exit
                    } else {
                        target.next
                    };
                    self.cleanup(depth, stmt.span);
                    self.end(T::Goto(dest));
                } else {
                    self.error("HUE-T010", "loop control used outside a loop", stmt.span);
                }
            }
        }
    }

    fn body(&mut self, block: &ast::Block) {
        self.enter();
        self.statements(block);
        if let Some(tail) = &block.tail {
            if self.current.is_some() {
                self.effect(tail);
            } else {
                self.in_unreachable(|cx| cx.effect(tail));
            }
        }
        self.leave(block.span);
    }

    fn loop_body(
        &mut self,
        condition: Option<&ast::Expr>,
        invariants: &[ast::Expr],
        body: &ast::Block,
    ) {
        self.record_iterations(condition.map_or(body.span, |expr| expr.span), || None);
        let head = self.block();
        let entry = self.block();
        let exit = self.block();
        self.end(T::Goto(head));
        self.current = Some(head);
        for invariant in invariants {
            let value = self.predicate(invariant);
            self.emit(I::Assert(value), invariant.span);
        }
        if let Some(condition) = condition {
            let condition = self.control_condition(condition);
            self.end(T::Branch {
                condition,
                yes: entry,
                no: exit,
            });
        } else {
            self.end(T::Goto(entry));
        }
        self.loops.push(LoopScope {
            next: head,
            exit,
            depth: self.scopes.len(),
            has_break: false,
        });
        self.current = Some(entry);
        self.body(body);
        self.end(T::Goto(head));
        let control = self.loops.pop().unwrap();
        self.current = (condition.is_some() || control.has_break).then_some(exit);
    }

    fn for_indexed(
        &mut self,
        binding: &ast::ForBinding,
        array: Expr,
        item: Type,
        invariants: &[ast::Expr],
        body: &ast::Block,
    ) {
        let borrow_element = matches!(item, Type::TraitInline(_) | Type::TraitOwner(_));
        let mutable_elements =
            matches!(array.ty, Type::Ptr { mutable: true, .. }) && item.is_copy();
        let span = array.span;
        if !(item.is_copy() || borrow_element) {
            self.error(
                "HUE-T010",
                "for requires an array of copyable elements or an owning trait array",
                span,
            );
            return;
        }
        self.record_iterations(span, || resources::fixed_length(&array.ty));
        let array = if matches!(array.kind, K::Local(_)) {
            array
        } else {
            let temporary = self.reserve("<for array>", array.ty.clone(), false, span, true);
            self.emit(I::Live(temporary, Some(array)), span);
            self.local(temporary, span)
        };
        let counter = self.reserve("<index>", Type::USIZE, true, span, true);
        self.emit(
            I::Live(counter, Some(ex(K::Int(0), Type::USIZE, span))),
            span,
        );
        let head = self.block();
        let entry = self.block();
        let step = self.block();
        let exit = self.block();
        self.end(T::Goto(head));
        self.current = Some(head);
        for invariant in invariants {
            let proof = self.predicate(invariant);
            self.emit(I::Assert(proof), invariant.span);
        }
        let len = ex(K::Len(Box::new(array.clone())), Type::USIZE, span);
        let condition = ex(
            K::Binary(
                BinOp::Lt,
                Box::new(self.local(counter, span)),
                Box::new(len),
            ),
            Type::Bool,
            span,
        );
        self.end(T::Branch {
            condition,
            yes: entry,
            no: exit,
        });
        self.loops.push(LoopScope {
            next: step,
            exit,
            depth: self.scopes.len(),
            has_break: false,
        });
        self.current = Some(entry);
        self.enter();
        let index = ex(
            K::Index(Box::new(array), Box::new(self.local(counter, span))),
            item.clone(),
            span,
        );
        let element = if mutable_elements {
            self.adapt_inherent_receiver(
                index,
                variant_methods::ReceiverAdaptation::Borrow(true),
                false,
            )
        } else {
            match &item {
                Type::TraitInline(_) => self.borrow_trait_inline(index, span),
                Type::TraitOwner(object) => ex(
                    K::BorrowTraitOwner(Box::new(index)),
                    Type::TraitRef(Arc::clone(object)),
                    span,
                ),
                _ => index,
            }
        };
        self.bind_for_item(binding, element);
        self.body(body);
        self.leave(body.span);
        self.end(T::Goto(step));
        self.loops.pop();
        self.current = Some(step);
        self.emit(
            I::Store {
                place: self.local(counter, span),
                value: ex(K::Int(1), Type::USIZE, span),
                op: AssignOp::Add,
            },
            span,
        );
        self.end(T::Goto(head));
        self.current = Some(exit);
    }

    fn effect(&mut self, e: &ast::Expr) {
        match &e.kind {
            E::Call(callee,args,AllocationEffect::Free) if matches!(&callee.kind,E::Path(path) if path.as_slice()==["take_owned"]) => {
                let [target,source]=args.as_slice() else {
                    self.error("HUE-T013","take_owned takes a vacant local and a named unique box",e.span); return;
                };
                let place=self.place(target,true);
                let boxed=self.expression(source,None);
                let value=ex(K::Deref(Box::new(boxed)),place.ty.clone(),source.span);
                if !place.owner_unbox(AssignOp::Set,&value) {
                    self.error("HUE-T013","take_owned needs a vacant local and a unique box of the exact owning record type",e.span);
                    return;
                }
                self.emit(I::Store{place,value,op:AssignOp::Set},e.span);
            }
            E::Call(callee,args,AllocationEffect::Free) if matches!(&callee.kind,E::Path(path) if path.as_slice()==["replace_owned"]) => {
                let [target,replacement]=args.as_slice() else {
                    self.error("HUE-T013","replace_owned takes an exact owner field and a named replacement",e.span); return;
                };
                let place=self.place(target,true);
                let value=self.expression(replacement,Some(&place.ty));
                if !place.owner_projection_replace(AssignOp::Set,&value) {
                    self.error("HUE-T013","replace_owned needs an exact owning field of a unique boxed record and a named owned replacement",e.span);
                    return;
                }
                self.emit(I::Store{place,value,op:AssignOp::Set},e.span);
            }
            E::Assign(op, place, value) => {
                let place = self.place(place, true);
                let value = self.expression(value, Some(&place.ty));
                if *op != AssignOp::Set && !matches!(place.ty, Type::Int(_) | Type::Error) {
                    self.error(
                        "HUE-T006",
                        "compound assignment requires an integer place",
                        place.span,
                    );
                }
                if !place.ty.is_copy() && !place.owner_refill(*op, &value) {
                    self.error(
                        "HUE-T013",
                        "move a named owner into a vacant local slot, or use a new binding",
                        place.span,
                    );
                }
                self.emit(
                    I::Store {
                        place,
                        value,
                        op: *op,
                    },
                    e.span,
                );
            }
            E::Unary(UnOp::Destroy, value) => {
                let value = self.place(value, false);
                if !matches!(value.kind, K::Local(_)) || !value.ty.needs_drop() {
                    self.error(
                        "HUE-T013",
                        "early destruction requires a named owned value",
                        value.span,
                    );
                }
                self.emit(I::Destroy(value), e.span);
            }
            E::Block(block) => self.body(block),
            E::Method(..) if self.proof_depth == 0 => {
                let value = self.value(e, None);
                self.emit(I::Eval(value), e.span);
            }
            E::Match(subject, arms) => {
                self.match_value(subject, arms, None, e.span, true);
            }
            E::If {
                staged: true,
                condition,
                then_block,
                else_expr,
            } => match self.staged_condition(condition) {
                Some(true) => self.body(then_block),
                Some(false) => {
                    if let Some(other) = else_expr {
                        self.effect(other);
                    }
                }
                None => {}
            },
            E::If {
                staged: false,
                condition,
                then_block,
                else_expr,
            } => {
                let (yes, no, join) = self.split(condition);
                self.current = Some(yes);
                self.body(then_block);
                let yes_reaches = self.current.is_some();
                self.end(T::Goto(join));
                self.current = Some(no);
                if let Some(other) = else_expr {
                    self.effect(other);
                }
                let reaches = yes_reaches || self.current.is_some();
                self.end(T::Goto(join));
                self.current = reaches.then_some(join);
            }
            _ => {
                let value = self.expression(e, None);
                self.emit(I::Eval(value), e.span);
            }
        }
    }

    fn split(&mut self, condition: &ast::Expr) -> (usize, usize, usize) {
        let condition = self.control_condition(condition);
        let yes = self.block();
        let no = self.block();
        let join = self.block();
        self.end(T::Branch { condition, yes, no });
        (yes, no, join)
    }

    fn data_stack_initializer(
        &mut self,
        init: &ast::Expr,
        item: &Type,
        inferred_capacity: Option<usize>,
        default_capacity: usize,
    ) -> Expr {
        let layout = crate::layout::value(item).filter(|l| l.size != 0);
        let virtual_backing = self.project.native_virtual_data_stacks()
            && layout.is_some_and(|l| l.align <= 16);
        let byte_limit = if virtual_backing { MAX_VIRTUAL_DATA_STACK_BYTES } else { MAX_DATA_STACK_BYTES };
        let element_limit = if virtual_backing {
            layout.map_or(0, |l| byte_limit / l.size) as u128
        } else {
            MAX_DATA_STACK_ELEMENTS
        };
        let (values, capacity) = match &init.kind {
            E::Array(values) => {
                // Use the proved-size hint for ordinary bounded code. If a
                // capacity query or unknown growth defeats inference, native
                // hosted arrays can still use the full virtual region rather
                // than unexpectedly impose the historical 64-element limit.
                let fallback=if virtual_backing{element_limit as usize}else{default_capacity};
                (values.as_slice(),inferred_capacity.unwrap_or(fallback).min(element_limit as usize))
            },
            E::Call(target, args, AllocationEffect::Free) if matches!(&target.kind, E::Path(path) if path.as_slice() == ["data_stack"]) =>
            {
                let [capacity] = args.as_slice() else {
                    self.error(
                        "HUE-T048",
                        "data_stack takes one integer capacity",
                        init.span,
                    );
                    return error_expr(init.span);
                };
                let E::Int(capacity) = capacity.kind else {
                    self.error(
                        "HUE-T048",
                        "data_stack capacity must be an integer literal",
                        capacity.span,
                    );
                    return error_expr(init.span);
                };
                if !(1..=element_limit).contains(&capacity) {
                    self.error(
                        "HUE-T048",
                        format!(
                            "data_stack capacity must be between 1 and {element_limit} for this element and target"
                        ),
                        init.span,
                    );
                    return error_expr(init.span);
                }
                (&[][..], capacity as usize)
            }
            _ => {
                self.error(
                    "HUE-T048",
                    "initialize a data-stack array with an array literal or data_stack(capacity)",
                    init.span,
                );
                return error_expr(init.span);
            }
        };
        if values.len() > capacity {
            self.error(
                "HUE-T048",
                "array literal exceeds the data-stack capacity",
                init.span,
            );
            return error_expr(init.span);
        }
        if layout
            .and_then(|layout| layout.size.checked_mul(capacity as u64))
            .is_none_or(|bytes| bytes > byte_limit)
        {
            self.error(
                "HUE-T048",
                format!("a data-stack region may reserve at most {} bytes on this target", byte_limit),
                init.span,
            );
            return error_expr(init.span);
        }
        let items = values
            .iter()
            .map(|value| self.value(value, Some(item)))
            .collect();
        ex(
            K::DataArray(items),
            Type::DataArray(Box::new(item.clone()), capacity),
            init.span,
        )
    }

    fn value(&mut self, e: &ast::Expr, expected: Option<&Type>) -> Expr {
        if let Some(condition) = self.growable_condition(e) {
            let dest = self.reserve("<try_push>", Type::Bool, false, e.span, true);
            let yes = self.block();
            let no = self.block();
            let join = self.block();
            self.end(T::Branch { condition, yes, no });
            for (branch, value) in [(yes, true), (no, false)] {
                self.current = Some(branch);
                self.emit(
                    I::Live(dest, Some(ex(K::Bool(value), Type::Bool, e.span))),
                    e.span,
                );
                self.end(T::Goto(join));
            }
            self.current = Some(join);
            let result = self.local(dest, e.span);
            return match expected {
                Some(ty) => self.coerce(result, ty),
                None => result,
            };
        }
        match &e.kind {
            E::Binary(BinOp::And | BinOp::Or, ..)
                if self.proof_depth == 0 && !self.staged_block
                    && self.project.functions[self.id].function.kind == ast::FunctionKind::Runtime =>
            {
                let condition = self.expression(e, expected);
                // A value-producing lazy expression may mutate or consume a resource only on
                // the evaluated path. Materialize its Boolean on real CFG edges, exactly like
                // a value-producing if. The verifier must not merge away the effects.
                // The ordinary read-only expression remains compact.
                if condition.ty != Type::Bool || crate::verify::is_read_only(&condition) {
                    return condition;
                }
                let dest = self.reserve("<lazy_bool>", Type::Bool, false, e.span, true);
                let yes = self.block();
                let no = self.block();
                let join = self.block();
                self.end(T::Branch { condition, yes, no });
                for (branch, value) in [(yes, true), (no, false)] {
                    self.current = Some(branch);
                    self.emit(I::Live(dest, Some(ex(K::Bool(value), Type::Bool, e.span))), e.span);
                    self.end(T::Goto(join));
                }
                self.current = Some(join);
                self.local(dest, e.span)
            }
            E::Block(block) => self.block_value(block, expected),
            E::Match(subject, arms) => self.match_value(subject, arms, expected, e.span, false),
            E::Method(receiver, name, args, marker) if self.proof_depth == 0 => {
                let method = self.method(receiver, name, args, *marker, e.span, true);
                match expected {
                    Some(ty) => self.coerce(method, ty),
                    None => method,
                }
            }
            E::If {
                staged: true,
                condition,
                then_block,
                else_expr,
            } => {
                if else_expr.is_none() && expected != Some(&Type::Unit) {
                    self.error(
                        "HUE-T004",
                        "#if expressions used as values need a #else branch",
                        e.span,
                    );
                    return error_expr(e.span);
                }
                match self.staged_condition(condition) {
                    Some(true) => self.block_value(then_block, expected),
                    Some(false) => else_expr.as_ref().map_or_else(
                        || ex(K::Unit, Type::Unit, e.span),
                        |other| self.value(other, expected),
                    ),
                    None => error_expr(e.span),
                }
            }
            E::If {
                staged: false,
                condition,
                then_block,
                else_expr: Some(other),
            } => {
                let (yes, no, join) = self.split(condition);
                let dest = self.reserve("<if>", Type::Error, false, e.span, true);
                self.current = Some(yes);
                let first = self.block_value(then_block, expected);
                let yes_reaches = self.current.is_some();
                let first_type = first.ty.clone();
                self.emit(I::Live(dest, Some(first)), e.span);
                self.end(T::Goto(join));
                self.current = Some(no);
                let ty = expected.or_else(|| yes_reaches.then_some(&first_type));
                let second = self.value(other, ty);
                let reaches = yes_reaches || self.current.is_some();
                self.locals[dest].ty = if yes_reaches {
                    first_type
                } else {
                    second.ty.clone()
                };
                self.emit(I::Live(dest, Some(second)), e.span);
                self.end(T::Goto(join));
                self.current = reaches.then_some(join);
                self.local(dest, e.span)
            }
            E::If {
                else_expr: None, ..
            } if expected == Some(&Type::Unit) => {
                self.effect(e);
                ex(K::Unit, Type::Unit, e.span)
            }
            E::If { .. } => {
                self.error(
                    "HUE-T004",
                    "if expressions used as values need an else branch",
                    e.span,
                );
                error_expr(e.span)
            }
            _ => self.expression(e, expected),
        }
    }

    fn control_condition(&mut self, condition: &ast::Expr) -> Expr {
        self.growable_condition(condition)
            .unwrap_or_else(|| self.expression(condition, Some(&Type::Bool)))
    }

    fn growable_condition(&mut self, condition: &ast::Expr) -> Option<Expr> {
        let (call, negated) = match &condition.kind {
            E::Unary(UnOp::Not, call) => (call.as_ref(), true),
            _ => (condition, false),
        };
        let E::Method(receiver, name, args, marker) = &call.kind else {
            return None;
        };
        if name == "try_append" && self.hint(receiver) == Some(Type::OwnedString) {
            let value = self.expression(receiver, None);
            let operation = self.owned_string_append(value, args, *marker, call.span);
            return Some(if negated {
                ex(K::Not(Box::new(operation)), Type::Bool, condition.span)
            } else {
                operation
            });
        }
        if name != "try_push" || !matches!(self.hint(receiver), Some(Type::HeapArray(_))) {
            return None;
        }
        let value = self.expression(receiver, None);
        let Type::HeapArray(item) = &value.ty else {
            return Some(error_expr(call.span));
        };
        self.check_call_marker(*marker, AllocationEffect::MayAllocate, call.span, None);
        if self.staged_block || self.proof_depth != 0 {
            self.error("HUE-T012", "try_push@ is a runtime operation", call.span);
            return Some(error_expr(call.span));
        }
        let mut owner = &value;
        while let K::Field(base, _) = &owner.kind { owner = base; }
        if !matches!(owner.kind, K::Local(_)) || !self.writable(&value) {
            self.error(
                "HUE-T005",
                "try_push requires a mutable local or a field of a mutable local growable owner",
                receiver.span,
            );
            return Some(error_expr(call.span));
        }
        if !item.growable_element() {
            self.error(
                "HUE-T015",
                "try_push requires a supported native element layout",
                call.span,
            );
            return Some(error_expr(call.span));
        }
        let [candidate] = args.as_slice() else {
            self.error("HUE-T008", "try_push takes one element", call.span);
            return Some(error_expr(call.span));
        };
        let candidate = self.expression(candidate, Some(item));
        let operation = ex(
            K::TryPush(Box::new(value), Box::new(candidate)),
            Type::Bool,
            call.span,
        );
        Some(if negated {
            ex(K::Not(Box::new(operation)), Type::Bool, condition.span)
        } else {
            operation
        })
    }

    fn match_value(
        &mut self,
        subject: &ast::Expr,
        arms: &[ast::MatchArm],
        expected: Option<&Type>,
        span: Span,
        discard: bool,
    ) -> Expr {
        use ast::MatchPattern as P;
        let mut value = self.value(subject, None);
        let exact_option = option_variants::exact_option_tag(&value.ty);
        if let Some(parent) = option_variants::option_option_type(&value.ty) {
            value = self.coerce(value, &parent);
        }
        let normalized;
        let arms = if matches!(value.ty, Type::Option(_)) {
            normalized = option_variants::normalize_option_patterns(arms);
            normalized.as_deref().unwrap_or(arms)
        } else {
            arms
        };
        if matches!(&value.ty, Type::Record(record) if record.enum_payloads.is_some() || record.enum_variant.is_some())
        {
            return self.enum_match(subject, value, arms, expected, span, discard);
        }
        let subject_reaches = self.current.is_some();
        let option = matches!(value.ty, Type::Option(_));
        if !option && value.ty != Type::Bool {
            if value.ty != Type::Error {
                self.error(
                    "HUE-T017",
                    "match currently accepts bool or Option values",
                    subject.span,
                );
            }
            return error_expr(span);
        }

        let mut slots = [None; 2];
        for (index, arm) in arms.iter().enumerate() {
            let patterns: &[usize] = match &arm.pattern {
                P::Bool(truth) if !option => {
                    if *truth {
                        &[1]
                    } else {
                        &[0]
                    }
                }
                P::None if option => &[0],
                P::Some(_) if option => &[1],
                P::Wildcard => &[0, 1],
                _ => {
                    self.error(
                        "HUE-T017",
                        "pattern does not match the subject type",
                        arm.span,
                    );
                    return error_expr(span);
                }
            };
            if let Some(tag) = exact_option
                && !patterns.contains(&tag)
            {
                self.error(
                    "HUE-T017",
                    "pattern does not match this exact Option variant",
                    arm.span,
                );
                return error_expr(span);
            }
            let mut covers = false;
            for &tag in patterns {
                if exact_option.is_some_and(|known| tag != known) {
                    continue;
                }
                if slots[tag].is_none() {
                    slots[tag] = Some(index);
                    covers = true;
                }
            }
            if !covers {
                self.error(
                    "HUE-T017",
                    "pattern is already covered by a preceding arm",
                    arm.span,
                );
                return error_expr(span);
            }
        }
        if let Some(tag) = exact_option {
            slots[1 - tag] = slots[tag];
        }
        let [Some(no), Some(yes)] = slots else {
            let missing = match (option, slots) {
                (true, [None, Some(_)]) => "None",
                (true, [Some(_), None]) => "Some(_)",
                (false, [None, Some(_)]) => "false",
                (false, [Some(_), None]) => "true",
                _ => "_",
            };
            self.error(
                "HUE-T017",
                format!("match is not exhaustive; add an arm for {missing}"),
                span,
            );
            return error_expr(span);
        };

        let output =
            (!discard).then(|| self.reserve("<match result>", Type::Error, false, span, true));
        self.enter();
        let input = self.reserve(
            "<match subject>",
            value.ty.clone(),
            false,
            subject.span,
            true,
        );
        let payload_ty = match &value.ty {
            Type::Option(ty) => Some(ty.as_ref().clone()),
            _ => None,
        };
        self.emit(I::Live(input, Some(value)), subject.span);
        let join = self.block();
        let arm_blocks: Vec<_> = arms.iter().map(|_| self.block()).collect();
        let subject_local = self.local(input, subject.span);
        if yes == no {
            self.end(T::Goto(arm_blocks[yes]));
        } else {
            let condition = if option {
                let none = Box::new(ex(K::None, subject_local.ty.clone(), subject.span));
                ex(
                    K::Binary(BinOp::Ne, Box::new(subject_local), none),
                    Type::Bool,
                    subject.span,
                )
            } else {
                subject_local
            };
            self.end(T::Branch {
                condition,
                yes: arm_blocks[yes],
                no: arm_blocks[no],
            });
        }

        let mut result_type = expected.cloned();
        let mut reaches = false;
        for (arm, block) in arms.iter().zip(arm_blocks) {
            self.current = Some(block);
            self.enter();
            if let P::Some(name) = &arm.pattern
                && name != "_"
            {
                let ty = payload_ty.clone().expect("checked option pattern");
                let value = ex(
                    K::Inner(Box::new(self.local(input, arm.span))),
                    ty.clone(),
                    arm.span,
                );
                self.bind(name, ty, false, Some(value), arm.span);
            }
            if let Some(output) = output {
                let value = self.value(&arm.value, result_type.as_ref());
                if self.current.is_some() {
                    result_type.get_or_insert_with(|| value.ty.clone());
                    self.emit(I::Live(output, Some(value)), arm.value.span);
                }
            } else {
                self.effect(&arm.value);
            }
            self.leave(arm.value.span);
            reaches |= self.current.is_some();
            self.end(T::Goto(join));
        }
        self.current = (subject_reaches && reaches).then_some(join);
        self.leave(span);
        if let Some(output) = output {
            self.locals[output].ty = result_type.unwrap_or(Type::Error);
            self.local(output, span)
        } else {
            ex(K::Unit, Type::Unit, span)
        }
    }

    fn block_value(&mut self, block: &ast::Block, expected: Option<&Type>) -> Expr {
        let id = self.reserve("<block>", Type::Error, false, block.span, true);
        self.enter();
        self.statements(block);
        let value = if self.current.is_none() {
            if let Some(tail) = &block.tail {
                self.in_unreachable(|cx| {
                    let value = cx.value(tail, expected);
                    cx.emit(I::Eval(value), tail.span);
                });
            }
            error_expr(block.span)
        } else if let Some(tail) = &block.tail {
            self.value(tail, expected)
        } else {
            let unit = ex(K::Unit, Type::Unit, block.span);
            if let Some(ty) = expected {
                self.coerce(unit, ty)
            } else {
                unit
            }
        };
        self.locals[id].ty = value.ty.clone();
        self.emit(I::Live(id, Some(value)), block.span);
        self.leave(block.span);
        self.local(id, block.span)
    }

    fn predicate(&mut self, e: &ast::Expr) -> Expr {
        self.proof_fuel = contracts::MAX_PROOF_NODES;
        self.proof_expression(e, &Type::Bool)
    }

    fn postcondition(&mut self, e: &ast::Expr) -> Expr {
        self.direct_postcondition = matches!(
            &e.kind,
            ast::ExprKind::Call(target, _, ast::AllocationEffect::Free)
                if matches!(&target.kind, ast::ExprKind::Path(path) if path.as_slice() == ["WritesOnly"])
        );
        let value = self.predicate(e);
        self.direct_postcondition = false;
        value
    }

    fn proof_expression(&mut self, e: &ast::Expr, expected: &Type) -> Expr {
        self.lower_pure(e, Some(expected))
    }

    fn lower_pure(&mut self, e: &ast::Expr, expected: Option<&Type>) -> Expr {
        fn unsupported(e: &ast::Expr) -> Option<&ast::Expr> {
            let first = |a, b| unsupported(a).or_else(|| unsupported(b));
            match &e.kind {
                E::Int(_)
                | E::Float { .. }
                | E::Bool(_)
                | E::Char(_)
                | E::Unit
                | E::None
                | E::Path(_)
                | E::Layout(..) => None,
                E::Block(_) => None,
                E::Index(base, index) => first(base, index),
                E::Unary(
                    UnOp::Not
                    | UnOp::Neg
                    | UnOp::Deref
                    | UnOp::Addr
                    | UnOp::AddrMut
                    | UnOp::RawAddr
                    | UnOp::RawAddrMut,
                    value,
                ) => unsupported(value),
                E::Quantified {
                    start,
                    end,
                    predicate,
                    ..
                } => first(start, end).or_else(|| unsupported(predicate)),
                E::Binary(
                    BinOp::Eq
                    | BinOp::Ne
                    | BinOp::Lt
                    | BinOp::Le
                    | BinOp::Gt
                    | BinOp::Ge
                    | BinOp::And
                    | BinOp::Or
                    | BinOp::Coalesce
                    | BinOp::Add
                    | BinOp::Sub
                    | BinOp::Mul
                    | BinOp::Div
                    | BinOp::Rem,
                    left,
                    right,
                ) => first(left, right),
                E::Field(base, ..) | E::IsVariant(base, _) => unsupported(base),
                E::Tuple(items) => items.iter().find_map(unsupported),
                E::Call(target, args, AllocationEffect::Free)
                    if matches!(target.kind, E::Path(_)) =>
                {
                    args.iter().find_map(unsupported)
                }
                E::Method(receiver, name, args, AllocationEffect::Free)
                    if matches!(name.as_str(), "len" | "inner" | "capacity") && args.is_empty() =>
                {
                    unsupported(receiver)
                }
                E::Method(receiver, name, args, AllocationEffect::Free)
                    if (name == "get" || integer_bits_op(name).is_some()) && args.len() == 1 =>
                {
                    first(receiver, &args[0])
                }
                _ => Some(e),
            }
        }
        if let Some(unsupported) = unsupported(e) {
            let target = match &unsupported.kind {
                E::Call(target, _, _) => target,
                _ => unsupported,
            };
            if matches!(target.kind, E::TraitMethodPath(_)) {
                self.error(
                    "HUE-T012",
                    "proof expressions cannot call or reference a trait implementation method",
                    unsupported.span,
                );
            } else if matches!(&target.kind, E::Path(path) if path.as_slice() == ["disjoint"]) {
                self.error(
                    "HUE-T012",
                    "disjoint storage proofs need tracked pointer provenance and verified storage ranges",
                    unsupported.span,
                );
            } else {
                self.error(
                    "HUE-T012",
                    "proof expressions must be pure and use supported comparisons, reads, spec calls or bounded quantifiers",
                    unsupported.span,
                );
            }
            return error_expr(e.span);
        }
        self.proof_depth += 1;
        let result = self.expression(e, expected);
        self.proof_depth -= 1;
        result
    }

    fn quantified(
        &mut self,
        binder: &str,
        start: &ast::Expr,
        end: &ast::Expr,
        predicate: &ast::Expr,
        span: Span,
    ) -> Expr {
        if self.proof_depth == 0 {
            self.error(
                "HUE-T012",
                "range quantifiers belong inside proof directives",
                span,
            );
            return error_expr(span);
        }
        let start = Box::new(self.expression(start, Some(&Type::USIZE)));
        let end = Box::new(self.expression(end, Some(&Type::USIZE)));
        // Keep proof IDs distinct from runtime slots and the result sentinel.
        let id = usize::MAX - 1 - self.proof_binders.len();
        self.proof_binders.push((binder.into(), id, Type::USIZE));
        let predicate = Box::new(self.expression(predicate, Some(&Type::Bool)));
        self.proof_binders.pop();
        ex(
            K::Quantified {
                binder: id,
                start,
                end,
                predicate,
            },
            Type::Bool,
            span,
        )
    }

    // A nested #if is a selected value, not a new place constructor. Field
    // and index *bases* preserve this restriction; index operands are values.
    // An explicit dereference of a selected reference is an ordinary place,
    // with the same provenance/writability requirements as any dereference.
    fn staged_place_base(e: &ast::Expr) -> bool {
        match &e.kind {
            E::If { staged: true, .. } => true,
            E::Field(base, ..) | E::Index(base, _) | E::Subslice { base, .. } => Self::staged_place_base(base),
            _ => false,
        }
    }

    fn place(&mut self, e: &ast::Expr, write: bool) -> Expr {
        if Self::staged_place_base(e) {
            self.error("HUE-T005", "a nested #if selects a value, not an addressable place; select an explicit reference instead", e.span);
            return error_expr(e.span);
        }
        let typed = self.expression(e, None);
        if typed.ty == Type::Error {
            return typed;
        }
        if !addressable(&typed) {
            self.error("HUE-T005", "expected an addressable place", e.span);
        } else if write && !self.writable(&typed) {
            self.error(
                "HUE-T005",
                "place is read-only; make the binding mutable or use a writable pointer",
                e.span,
            );
        }
        typed
    }

    fn writable(&self, e: &Expr) -> bool {
        match &e.kind {
            K::Local(id) => self.locals.get(*id).is_some_and(|local| local.mutable),
            K::Static(storage) => storage.mutable,
            K::Field(base, _) => self.writable(base),
            K::Deref(base) | K::Index(base, _) => match &base.ty {
                Type::Ptr { mutable, .. } | Type::RawPtr { mutable, .. } => *mutable,
                _ => self.writable(base),
            },
            _ => false,
        }
    }

    fn coerce(&mut self, mut value: Expr, expected: &Type) -> Expr {
        if &value.ty == expected || value.ty == Type::Error || *expected == Type::Error {
            return value;
        }
        if value.ty.contains_subset_reference()||expected.contains_subset_reference(){
            self.error("HUE-T016","Shared enum subset references cannot be retyped or embedded",value.span);
            return error_expr(value.span);
        }
        if let Type::TraitRef(object) = expected {
            return self.pack_trait_reference(value, object);
        }
        if let Type::TraitOwner(object) = expected {
            return self.pack_trait_owner(value, object);
        }
        if let Type::TraitInline(object) = expected {
            return self.pack_trait_inline(value, object);
        }
        let span = value.span;
        if let Some(value) = option_variants::coerce_option_variant(&value, expected) {
            return value;
        }
        if let Some(value) = self.coerce_enum(&value, expected) {
            return value;
        }
        // A mutable checked reference can be observed through a shared
        // reference to the exact same sized pointee. Lower as the existing
        // explicit &* reborrow, rather than retagging a pointer or copying
        // the pointee. Verification preserves its original provenance.
        if let (
            Type::Ptr { mutable: true, inner: source },
            Type::Ptr { mutable: false, inner: target },
        ) = (&value.ty, expected)
            && source == target
            && !matches!(source.as_ref(), Type::Slice(_) | Type::Str | Type::CStr | Type::Owner(_))
        {
            let pointee = source.as_ref().clone();
            let place = ex(K::Deref(Box::new(value)), pointee, span);
            return ex(K::Borrow {
                mutable: false,
                raw: false,
                place: Box::new(place),
            }, expected.clone(), span);
        }
        if let (
            Type::RawPtr {
                mutable: true,
                inner: a,
            },
            Type::RawPtr {
                mutable: false,
                inner: b,
            },
        ) = (&value.ty, expected)
            && a == b
            && matches!(a.as_ref(), Type::COpaque { .. })
        {
            value.ty = expected.clone();
            return value;
        }
        if let (Type::RawPtr { inner: a, .. }, Type::RawPtr { inner: b, .. }) =
            (&value.ty, expected)
            && let (
                Type::COpaque {
                    tag, header, file, ..
                },
                Type::COpaque {
                    tag: other,
                    header: expected_header,
                    file: expected_file,
                    ..
                },
            ) = (a.as_ref(), b.as_ref())
            && tag == other
            && header != expected_header
        {
            let mut diagnostic = Diagnostic::error(
                "HUE-F016",
                format!("C type '{tag}' comes from different headers"),
                span,
            );
            diagnostic.related.extend([
                Related {
                    span: Span::new(*file, 0, 0),
                    message: "Argument's C type comes from this header".into(),
                },
                Related {
                    span: Span::new(*expected_file, 0, 0),
                    message: "Expected C type comes from this header".into(),
                },
            ]);
            diagnostic.help.push("Import the same canonical C header for the type throughout the interface, or use handles from the matching factory.".into());
            self.errors.push(diagnostic);
            return error_expr(span);
        }
        if let (
            Type::Function {
                params,
                ret,
                allocation: AllocationEffect::Free,
            },
            Type::Function {
                params: target_params,
                ret: target_ret,
                allocation: AllocationEffect::MayAllocate,
            },
        ) = (&value.ty, expected)
            && params == target_params
            && ret == target_ret
        {
            value.ty = expected.clone();
            return value;
        }
        if let Type::Option(inner) = expected
            && **inner == value.ty
        {
            return ex(K::Some(Box::new(value)), expected.clone(), span);
        }
        if let (
            Type::Ptr { mutable, inner },
            Type::Ptr {
                mutable: target_mut,
                inner: target,
            },
        ) = (&value.ty, expected)
            && (!target_mut || *mutable)
            && let Type::Slice(item) = target.as_ref()
            && matches!(inner.as_ref(), Type::Inline(source, _) | Type::HeapArray(source) | Type::Slice(source) if source == item)
        {
            return ex(K::Slice(Box::new(value)), expected.clone(), span);
        }
        self.error(
            "HUE-T004",
            format!("expected {expected}, found {}", value.ty),
            span,
        );
        error_expr(span)
    }

    // A literal is constructed as its exact integer limbs, not cast through
    // i64/f64. Only recognize the actual standard-library record identities.
    fn wide_integer_literal(&mut self, ty: &Type, magnitude: u128, negative: bool, span: Span) -> Option<Expr> {
        let Type::Record(record) = ty else { return None };
        if !self.project.is_std_module(record.module) || self.project.qualified_module(record.module) != "std::num" {
            return None;
        }
        let signed = match record.name.as_str() {
            "std::num::U128" => false,
            "std::num::I128" => true,
            _ => return None,
        };
        if (negative && !signed) || (signed && magnitude > ((1u128 << 127) - u128::from(!negative))) {
            self.error("HUE-T006", format!("integer literal does not fit {}", if signed { "i128" } else { "u128" }), span);
            return Some(error_expr(span));
        }
        let bits = if negative { magnitude.wrapping_neg() } else { magnitude };
        let payload = if signed {
            match record.fields.as_slice() {
                [field] if field.name == "bits" => &field.ty,
                _ => return None,
            }
        } else { ty };
        let Type::Record(wide) = payload else { return None };
        if wide.name != "std::num::U128" || wide.module != record.module || wide.fields.len() != 2
            || wide.fields.iter().any(|f| f.ty != Type::Int(Int { signed: false, bits: 64 }))
        { return None; }
        let fields = wide.fields.iter().enumerate().map(|(i,f)| {
            let value = match f.name.as_str() { "lo" => bits as u64, "hi" => (bits >> 64) as u64, _ => 0 };
            (i, ex(K::Int(value as u128), f.ty.clone(), span))
        }).collect();
        if !wide.fields.iter().any(|field| field.name == "lo") || !wide.fields.iter().any(|field| field.name == "hi") { return None; }
        let value = ex(K::Record(fields), payload.clone(), span);
        Some(if signed { ex(K::Record(vec![(0,value)]),ty.clone(),span) } else {value})
    }

    fn extended_float_literal(&mut self, ty: &Type, decimal: &str, negative: bool, span: Span) -> Option<Expr> {
        use numeric_literal::Format;
        let Type::Record(record) = ty else { return None };
        if !self.project.is_std_module(record.module) { return None; }
        let format = match record.name.as_str() {
            "std::num::F16" => Format::Binary { exponent:5,fraction:10,finite_only:false },
            "std::num::BF16" => Format::Binary { exponent:8,fraction:7,finite_only:false },
            "std::num::F8E5M2" => Format::Binary { exponent:5,fraction:2,finite_only:false },
            "std::num::F8E4M3FN" => Format::Binary { exponent:4,fraction:3,finite_only:true },
            "std::num::quad::F128" => Format::Binary { exponent:15,fraction:112,finite_only:false },
            "std::num::UNorm8" => Format::Normalized { bits:8,signed:false },
            "std::num::UNorm16" => Format::Normalized { bits:16,signed:false },
            "std::num::SNorm8" => Format::Normalized { bits:8,signed:true },
            "std::num::SNorm16" => Format::Normalized { bits:16,signed:true },
            _ => return None,
        };
        let bits = match numeric_literal::encode(decimal, negative, format) {
            Ok(bits)=>bits,
            Err(message)=>{self.error("HUE-T006",message,span);return Some(error_expr(span));}
        };
        let fields = if record.name == "std::num::quad::F128" {
            let limb=Type::Int(Int{signed:false,bits:64});
            if record.fields.len()!=2 || record.fields.iter().any(|f|f.ty!=limb)
                || !record.fields.iter().any(|f|f.name=="lo") || !record.fields.iter().any(|f|f.name=="hi") {return None;}
            record.fields.iter().enumerate().map(|(i,f)| {
                let value=if f.name=="lo"{bits as u64}else{(bits>>64) as u64};
                (i,ex(K::Int(value as u128),limb.clone(),span))
            }).collect()
        } else {
            let [field] = record.fields.as_slice() else {return None};
            let Type::Int(kind)=field.ty else{return None};
            if field.name!="raw" || !matches!(kind.bits,8|16){return None;}
            let raw=ex(K::Int(bits),field.ty.clone(),span);
            let value=if negative && matches!(format,Format::Normalized{signed:true,..}) {
                ex(K::Neg(Box::new(raw)),field.ty.clone(),span)
            } else {raw};
            vec![(0,value)]
        };
        Some(ex(K::Record(fields),ty.clone(),span))
    }

    fn expression(&mut self, e: &ast::Expr, expected: Option<&Type>) -> Expr {
        if matches!(&e.kind, E::If { staged: true, .. })
            && self.proof_depth == 0 && !self.staged_block
            && self.project.functions.get(self.id).is_some_and(|entry| entry.function.kind == ast::FunctionKind::Runtime)
        {
            return match self.selected_expression_tail(e) {
                Some(tail) => self.expression(tail, expected),
                None => error_expr(e.span),
            };
        }
        if self.proof_depth != 0 && !self.spend_proof_node(1, e.span) {
            return error_expr(e.span);
        }
        let hint = match expected {
            Some(Type::Option(inner)) => Some(inner.as_ref()),
            other => other,
        };
        let value = match &e.kind {
            E::Layout(query, ty) => self.layout_query(query, ty, e.span),
            E::IsVariant(value, path) => match self.option_variant_test(value, path, e.span) {
                Some(value) => value,
                None => self.is_variant(value, path, e.span),
            },
            E::Tuple(items) => self.tuple_value(items, hint, e.span),
            E::Float { single, double, decimal } => {
                if let Some(ty)=hint
                    && let Some(literal)=self.extended_float_literal(ty,decimal,false,e.span)
                { return if let Some(expected)=expected {self.coerce(literal,expected)}else{literal}; }
                let ty = hint
                    .filter(|ty| matches!(ty, Type::CFloat(_)))
                    .cloned()
                    .unwrap_or(Type::CFloat(64));
                let bits = if ty == Type::CFloat(32) {
                    if !f32::from_bits(*single).is_finite() {
                        self.error("HUE-T006", "floating literal does not fit f32", e.span);
                        return error_expr(e.span);
                    }
                    u128::from(*single)
                } else {
                    if !f64::from_bits(*double).is_finite() {
                        self.error("HUE-T006", "floating literal does not fit f64", e.span);
                        return error_expr(e.span);
                    }
                    u128::from(*double)
                };
                ex(K::Int(bits), ty, e.span)
            }
            E::Int(n) if hint.is_some_and(|ty| matches!(ty, Type::Record(record) if
                self.project.is_std_module(record.module) && self.project.qualified_module(record.module) == "std::num"
                && matches!(record.name.as_str(),"std::num::U128"|"std::num::I128"))) => {
                self.wide_integer_literal(hint.unwrap(), *n, false, e.span).unwrap_or_else(|| error_expr(e.span))
            }
            E::Int(n) => {
                if let Some(ty)=hint
                    && matches!(ty,Type::Record(_))
                    && let Some(literal)=self.extended_float_literal(ty,&n.to_string(),false,e.span)
                { return if let Some(expected)=expected {self.coerce(literal,expected)}else{literal}; }
                let ty = hint
                    .filter(|ty| matches!(ty, Type::Int(_)))
                    .cloned()
                    .unwrap_or(Type::I32);
                if let Type::Int(int) = ty
                    && *n >= (1u128 << (int.bits - u8::from(int.signed)))
                {
                    self.error(
                        "HUE-T006",
                        format!("integer literal does not fit {ty}"),
                        e.span,
                    );
                }
                ex(K::Int(*n), ty, e.span)
            }
            E::Bool(b) => ex(K::Bool(*b), Type::Bool, e.span),
            E::Char(c) => ex(K::Char(*c), Type::Char, e.span),
            E::AssetBytes { bytes, text } => ex(K::AssetBytes(bytes.clone()), if *text { Type::String } else { byte_view() }, e.span),
            E::GpuKernelArtifact {path,width,resident,packed8,f16_bits,wide128}=>{
                if self.proof_depth!=0||self.staged_block||self.proof_module.is_some()
                    ||self.signatures[self.id].type_params!=0||self.project.functions[self.id].bound_instance.is_some(){
                    self.error("HUE-R014","GPU preparation needs an ordinary runtime body",e.span);return error_expr(e.span);
                }
                if self.path_local(path).is_some(){
                    self.error("HUE-R014","A local value shadows the GPU kernel function",e.span);return error_expr(e.span);
                }
                if self.project.target!=crate::resolve::TargetKind::Hosted ||
                    !matches!((self.project.source_os,&self.project.shader_backend),
                        (crate::target::SourceOs::Macos,crate::shader::ShaderBackend::Metal) |
                        (crate::target::SourceOs::Windows|crate::target::SourceOs::Linux,crate::shader::ShaderBackend::Vulkan)){
                    self.error("HUE-R014","Typed Hue GPU kernels currently support hosted Metal and Vulkan, not this target/backend",e.span);return error_expr(e.span);
                }
                let function=match self.project.lookup_gpu_function(self.project.functions[self.id].module,path){
                    Ok(id)=>id,Err(err)=>{self.error("HUE-R014",err,e.span);return error_expr(e.span);}
                };
                // Worklist IDs are check-local; never retain a partially staged body.
                self.used_staged_specialization=true;
                self.callees.insert(path.clone(),function);
                ex(K::GpuKernelArtifact(ir::GpuKernelRequest{function,width:*width,resident:*resident,packed8:*packed8,f16_bits:*f16_bits,wide128:*wide128}),byte_view(),e.span)
            },
            E::Text(text) => {
                let ty = match hint {
                    Some(
                        ty @ Type::Ptr {
                            inner,
                            mutable: false,
                        },
                    ) if **inner == Type::Str => ty.clone(),
                    _ => Type::String,
                };
                ex(K::Text(text.clone()), ty, e.span)
            }
            E::Comptime(inner) => self.comptime(inner, expected, e.span),
            E::ComptimeBlock(block) => self.comptime_block(block, expected, e.span),
            E::Quote(_) => {
                self.error(
                    "HUE-C002",
                    "quote produces syntax and requires the procedural macro evaluator",
                    e.span,
                );
                error_expr(e.span)
            }
            E::StageInvoke { .. } => {
                self.error(
                    "HUE-C002",
                    "staged invocation was not resolved before type checking",
                    e.span,
                );
                error_expr(e.span)
            }
            E::Unit => ex(K::Unit, Type::Unit, e.span),
            E::None => self.option_none(expected, e.span),
            E::Path(path) if path == &["Option", "None"] => self.option_none(expected, e.span),
            E::Path(path) => {
                if let Some(value) = self.stage_index(path) {
                    ex(K::Int(u128::from(value)), Type::USIZE, e.span)
                } else if self.stage_field(path).is_some() {
                    self.error(
                        "HUE-C002",
                        "a reflected field exists only at compile time; use field.get(value)",
                        e.span,
                    );
                    error_expr(e.span)
                } else if let Some(id) = self.path_local(path) {
                    if id == usize::MAX {
                        ex(
                            K::Local(id),
                            self.result_override
                                .as_ref()
                                .unwrap_or(&self.current_signature().ret)
                                .clone(),
                            e.span,
                        )
                    } else if id >= self.locals.len() {
                        ex(K::Local(id), self.proof_binder_type(id).clone(), e.span)
                    } else {
                        self.local(id, e.span)
                    }
                } else if self.proof_argument(path).is_some() {
                    self.expand_proof_argument(path, e.span)
                } else if let Some(id) = self.static_id(path) {
                    if !self.project.statics[id].declaration.constant
                        && self.proof_depth != 0
                        && (self.result_override.is_some()
                            || self.signatures[self.id].foreign.is_some())
                    {
                        self.error(
                            "HUE-T045",
                            "A foreign contract cannot name Hue static storage",
                            e.span,
                        );
                        error_expr(e.span)
                    } else {
                        let value = self.static_value(id, e.span, false);
                        if let Some(definition) = self
                            .project
                            .typed_statics
                            .get()
                            .and_then(|definitions| definitions[id].as_ref())
                        {
                            self.static_refs.insert(
                                (self.proof_scope_module(), path.clone()),
                                Arc::clone(definition),
                            );
                        }
                        value
                    }
                } else if let Some((id, index)) =
                    self.project.lookup_variant(self.proof_scope_module(), path)
                {
                    self.enum_unit(path, id, index, hint, e.span)
                } else if let Some(message) =
                    self.project.path_denial(self.proof_scope_module(), path)
                {
                    self.error("HUE-T002", message, e.span);
                    error_expr(e.span)
                } else if let Some((ty, value)) = self.c_constant(path) {
                    let ty = Type::Int(ty);
                    let literal = ex(K::Int(value.unsigned_abs()), ty.clone(), e.span);
                    if value < 0 {
                        ex(K::Neg(Box::new(literal)), ty, e.span)
                    } else {
                        literal
                    }
                } else if self.proof_depth != 0 {
                    self.error(
                        "HUE-T002",
                        format!("unknown proof value '{}'", path.join("::")),
                        e.span,
                    );
                    error_expr(e.span)
                } else if let Ok(id) = self
                    .project
                    .lookup_function(self.project.functions[self.id].module, path)
                {
                    self.callees.insert(path.clone(), id);
                    self.function_ref(id, e.span)
                } else {
                    self.error(
                        "HUE-T002",
                        format!("unknown value '{}'", path.join("::")),
                        e.span,
                    );
                    error_expr(e.span)
                }
            }
            E::MixedValuePath { .. } => {
                self.error("HUE-T015","explicit mixed specialization must be directly called",e.span);
                error_expr(e.span)
            }
            E::ValuePath { arguments, .. } => {
                let message=arguments.iter().find_map(|arg|ast::computed_extent_with(arg,&[]).err())
                    .unwrap_or("compile-time value argument was not specialized");
                self.error("HUE-R009",message,e.span);
                error_expr(e.span)
            }
            E::TraitMethodPath(path) => {
                if let Some((path, parent, tag, ty)) = self.explicit_variant(path, e.span) {
                    if ty == Type::Error {
                        return error_expr(e.span);
                    }
                    let value = self.enum_unit(&path, parent, tag, Some(&ty), e.span);
                    return if let Some(expected) = expected {
                        self.coerce(value, expected)
                    } else {
                        value
                    };
                }
                let Some(id) = self.explicit_trait_method(path, e.span) else {
                    return error_expr(e.span);
                };
                self.function_ref(id, e.span)
            }
            E::RepeatLocal(local, extent) => {
                match crate::syntax::computed_extent(extent, None) {
                    Ok(count) => {
                        let expanded = ast::Expr { span: e.span, kind: E::Array(vec![ast::Expr { span:e.span, kind: E::Path(vec![local.clone()]) };count]) };
                        self.expression(&expanded, hint)
                    }
                    Err(message) => { self.error("HUE-T015",message,e.span); error_expr(e.span) }
                }
            }
            E::Array(values) | E::HeapArray(values) => {
                let inferred = hint
                    .and_then(element)
                    .cloned()
                    .or_else(|| values.iter().find_map(|e| self.hint(e)));
                let elements: Vec<_> = values
                    .iter()
                    .map(|e| self.expression(e, inferred.as_ref()))
                    .collect();
                let item = inferred
                    .or_else(|| elements.first().map(|el| el.ty.clone()))
                    .unwrap_or_else(|| {
                        self.error("HUE-T003", "an empty array needs an element type", e.span);
                        Type::Error
                    });
                if item.contains_owning_enum_subset(){
                    self.error("HUE-T016","Owning enum subsets are currently direct by-value values, not array elements",e.span);
                    return error_expr(e.span);
                }
                let trait_element = match e.kind {
                    E::HeapArray(_) => matches!(
                        item,
                        Type::TraitRef(_) | Type::TraitOwner(_) | Type::TraitInline(_)
                    ),
                    _ => matches!(item, Type::TraitRef(_) | Type::TraitInline(_)),
                };
                if !trait_element
                    && existential::unsupported_position(
                        &item,
                        "inside this array",
                        e.span,
                        self.errors,
                    )
                {
                    return error_expr(e.span);
                }
                let elements = elements
                    .into_iter()
                    .map(|el| self.coerce(el, &item))
                    .collect();
                if matches!(e.kind, E::HeapArray(_)) {
                    ex(
                        K::HeapArray(elements),
                        Type::HeapArray(Box::new(item)),
                        e.span,
                    )
                } else {
                    ex(
                        K::Array(elements),
                        Type::Inline(Box::new(item), values.len()),
                        e.span,
                    )
                }
            }
            E::Await(_) => {
                self.error(
                    "HUE-A001",
                    "Await requires a supported async context",
                    e.span,
                );
                error_expr(e.span)
            }
            E::Unary(op, value) => self.unary(*op, value, hint, e.span),
            E::Binary(op, left, right) => self.binary(*op, left, right, hint, e.span),
            E::Index(base, index) => {
                let base = self.expression(base, None);
                let contextual = matches!(index.kind, E::Int(_)).then_some(&Type::USIZE);
                let index = self.expression(index, contextual);
                if !matches!(index.ty, Type::Int(_) | Type::Error) {
                    self.error("HUE-T007", "array indices must be integers", index.span);
                    return error_expr(e.span);
                }
                let ty = element(&base.ty).cloned().unwrap_or_else(|| {
                    if base.ty != Type::Error {
                        self.error(
                            "HUE-T007",
                            "indexing requires an array or an array pointer",
                            base.span,
                        );
                    }
                    Type::Error
                });
                ex(K::Index(Box::new(base), Box::new(index)), ty, e.span)
            }
            E::Subslice { base, start, end } => self.subslice(base, start, end, e.span),
            E::InlineC(block) => self.inline_c(block, e.span),
            E::Quantified {
                binder,
                start,
                end,
                predicate,
            } => self.quantified(binder, start, end, predicate, e.span),
            E::Block(block) if self.proof_depth > 0 => self.proof_block(block),
            E::Call(target, args, allocation) if matches!(&target.kind, E::Path(path) if path == &["Option", "Some"]) => {
                self.option_some(args, *allocation, expected, e.span)
            }
            E::Call(target, args, allocation) => self.call(target, args, *allocation, hint, e.span),
            E::Method(receiver, name, args, allocation) => {
                self.method(receiver, name, args, *allocation, e.span, false)
            }
            E::Record(path, fields) => self.record(path, fields, hint, e.span),
            E::Field(base, name, at) => self.field(base, name, *at, e.span),
            E::ArrowClosure { .. } => {
                self.error("HUE-T013", "a scoped arrow closure must be called directly or expanded into a scoped callback by a macro; escaping closures are not supported", e.span);
                error_expr(e.span)
            }
            E::Error => error_expr(e.span),
            _ => {
                self.error("HUE-T013", "use control-flow values as a binding initializer or return value, and writes or destruction as statements", e.span);
                error_expr(e.span)
            }
        };
        if let Some(ty) = expected {
            self.coerce(value, ty)
        } else {
            value
        }
    }

    fn layout_query(&mut self, query: &ast::LayoutQuery, ty: &ast::Type, span: Span) -> Expr {
        let module = self.proof_scope_module();
        let ty = self.type_in_body(ty, module);
        if ty == Type::Error {
            return error_expr(span);
        }
        if query.is_predicate() {
            // These facts describe concrete compiler types, not user supplied
            // assumptions. Do not inspect an unresolved template as if it were
            // a concrete copyable value.
            if generics::substitute(&ty, &|_| None).is_none() {
                self.error("HUE-T044", "type property query requires a concrete type", span);
                return error_expr(span);
            }
            let other = match query {
                ast::LayoutQuery::SameType(other) | ast::LayoutQuery::FieldIs(_, _, other) | ast::LayoutQuery::ArrayElementIs(other) | ast::LayoutQuery::SimdLaneIs(other) => {
                    let other = self.type_in_body(other, module);
                    if other == Type::Error { return error_expr(span); }
                    if generics::substitute(&other, &|_| None).is_none() {
                        self.error("HUE-T044", "type comparison requires concrete types", span);
                        return error_expr(span);
                    }
                    Some(other)
                }
                _ => None,
            };
            let value = match query {
                ast::LayoutQuery::Implements(trait_ty)=>{
                    let Some((path,args))=crate::traits::trait_reference(trait_ty) else {
                        self.error("HUE-T044","implements requires a named trait application",span);
                        return error_expr(span);
                    };
                    let Some(receiver)=crate::traits::typed_type_key(&ty) else {
                        self.error("HUE-T044","implements needs a supported concrete receiver",span);
                        return error_expr(span);
                    };
                    let mut keys=Vec::new();
                    for arg in args {
                        let value=self.type_in_body(arg,module);
                        let Some(key)=crate::traits::typed_type_key(&value) else {
                            self.error("HUE-T044","implements requires concrete trait type arguments",span);
                            return error_expr(span);
                        };
                        keys.push(key);
                    }
                    match self.project.query_trait_implementation(module,path,&receiver,&keys){
                        Ok(result)=>{self.trait_queries.insert((module,path.to_vec(),receiver,keys,result));result},
                        Err(error)=>{self.errors.push(self.project.trait_error(error,span));return error_expr(span);}
                    }
                }
                ast::LayoutQuery::SameType(_) => other.as_ref() == Some(&ty),
                ast::LayoutQuery::IsArray => matches!(&ty, Type::Inline(..)),
                ast::LayoutQuery::ArrayElementIs(_) => matches!(&ty, Type::Inline(item,_) if Some(item.as_ref()) == other.as_ref()),
                ast::LayoutQuery::IsSimd => matches!(&ty, Type::Simd(..)),
                ast::LayoutQuery::IsSimdMask => matches!(&ty, Type::SimdMask(..)),
                ast::LayoutQuery::SimdLaneIs(_) => matches!(&ty, Type::Simd(item,_) | Type::SimdMask(item,_) if Some(item.as_ref()) == other.as_ref()),
                ast::LayoutQuery::IsInteger => matches!(&ty, Type::Int(_)),
                ast::LayoutQuery::IsSignedInteger => matches!(&ty, Type::Int(Int{signed:true,..})),
                ast::LayoutQuery::IsFloat => matches!(&ty, Type::CFloat(_)),
                ast::LayoutQuery::TargetHosted => self.project.target==crate::resolve::TargetKind::Hosted,
                ast::LayoutQuery::TargetOs(value) => {
                    let os=if self.project.target==crate::resolve::TargetKind::Freestanding{"none"}else{self.project.source_os.name()};
                    os==value
                }
                ast::LayoutQuery::TargetArch(value) => self.project.c_abi.architecture()==value,
                ast::LayoutQuery::TargetAbi(value) => self.project.c_abi.name()==value,
                ast::LayoutQuery::TargetFeature(value) => self.project.external_target.as_ref().is_some_and(|target|target.features.contains(value)),
                ast::LayoutQuery::TargetShaderBackend(value) => self.project.shader_backend.name()==value,
                ast::LayoutQuery::IsCopy => ty.is_copy(),
                ast::LayoutQuery::NeedsDrop => ty.needs_drop(),
                ast::LayoutQuery::HasNativeLayout => crate::layout::value(&ty).is_some()
                    && (!ty.needs_drop() || matches!(&ty, Type::TraitOwner(_))
                        || matches!(&ty, Type::Record(record) if record.is_enum_type())),
                ast::LayoutQuery::HasField(name, _) | ast::LayoutQuery::FieldIs(name, _, _) => {
                    if let Type::Record(record) = &ty
                        && !record.tuple && !record.is_enum_type() && !record.unit_enum
                        && let Some(field) = record.fields.iter().find(|field| field.name == *name)
                    {
                        let allowed = self.project.visible(module, record.module, field.visibility);
                        // Both positive and negative visibility facts are cache
                        // dependencies: a package/root change must re-evaluate.
                        if !field.visibility.is_exported() {
                            self.restricted_fields.insert((module, record.module, field.visibility, allowed));
                        }
                        allowed && other.as_ref().is_none_or(|target| *target == field.ty)
                    } else { false }
                }
                _ => unreachable!(),
            };
            return ex(K::Bool(value), Type::Bool, span);
        }
        if matches!(query, ast::LayoutQuery::ArrayLen | ast::LayoutQuery::SimdLanes) {
            if generics::substitute(&ty,&|_| None).is_none() {
                self.error("HUE-T044","shape query requires a concrete type",span);
                return error_expr(span);
            }
            let extent = match (query,&ty) {
                (ast::LayoutQuery::ArrayLen,Type::Inline(_,n)) => Some(*n),
                (ast::LayoutQuery::SimdLanes,Type::Simd(_,n) | Type::SimdMask(_,n))=>Some(*n),
                _ => None,
            };
            if let Some(extent)=extent {return ex(K::Int(extent as u128),Type::USIZE,span);}
            self.error("HUE-T044",if matches!(query,ast::LayoutQuery::ArrayLen){"array_len requires a fixed inline array"}else{"simd_lanes requires a SIMD vector or mask"},span);
            return error_expr(span);
        }
        if matches!(query, ast::LayoutQuery::FieldCount) {
            return match self.reflected_record(&ty, span) {
                Some(fields) => ex(K::Int(fields.fields.len() as u128), Type::USIZE, span),
                None => error_expr(span),
            };
        }
        // Compiler-owned representations do not expose a source-level layout.
        let Some(layout) = crate::layout::value(&ty)
            .filter(|_| !ty.needs_drop() || matches!(ty, Type::TraitOwner(_))
                || matches!(query, ast::LayoutQuery::Size | ast::LayoutQuery::Align) && matches!(&ty, Type::Record(record) if record.is_enum_type()))
        else {
            let mut diagnostic = Diagnostic::error(
                "HUE-T044",
                format!("'{ty}' has no concrete native data layout"),
                span,
            );
            diagnostic.help.push("Use a concrete supported value type, or query the layout of a pointer instead of an unsized pointee.".into());
            self.errors.push(diagnostic);
            return error_expr(span);
        };
        let value = match query {
            ast::LayoutQuery::Size => layout.size,
            ast::LayoutQuery::Align => layout.align,
            ast::LayoutQuery::FieldCount | ast::LayoutQuery::IsCopy | ast::LayoutQuery::NeedsDrop | ast::LayoutQuery::HasNativeLayout | ast::LayoutQuery::HasField(..) | ast::LayoutQuery::FieldIs(..) | ast::LayoutQuery::SameType(..) | ast::LayoutQuery::IsArray | ast::LayoutQuery::ArrayLen | ast::LayoutQuery::ArrayElementIs(..) | ast::LayoutQuery::IsSimd | ast::LayoutQuery::IsSimdMask | ast::LayoutQuery::SimdLanes | ast::LayoutQuery::SimdLaneIs(..) | ast::LayoutQuery::IsInteger | ast::LayoutQuery::IsSignedInteger | ast::LayoutQuery::IsFloat | ast::LayoutQuery::TargetHosted | ast::LayoutQuery::TargetOs(..) | ast::LayoutQuery::TargetArch(..) | ast::LayoutQuery::TargetAbi(..) | ast::LayoutQuery::TargetFeature(..) | ast::LayoutQuery::TargetShaderBackend(..) | ast::LayoutQuery::Implements(..) => unreachable!("handled before native layout"),
            ast::LayoutQuery::Offset(name, field_span) => {
                let Type::Record(record) = &ty else {
                    self.error("HUE-T044", "offset_of requires a record type", span);
                    return error_expr(span);
                };
                let Some((index, field)) = record
                    .fields
                    .iter()
                    .enumerate()
                    .find(|(_, field)| field.name == *name)
                else {
                    self.error(
                        "HUE-T044",
                        format!("{ty} has no field '{name}'"),
                        *field_span,
                    );
                    return error_expr(span);
                };
                if !field.visibility.is_exported() {
                    self.restricted_fields
                        .insert((module, record.module, field.visibility, true));
                    if !self
                        .project
                        .visible(module, record.module, field.visibility)
                    {
                        self.error(
                            "HUE-T044",
                            format!("field '{name}' {}", field.visibility.denial()),
                            *field_span,
                        );
                        return error_expr(span);
                    }
                }
                record
                    .native_layout()
                    .expect("layout-checked record")
                    .offsets[index]
            }
        };
        ex(K::Int(value.into()), Type::USIZE, span)
    }

    fn inline_c(&mut self, block: &ast::InlineC, span: Span) -> Expr {
        let module = self.project.functions[self.id].module;
        let mut arguments = Vec::with_capacity(block.captures.len());
        let mut params = Vec::with_capacity(block.captures.len());
        let mut names = BTreeSet::new();
        for name in &block.captures {
            if name == "result" || !names.insert(name) {
                self.error(
                    "HUE-F008",
                    format!("invalid or duplicate C capture '{name}'"),
                    span,
                );
                return error_expr(span);
            }
            let Some(id) = self.find(name) else {
                self.error("HUE-F008", format!("unknown C capture '{name}'"), span);
                return error_expr(span);
            };
            let local = &self.locals[id];
            if local.ty.contains_enum_subset()||!ffi::c_argument(&local.ty) {
                self.error(
                    "HUE-F002",
                    format!("C capture '{name}' needs a C-compatible Copy value or typed pointer"),
                    span,
                );
                return error_expr(span);
            }
            params.push(Local {
                name: name.clone(),
                ty: local.ty.clone(),
                mutable: false,
                span: local.span,
            });
            arguments.push(self.local(id, span));
        }
        let ret = block.ret.as_ref().map_or(Type::Unit, |ty| {
            resolved_type(
                ty,
                self.errors,
                self.project,
                module,
                self.record_types,
                &[],
                &mut self.type_refs,
            )
        });
        if ret.contains_enum_subset()||ret != Type::Unit && (!ffi::c_copy_value(&ret) || matches!(ret, Type::Inline(..))) {
            self.error(
                "HUE-F002",
                "Trusted FFI returns a scalar or C-layout record by value",
                span,
            );
            return error_expr(span);
        }
        let Some(effects) = &block.permissions else {
            self.errors.push(missing_foreign_effects(span));
            return error_expr(span);
        };
        // QueueDrain is a paired native function protocol, never authority
        // for arbitrary inline C or a permission frame without a function ID.
        if provider_effects::drain_clause(effects) {
            self.error("HUE-F013","QueueDrain requires a paired trusted C function declaration, not inline trusted C",span);
            return error_expr(span);
        }
        let frame =
            frames::lower_permissions(self.project, module, &params, effects, true, self.errors);
        if frame.handle.is_some() || !frame.handle_borrows.is_empty() {
            self.error(
                "HUE-F013",
                "Declare opaque handle operations on a trusted FFI function",
                span,
            );
        }
        check_c_frame(&params, &frame, self.errors);
        let mut proof = Lower::with_frame(
            self.project,
            self.signatures,
            self.record_types,
            self.id,
            self.errors,
            params.clone(),
        );
        let requires = block.requires.iter().map(|e| proof.predicate(e)).collect();
        proof.result_visible = ret != Type::Unit;
        proof.result_override = Some(ret.clone());
        let ensures = block.ensures.iter().map(|e| proof.predicate(e)).collect();
        self.used_proof_call |= proof.used_proof_call;
        self.type_refs.extend(proof.type_refs);
        self.c_constants.extend(proof.c_constants);
        self.static_refs.extend(proof.static_refs);
        self.variants.extend(proof.variants);
        self.restricted_fields.extend(proof.restricted_fields);
        self.trait_queries.extend(proof.trait_queries);
        let allocation = AllocationEffect::from_marker(frame.allocates);
        let contract = Signature {
            generated_thread_copy: false,
            provider_allocation:ir::ProviderAllocation::None,
            trait_handle_contract: ir::TraitHandleContract::None,
            trait_memory_contract: ir::TraitMemoryContract::None,
            unavailable_effect_closers: Vec::new(),
            name: "trusted C".into(),
            type_params: 0,
            foreign: None,
            ffi: None,
            allocation,
            body_allocation: allocation,
            declaration: span,
            params,
            ret: ret.clone(),
            span,
            requires,
            inferred_requirement: false,
            inferred_origins: Vec::new(),
            call_write_footprint: None,
            permission_frame: Some(Box::new(frame)),
            call_permissions: None,
            call_memory: None,
            dispatch_ready: false,
            static_effects: None,
            starts_program: false,
            mutable_statics: false,
            ensures,
            declared_ensures: None,
        };
        ex(
            K::InlineC(Box::new(ir::InlineC {
                arguments,
                contract,
                source: block.source.clone(),
                module,
            })),
            ret,
            span,
        )
    }

    fn subslice(
        &mut self,
        base: &ast::Expr,
        start: &ast::Expr,
        end: &ast::Expr,
        span: Span,
    ) -> Expr {
        let staged_base=Self::staged_place_base(base);
        let base = self.expression(base, None);
        if staged_base && !matches!(&base.ty, Type::Ptr { .. } | Type::Error) {
            self.error("HUE-T005", "a nested #if selects a value, not implicit array storage; select an explicit reference instead", base.span);
            return error_expr(base.span);
        }
        let (item, mutable) = match &base.ty {
            Type::Inline(item, _) if addressable(&base) => {
                // Range projection grants element access to a directly owned local array.
                let mutable = matches!(base.kind, K::Local(_)) || self.writable(&base);
                (item, mutable)
            }
            Type::HeapArray(item) | Type::DataArray(item, _) if addressable(&base) => {
                (item, self.writable(&base))
            }
            Type::Ptr { mutable, inner } => match inner.as_ref() {
                Type::Inline(item, _) | Type::HeapArray(item) | Type::Slice(item) => {
                    (item, *mutable)
                }
                _ => {
                    self.error(
                        "HUE-T007",
                        "slice ranges require an array or a slice view",
                        base.span,
                    );
                    return error_expr(span);
                }
            },
            Type::Error => return error_expr(span),
            _ => {
                self.error(
                    "HUE-T007",
                    "slice ranges require a stored array or a verified array reference or view",
                    base.span,
                );
                return error_expr(span);
            }
        };
        if !item.is_copy() {
            self.error(
                "HUE-T007",
                "slice ranges currently require Copy elements",
                base.span,
            );
            return error_expr(span);
        }
        let ty = Type::Ptr {
            mutable: mutable && !item.contains_trait_handle(),
            inner: Box::new(Type::Slice(item.clone())),
        };
        let start = Box::new(self.expression(start, Some(&Type::USIZE)));
        let end = Box::new(self.expression(end, Some(&Type::USIZE)));
        ex(
            K::Subslice {
                base: Box::new(base),
                start,
                end,
            },
            ty,
            span,
        )
    }

    fn path_local(&self, path: &[String]) -> Option<usize> {
        let [name] = path else { return None };
        let base = self
            .proof_frames
            .last()
            .map_or(0, |frame| frame.binder_base);
        if let Some((_, id, _)) = self.proof_binders[base..]
            .iter()
            .rev()
            .find(|(binder, _, _)| binder == name)
        {
            return Some(*id);
        }
        if !self.proof_frames.is_empty() {
            return None;
        }
        if self.result_visible && name == "result" {
            return Some(usize::MAX);
        }
        self.find(name)
    }

    fn c_constant(&mut self, path: &[String]) -> Option<(Int, i128)> {
        let module = self.proof_module.or_else(|| {
            self.project
                .functions
                .get(self.id)
                .map(|entry| entry.module)
        })?;
        let value = self.project.lookup_c_constant(module, path)?;
        self.c_constants.insert((module, path.to_vec()), value);
        Some(value)
    }

    fn explicit_trait_method(&mut self, path: &ast::TraitMethodPath, span: Span) -> Option<usize> {
        let module = self.project.functions[self.id].module;
        match self
            .project
            .lookup_explicit_trait_method_detailed(module, path)
        {
            Ok(id) => {
                self.explicit_trait_callees.push((path.clone(), id));
                Some(id)
            }
            Err(error) => {
                self.errors.push(self.project.trait_error(error, span));
                None
            }
        }
    }

    fn function_ref(&mut self, id: usize, span: Span) -> Expr {
        let signature = &self.signatures[id];
        if signature.ret.contains_owning_enum_subset()||signature.ret.contains_mixed_owner_enum()||signature.ret.contains_subset_reference()
            ||signature.params.iter().any(|p|p.ty.contains_owning_enum_subset()||p.ty.contains_mixed_owner_enum()||p.ty.contains_subset_reference()){
            self.error("HUE-T016","Functions transferring owning enum subsets require a direct verified call",span);
            return error_expr(span);
        }
        if signature
            .params
            .iter()
            .any(|param| param.ty.contains_trait_handle())
        {
            self.error(
                "HUE-T047",
                "Functions taking trait references need a direct call",
                span,
            );
            return error_expr(span);
        }
        if signature.foreign.is_some() {
            self.error(
                "HUE-F001",
                "foreign functions must be called by their declared name",
                span,
            );
            return error_expr(span);
        }
        if signature.type_params != 0 {
            self.error(
                "HUE-T015",
                "generic functions must be called directly",
                span,
            );
            return error_expr(span);
        }
        ex(
            K::FunctionRef(id),
            Type::Function {
                params: signature
                    .params
                    .iter()
                    .map(|param| param.ty.clone())
                    .collect(),
                ret: Box::new(signature.ret.clone()),
                allocation: signature.allocation,
            },
            span,
        )
    }

    fn record(
        &mut self,
        path: &[String],
        fields: &[ast::FieldInit],
        expected: Option<&Type>,
        span: Span,
    ) -> Expr {
        let variant = self.project.lookup_variant(self.proof_scope_module(), path);
        if let Some((parent, tag)) = variant {
            let declaration = &self.project.enums[&parent][tag];
            if declaration.form != ast::VariantForm::Named || declaration.fields.is_empty() {
                self.error(
                    "HUE-T016",
                    "this variant doesn't use a named-field constructor",
                    span,
                );
                return error_expr(span);
            }
            self.remember_variant(path, parent, tag);
        }
        let module = self.project.functions[self.id].module;
        let id = match self.project.lookup_record(module, path) {
            Ok(id) => id,
            Err(message) => {
                self.error("HUE-T016", message, span);
                return error_expr(span);
            }
        };
        let id = if self.project.records[id].declaration.capacity_param.is_some() {
            let expected = match expected {
                Some(Type::Option(inner)) => Some(inner.as_ref()),
                other => other,
            };
            let Some(Type::Record(target)) = expected else {
                self.error("HUE-T015", "add a concrete capacity type annotation to construct this record", span);
                return error_expr(span);
            };
            let Some(instance) = self.project.capacity_records.iter().find_map(|(&(base,_), &instance)| {
                if base != id { return None; }
                match &self.record_types[instance] {
                    Type::Record(template) if template.module == target.module && template.name == target.name => Some(instance),
                    _ => None,
                }
            }) else {
                self.error("HUE-T015", "expected type does not select a specialization of this capacity record",span);
                return error_expr(span);
            };
            instance
        } else { id };
        let types = match variant {
            Some((parent, tag)) => {
                let declaration = &self.project.enums[&parent][tag];
                let hints = fields
                    .iter()
                    .filter_map(|input| {
                        let index = declaration
                            .fields
                            .iter()
                            .position(|field| field.name == input.name)?;
                        Some((index, &input.value))
                    })
                    .collect::<Vec<_>>();
                let Some(types) = self.enum_arguments(parent, tag, expected, &hints, span) else {
                    return error_expr(span);
                };
                types
            }
            None => {
                let Type::Record(template) = &self.record_types[id] else {
                    return error_expr(span);
                };
                if template.type_args.is_empty() {
                    Vec::new()
                } else {
                    let target = match expected {
                        Some(Type::Option(inner)) => Some(inner.as_ref()),
                        other => other,
                    };
                    if let Some(Type::Record(record)) = target
                        && record.module == template.module
                        && record.name == template.name
                        && record.type_args.len() == template.type_args.len()
                    {
                        record.type_args.clone()
                    } else if let Some(inferred) = self.record_arguments_hint(id, fields) {
                        inferred
                    } else {
                        self.error(
                            "HUE-T015",
                            format!(
                                "cannot infer every type argument to construct generic record '{}'; add a type annotation",
                                template.name
                            ),
                            span,
                        );
                        return error_expr(span);
                    }
                }
            }
        };
        let ty = self.nominal_type(id, &types);
        let Type::Record(layout) = &ty else {
            return error_expr(span);
        };
        if layout.in_place() {
            self.error("HUE-T049", "construct a record with an initialized prefix in place with let mut and zero length", span);
            return error_expr(span);
        }
        let mut dependency=path.to_vec();
        if let Some((&(_,capacity),_))=self.project.capacity_records.iter().find(|(_,instance)| **instance==id)
            && dependency.last().and_then(|name| crate::syntax::capacity_value(name)).is_none()
        {
            dependency.push(crate::syntax::value_member(&[capacity]));
        }
        self.type_refs.insert(dependency, TypeDependency::Record(self.record_types[id].clone()));
        let mut initialized = vec![false; layout.fields.len()];
        let mut values = Vec::with_capacity(fields.len());
        for input in fields {
            let Some((index, field)) = layout
                .fields
                .iter()
                .enumerate()
                .find(|(_, field)| field.name == input.name)
            else {
                self.error(
                    "HUE-T016",
                    format!("{} has no field '{}'", layout.name, input.name),
                    input.span,
                );
                continue;
            };
            if !field.visibility.is_exported() {
                self.restricted_fields
                    .insert((module, layout.module, field.visibility, true));
                if !self
                    .project
                    .visible(module, layout.module, field.visibility)
                {
                    self.error(
                        "HUE-T016",
                        format!("field '{}' {}", field.name, field.visibility.denial()),
                        input.span,
                    );
                }
            }
            if std::mem::replace(&mut initialized[index], true) {
                self.error(
                    "HUE-T016",
                    format!("field '{}' is initialized more than once", field.name),
                    input.span,
                );
            }
            values.push((index, self.expression(&input.value, Some(&field.ty))));
        }
        for (field, initialized) in layout.fields.iter().zip(initialized) {
            if !initialized {
                self.error(
                    "HUE-T016",
                    format!("missing initializer for field '{}'", field.name),
                    span,
                );
            }
        }
        let value = ex(K::Record(values), ty, span);
        if let Some((parent, tag)) = variant {
            self.enum_pack(parent, tag, &types, Some(value), span)
        } else {
            value
        }
    }

    fn field(&mut self, base: &ast::Expr, name: &str, at: Span, span: Span) -> Expr {
        let base = self.expression(base, None);
        let base = match &base.ty {
            Type::Ptr { inner, .. } if matches!(inner.as_ref(), Type::Record(_)) => {
                let ty = inner.as_ref().clone();
                ex(K::Deref(Box::new(base)), ty, at)
            }
            _ => base,
        };
        let Type::Record(layout) = &base.ty else {
            if base.ty != Type::Error {
                self.error(
                    "HUE-T016",
                    "field access requires a record value or checked reference to a record",
                    at,
                );
            }
            return error_expr(span);
        };
        // Forwarded selectors become ordinary nested field projections. Direct
        // fields win, and multiple equally shallow paths are never guessed.
        let paths = forwarded_field_paths(layout, name);
        let [path] = paths.as_slice() else {
            let message = if paths.is_empty() {
                format!("{} has no field '{name}'", layout.name)
            } else {
                format!("ambiguous forwarded field '{name}'; select the embedded field explicitly")
            };
            self.error("HUE-T016", message, at);
            return error_expr(span);
        };
        let mut root = &base;
        while let K::Field(parent, _) = &root.kind {
            root = parent;
        }
        let proof_result = self.proof_depth != 0 && matches!(root.kind, K::Local(usize::MAX));
        if !addressable(&base) && !proof_result {
            self.error("HUE-T016", "bind the record before accessing its field", at);
        }
        self.project_field_path(base, path, at, span)
    }

    fn project_field_path(&mut self, mut value: Expr, path: &[usize], at: Span, span: Span) -> Expr {
        if let Type::Ptr { inner, .. } = &value.ty {
            let ty = inner.as_ref().clone();
            value = ex(K::Deref(Box::new(value)), ty, at);
        }
        for &index in path {
            let Type::Record(layout) = &value.ty else { unreachable!("forwarded path") };
            let field = &layout.fields[index];
            if !field.visibility.is_exported() {
                let scope = self.proof_scope_module();
                self.restricted_fields.insert((scope, layout.module, field.visibility, true));
                if !self.project.visible(scope, layout.module, field.visibility) {
                    self.error("HUE-T016", format!("field '{}' {}", field.name, field.visibility.denial()), at);
                }
            }
            let ty = field.ty.clone();
            value = ex(K::Field(Box::new(value), index), ty, span);
        }
        value
    }

    fn try_forwarded_method(
        &mut self, value: &Expr, name: &str, args: &[ast::Expr],
        marker: AllocationEffect, span: Span, allow_temporary: bool,
    ) -> Option<Expr> {
        let ty = match &value.ty { Type::Ptr {inner,..} => inner.as_ref(), ty => ty };
        let Type::Record(root) = ty else { return None; };
        if !root.fields.iter().any(|f| f.forward) { return None; }
        // Candidate-set dependencies (including absent methods on sibling
        // records) are not represented by the ordinary one-target cache key.
        // Re-lower callers until full forwarded lookup replay exists.
        self.used_variant_dispatch = true;
        let mut level = vec![(root.as_ref(), Vec::<usize>::new())];
        while !level.is_empty() {
            let mut candidates = Vec::new();
            let mut next = Vec::new();
            for (record, parent) in level {
                for (index, field) in record.fields.iter().enumerate() {
                    if !field.forward { continue; }
                    let Type::Record(child) = &field.ty else { continue; };
                    let mut path = parent.clone();
                    path.push(index);
                    match variant_methods::inherent_target(
                        self.project, self.signatures, self.proof_scope_module(),
                        self.id, &field.ty, name,
                    ) {
                        Ok(Some(candidate)) => candidates.push((path.clone(), candidate)),
                        Ok(None) => {},
                        Err(reason) => {self.error("HUE-T002", reason, span); return Some(error_expr(span));}
                    }
                    next.push((child.as_ref(), path));
                }
            }
            if candidates.len() > 1 {
                self.error("HUE-T002", format!("ambiguous forwarded method '{name}'; select the embedded field explicitly"), span);
                return Some(error_expr(span));
            }
            if let Some((path,candidate)) = candidates.pop() {
                let projected = self.project_field_path(value.clone(), &path, span, span);
                let receiver = self.adapt_inherent_receiver(projected, candidate.adaptation, allow_temporary);
                return Some(self.direct_call_with_first(candidate.id, Some(receiver), args, marker, span));
            }
            level = next;
        }
        None
    }

    // A shape-only hint may have an unknown scalar leaf. This is not an
    // executable typed value; normal argument checking resolves that leaf.
    fn extent_hint(&self, e: &ast::Expr) -> Option<Type> {
        match &e.kind {
            E::Array(items) => Some(Type::Inline(Box::new(items.first().and_then(|item|self.extent_hint(item)).unwrap_or(Type::Error)),items.len())),
            E::Unary(op @ (UnOp::Addr|UnOp::AddrMut), inner) => self.extent_hint(inner).map(|ty| Type::Ptr{mutable:*op==UnOp::AddrMut,inner:Box::new(ty)}),
            _=>self.hint(e),
        }
    }

    /// Infer only from type evidence, without lowering initializers, duplicating
    /// effects or changing source evaluation order. Concrete context wins over
    /// unsuffixed literals; unresolved literal-only parameters use normal defaults.
    fn record_arguments_hint(&self, id: usize, fields: &[ast::FieldInit]) -> Option<Vec<Type>> {
        let Type::Record(template)=&self.record_types[id] else {return None;};
        if template.type_args.is_empty(){return Some(Vec::new());}
        let mut types=vec![None;template.type_args.len()];
        for literals in [false,true] {
            for init in fields {
                let field=template.fields.iter().find(|f|f.name==init.name)?;
                if generics::substitute(&field.ty,&|index|types.get(index).cloned().flatten()).is_some() {continue;}
                let actual=if literals {
                    match &init.value.kind {
                        E::Int(_)=>Some(Type::I32),E::Float{..}=>Some(Type::CFloat(64)),
                        E::Bool(_)=>Some(Type::Bool),E::Char(_)=>Some(Type::Char),E::Unit=>Some(Type::Unit),_=>None,
                    }
                } else {self.hint(&init.value)};
                if let Some(actual)=actual {
                    if !generics::infer_parameter(&field.ty,&actual,&mut types){return None;}
                }
            }
        }
        types.into_iter().collect()
    }

    fn hint(&self, e: &ast::Expr) -> Option<Type> {
        match &e.kind {
            E::Layout(query, _) => Some(if query.is_predicate() { Type::Bool } else { Type::USIZE }),
            E::Path(path) => self
                .path_local(path)
                .map(|id| {
                    if id == usize::MAX {
                        self.result_override
                            .as_ref()
                            .unwrap_or(&self.current_signature().ret)
                            .clone()
                    } else if id >= self.locals.len() {
                        self.proof_binder_type(id).clone()
                    } else {
                        self.locals[id].ty.clone()
                    }
                })
                .or_else(|| {
                    self.proof_argument(path)
                        .map(|argument| argument.value.ty.clone())
                })
                .or_else(|| {
                    self.static_id(path)
                        .map(|id| self.static_value(id, e.span, false).ty)
                })
                .or_else(|| {
                    self.project
                        .lookup_variant(self.proof_scope_module(), path)
                        .map(|(id, _)| self.record_types[id].clone())
                }),
            E::Record(path,fields) => {
                let module=self.proof_scope_module();
                if self.project.lookup_variant(module,path).is_some(){return None;}
                let id=self.project.lookup_record(module,path).ok()?;
                if self.project.records[id].declaration.capacity_param.is_some(){return None;}
                let types=self.record_arguments_hint(id,fields)?;
                Some(self.nominal_type(id,&types))
            }
            E::Field(base, name, _) => {
                let layout = match self.hint(base)? {
                    Type::Record(record) => record,
                    Type::Ptr { inner, .. } => match *inner {
                        Type::Record(record) => record,
                        _ => return None,
                    },
                    _ => return None,
                };
                layout
                    .fields
                    .iter()
                    .find(|field| field.name == *name)
                    .map(|field| field.ty.clone())
            }
            E::Method(receiver, name, _, _) => {
                if let E::Path(path)=&receiver.kind && let Some(index)=self.path_local(path)
                    && let Some(witness)=self.paired_local_witness(index) && let Some(id)=witness.methods.get(name) {
                    return Some(self.signatures[*id].ret.clone());
                }
                if let Some(witness)=self.project.functions[self.id].bound_instance.as_ref()
                    && let Some(index)=witness.method_input
                    && matches!(&receiver.kind,E::Path(path) if self.path_local(path)==Some(index))
                    && let Some(id)=witness.methods.get(name)
                {return Some(self.signatures[*id].ret.clone());}
                if self
                    .project
                    .functions
                    .get(self.id)
                    .is_some_and(|entry| entry.bound_instance.is_some())
                    && let Some(ty) = self.hint(receiver)
                    && let Some(id) = self.bound_method_target(&ty, name)
                {
                    return Some(self.signatures[id].ret.clone());
                }
                if self.project.has_scoped_impls()
                    && let Some(ty) = self.hint(receiver)
                    && let Ok(Some(id)) =
                        dot_call_target(self.project, self.signatures, self.id, &ty, name)
                {
                    return Some(self.signatures[id].ret.clone());
                }
                match name.as_str() {
                    "len" => Some(Type::USIZE),
                    "bytes" if self.hint(receiver) == Some(Type::String) => Some(byte_view()),
                    "to_string" if self.hint(receiver).is_some_and(|ty| can_read_bytes(&ty)) => {
                        Some(Type::Option(Box::new(Type::String)))
                    }
                    "inner" => match self.hint(receiver) {
                        Some(Type::Option(inner)) => Some(*inner),
                        _ => None,
                    },
                    "as_ref" | "as_mut" => {
                        let pointer = self.hint(receiver)?;
                        let (inner, _) = raw_target(&pointer)?;
                        Some(Type::Ptr {
                            mutable: name == "as_mut",
                            inner: Box::new(inner.clone()),
                        })
                    }
                    _ => None,
                }
            }
            E::Index(base, _) => {
                let mut base = base.as_ref();
                while let E::Subslice { base: parent, .. } = &base.kind {
                    base = parent;
                }
                self.hint(base).and_then(|ty| element(&ty).cloned())
            }
            E::Call(target, args, _) => {
                if self.proof_depth != 0
                    && let (E::Path(path), [argument]) = (&target.kind, args.as_slice())
                    && path.as_slice() == ["old"]
                {
                    return self.hint(argument);
                }
                if let Some(Type::Function { ret, .. }) = self.hint(target) {
                    return Some(*ret);
                }
                if let E::TraitMethodPath(path) = &target.kind {
                    let module = self.project.functions[self.id].module;
                    let id = self
                        .project
                        .lookup_explicit_trait_method(module, path)
                        .ok()?;
                    return Some(self.signatures[id].ret.clone());
                }
                let E::Path(path) = &target.kind else {
                    return None;
                };
                if let Some(template) = self
                    .project
                    .lookup_bound_function(self.proof_scope_module(), path)
                {
                    let receiver = self.hint(args.first()?)?;
                    let id = bound_call_target(
                        self.project,
                        self.signatures,
                        self.id,
                        template,
                        &receiver,
                    )
                    .ok()??;
                    return Some(self.signatures[id].ret.clone());
                }
                self.project
                    .lookup_function(self.proof_scope_module(), path)
                    .ok()
                    .filter(|&id| self.signatures[id].type_params == 0)
                    .map(|id| self.signatures[id].ret.clone())
            }
            E::Bool(_) => Some(Type::Bool),
            E::Char(_) => Some(Type::Char),
            E::Text(_) => Some(Type::String),
            E::AssetBytes { text, .. } => Some(if *text { Type::String } else { byte_view() }),
            E::GpuKernelArtifact { .. } => Some(byte_view()),
            E::Unary(UnOp::Neg, value) => self.hint(value),
            E::Unary(UnOp::Deref, value) => match self.hint(value)? {
                Type::Ptr { inner, .. } | Type::RawPtr { inner, .. } | Type::Owner(inner) => {
                    Some(*inner)
                }
                _ => None,
            },
            E::Binary(
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem,
                left,
                right,
            ) => self.hint(left).or_else(|| self.hint(right)),
            _ => None,
        }
    }

    fn unary(&mut self, op: UnOp, value: &ast::Expr, hint: Option<&Type>, span: Span) -> Expr {
        match op {
            UnOp::Addr | UnOp::AddrMut | UnOp::RawAddr | UnOp::RawAddrMut => {
                if self.proof_depth != 0 && !self.proof_stack.is_empty() {
                    self.error(
                        "HUE-T012",
                        "pass an existing view to a reusable specification",
                        span,
                    );
                    return error_expr(span);
                }
                if op == UnOp::Addr
                    && let ast::ExprKind::Unary(UnOp::Deref, operand) = &value.kind
                    && matches!(self.hint(operand), Some(Type::TraitOwner(_)))
                {
                    let owner = self.place(operand, false);
                    if let Type::TraitOwner(object) = &owner.ty {
                        let ty = Type::TraitRef(object.clone());
                        return ex(K::BorrowTraitOwner(Box::new(owner)), ty, span);
                    }
                }
                let raw = matches!(op, UnOp::RawAddr | UnOp::RawAddrMut);
                let mutable = matches!(op, UnOp::AddrMut | UnOp::RawAddrMut);
                let place = self.place(value, mutable);
                if matches!(place.ty, Type::DataArray(..)) {
                    self.error(
                        "HUE-T048",
                        "borrow initialized elements or a slice such as items[0..items.len()]",
                        span,
                    );
                    return error_expr(span);
                }
                if !raw && !mutable && matches!(place.ty, Type::TraitInline(_)) {
                    return self.borrow_trait_inline(place, span);
                }
                let descriptor_array = existential::descriptor_collection(&place.ty)
                    || matches!(&place.ty, Type::HeapArray(item) if matches!(**item, Type::TraitRef(_)));
                if (raw || mutable || !descriptor_array)
                    && existential::unsupported_position(
                        &place.ty,
                        "behind this pointer",
                        span,
                        self.errors,
                    )
                {
                    return error_expr(span);
                }
                if matches!(place.kind, K::Static(_)) {
                    self.error("HUE-T045", "Static storage currently supports only direct reads and writes; its address cannot be taken", span);
                    return error_expr(span);
                }
                if matches!(place.kind, K::Local(id) if id != usize::MAX && id >= self.locals.len())
                {
                    self.error(
                        "HUE-T012",
                        "a proof binding has no addressable program storage",
                        span,
                    );
                    return error_expr(span);
                }
                if place.ty.contains_subset_reference()
                    ||place.ty.contains_enum_subset() && (raw||mutable||place.ty.direct_copy_subset().is_none()
                        ||!matches!(&place.kind,K::Local(_) | K::Deref(_))){
                    self.error("HUE-T016","Only direct shared local enum subset references and same-type reborrows are supported",span);
                    return error_expr(span);
                }
                let pointee = match &place.ty {
                    Type::Owner(inner)
                        if !raw && !mutable && matches!(inner.as_ref(), Type::Str | Type::CStr) =>
                    {
                        inner.as_ref().clone()
                    }
                    ty => ty.clone(),
                };
                let inner = Box::new(pointee);
                let ty = if raw {
                    Type::RawPtr { mutable, inner }
                } else {
                    Type::Ptr { mutable, inner }
                };
                ex(
                    K::Borrow {
                        mutable,
                        raw,
                        place: Box::new(place),
                    },
                    ty,
                    span,
                )
            }
            UnOp::Deref => {
                let value = self.expression(value, None);
                let ty = match &value.ty {
                    Type::RawPtr { inner, .. }
                        if matches!(inner.as_ref(), Type::COpaque { .. }) =>
                    {
                        self.error("HUE-F016", "cannot dereference an incomplete C type", span);
                        Type::Error
                    }
                    Type::Ptr { inner, .. } | Type::RawPtr { inner, .. } | Type::Owner(inner)
                        if !matches!(inner.as_ref(), Type::Slice(_) | Type::Str | Type::CStr) =>
                    {
                        inner.as_ref().clone()
                    }
                    Type::Error => Type::Error,
                    _ => {
                        self.error(
                            "HUE-T007",
                            "dereference requires a pointer to a sized value",
                            span,
                        );
                        Type::Error
                    }
                };
                ex(K::Deref(Box::new(value)), ty, span)
            }
            UnOp::Alloc => {
                // Retain the legacy @str spelling for allocated text literals.
                let legacy = Type::Ptr {
                    mutable: false,
                    inner: Box::new(Type::Str),
                };
                let value = self.expression(
                    value,
                    match hint {
                        _ if matches!(value.kind, E::Text(_)) => Some(&legacy),
                        Some(Type::Owner(inner))
                            if !matches!(inner.as_ref(), Type::Str | Type::CStr) =>
                        {
                            Some(inner)
                        }
                        _ => None,
                    },
                );
                if existential::unsupported_position(
                    &value.ty,
                    "inside a heap allocation",
                    span,
                    self.errors,
                ) {
                    return error_expr(span);
                }
                let owned = match &value.ty {
                    Type::Ptr { inner, .. } if matches!(inner.as_ref(), Type::Str | Type::CStr) => {
                        inner.as_ref().clone()
                    }
                    ty => ty.clone(),
                };
                let ty = Type::Owner(Box::new(owned));
                ex(K::Alloc(Box::new(value)), ty, span)
            }
            UnOp::Not => {
                let value = self.expression(value, Some(&Type::Bool));
                ex(K::Not(Box::new(value)), Type::Bool, span)
            }
            UnOp::Neg => {
                if let E::Int(n) = value.kind
                    && let Some(ty) = hint
                    && let Some(literal) = self.wide_integer_literal(ty,n,true,span)
                { return literal; }
                if let Some(ty)=hint {
                    let decimal=match &value.kind {
                        E::Float{decimal,..}=>Some(Cow::Borrowed(decimal.as_str())),
                        E::Int(n) if matches!(ty,Type::Record(_))=>Some(Cow::Owned(n.to_string())),
                        _=>None,
                    };
                    if let Some(decimal)=decimal && let Some(literal)=self.extended_float_literal(ty,&decimal,true,span) {return literal;}
                }
                let ty = hint
                    .filter(|ty| matches!(ty, Type::Int(_) | Type::CFloat(_)))
                    .cloned()
                    .or_else(|| self.hint(value));
                let value = if let E::Int(n) = value.kind {
                    let ty = ty
                        .filter(|ty| matches!(ty, Type::Int(_)))
                        .unwrap_or(Type::I32);
                    if let Type::Int(int) = ty
                        && (!int.signed || n > (1u128 << (int.bits - 1)))
                    {
                        self.error(
                            "HUE-T006",
                            format!("negative literal does not fit {ty}"),
                            span,
                        );
                    }
                    ex(K::Int(n), ty, value.span)
                } else {
                    self.expression(value, ty.as_ref())
                };
                if let Type::Record(record)=&value.ty
                    && self.project.is_std_module(record.module)
                    && matches!(record.name.as_str(),"std::num::F16"|"std::num::BF16"|"std::num::F8E5M2"|"std::num::F8E4M3FN"|"std::num::quad::F128"|"std::num::I128"|"std::num::SNorm8"|"std::num::SNorm16")
                {
                    if self.proof_depth!=0 {self.error("HUE-T012","extended numeric negation is not yet a symbolic proof operation",span);return error_expr(span);}
                    let mut path=record.name.split("::").map(str::to_owned).collect::<Vec<_>>();
                    path.push("__op_neg".into());
                    let id=match self.project.lookup_function(self.project.functions[self.id].module,&path){
                        Ok(id)=>id,Err(message)=>{self.error("HUE-T002",message,span);return error_expr(span);}
                    };
                    let signature=&self.signatures[id];
                    if signature.params.len()!=1||signature.params[0].ty!=value.ty||signature.allocation!=AllocationEffect::Free{
                        self.error("HUE-T006","invalid standard numeric negation signature",span);return error_expr(span);
                    }
                    self.callees.insert(path,id);
                    return ex(K::Call(id,vec![value],signature.allocation,Vec::new()),signature.ret.clone(),span);
                }
                if !matches!(
                    value.ty,
                    Type::Int(Int { signed: true, .. }) | Type::CFloat(_) | Type::Error
                ) {
                    self.error(
                        "HUE-T006",
                        "negation requires a signed integer or float",
                        span,
                    );
                }
                let ty = value.ty.clone();
                ex(K::Neg(Box::new(value)), ty, span)
            }
            UnOp::Destroy => {
                self.error("HUE-T013", "use early destruction as a statement", span);
                error_expr(span)
            }
        }
    }

    // Lower the built-in record-backed operators through ordinary typed
    // by-value calls. Reuse each already-lowered operand exactly once.
    fn extended_numeric_operator(&mut self, op: BinOp, left: Expr, right: Expr, span: Span) -> Option<Expr> {
        let Type::Record(record)=&left.ty else{return None};
        if !self.project.is_std_module(record.module) || left.ty!=right.ty {return None;}
        let float=matches!(record.name.as_str(),"std::num::F16"|"std::num::BF16"|"std::num::F8E5M2"|"std::num::F8E4M3FN"|"std::num::quad::F128");
        let integer=matches!(record.name.as_str(),"std::num::U128"|"std::num::I128");
        let normalized=matches!(record.name.as_str(),"std::num::UNorm8"|"std::num::UNorm16"|"std::num::SNorm8"|"std::num::SNorm16");
        if !(float||integer||normalized){return None;}
        let method=match op {
            BinOp::Eq|BinOp::Ne=>"equal",
            BinOp::Lt=>"less",BinOp::Le=>"less_equal",BinOp::Gt=>"greater",BinOp::Ge=>"greater_equal",
            BinOp::Add if float||integer||normalized=>"add",BinOp::Sub if float||integer||normalized=>"sub",BinOp::Mul if float||integer||normalized=>"mul",BinOp::Div if float||integer||normalized=>"div",BinOp::Rem if integer=>"rem",
            _=>return None,
        };
        if self.proof_depth!=0 {
            // Runtime methods are not proof predicates. The representation
            // itself remains available to contracts via public fields.
            self.error("HUE-T012","extended numeric operators are not yet available in symbolic proofs",span);
            return Some(error_expr(span));
        }
        let mut path=record.name.split("::").map(str::to_owned).collect::<Vec<_>>();
        path.push(format!("__op_{method}"));
        let id=match self.project.lookup_function(self.project.functions[self.id].module,&path){
            Ok(id)=>id,Err(message)=>{self.error("HUE-T002",message,span);return Some(error_expr(span));}
        };
        let signature=&self.signatures[id];
        if signature.params.len()!=2||signature.params[0].ty!=left.ty||signature.params[1].ty!=right.ty||signature.allocation!=AllocationEffect::Free{
            self.error("HUE-T006","invalid standard numeric operator signature",span);return Some(error_expr(span));
        }
        self.callees.insert(path,id);
        let call=ex(K::Call(id,vec![left,right],signature.allocation,Vec::new()),signature.ret.clone(),span);
        Some(if op==BinOp::Ne {ex(K::Not(Box::new(call)),Type::Bool,span)}else{call})
    }

    fn binary(
        &mut self,
        op: BinOp,
        lhs: &ast::Expr,
        rhs: &ast::Expr,
        hint: Option<&Type>,
        span: Span,
    ) -> Expr {
        let (left, right, ty) = if op == BinOp::Coalesce {
            let first = self.expression(lhs, None);
            let ty = if let Type::Option(inner) = &first.ty {
                inner.as_ref().clone()
            } else {
                self.error("HUE-T007", "left operand of ?? must be an Option", lhs.span);
                Type::Error
            };
            let fallback = self.expression(rhs, Some(&ty));
            (first, fallback, ty)
        } else if matches!(op, BinOp::And | BinOp::Or) {
            (
                self.expression(lhs, Some(&Type::Bool)),
                self.expression(rhs, Some(&Type::Bool)),
                Type::Bool,
            )
        } else {
            let compare = matches!(
                op,
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
            );
            let discovered = self.hint(lhs).or_else(|| self.hint(rhs)).map(|ty| {
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    option_variants::option_option_type(&ty)
                        .or_else(|| self.variant_parent(&ty))
                        .unwrap_or(ty)
                } else {
                    ty
                }
            });
            let expected = if compare {
                discovered.as_ref()
            } else {
                hint.or(discovered.as_ref())
            };
            let (left, right) = if option_variants::is_option_none_syntax(lhs) {
                let right = self.expression(rhs, expected);
                (self.expression(lhs, Some(&right.ty)), right)
            } else {
                let left = self.expression(lhs, expected);
                let right = self.expression(rhs, Some(&left.ty));
                (left, right)
            };
            if matches!(left.ty,Type::Record(_)) && let Some(value)=self.extended_numeric_operator(op,left.clone(),right.clone(),span) {
                return value;
            }
            if matches!(op, BinOp::Eq | BinOp::Ne)
                && left.ty == right.ty
                && matches!(&left.ty, Type::Record(record) if record.unit_enum)
            {
                let tag = |mut value: Expr| {
                    if let K::Record(fields) = &mut value.kind
                        && let Some((0, tag)) = fields.pop()
                    {
                        return tag;
                    }
                    ex(
                        K::Field(Box::new(value), 0),
                        Type::Int(Int {
                            signed: false,
                            bits: 32,
                        }),
                        span,
                    )
                };
                return ex(
                    K::Binary(op, Box::new(tag(left)), Box::new(tag(right))),
                    Type::Bool,
                    span,
                );
            }
            let supported = matches!(&left.ty, Type::Simd(lane, _) if matches!(&**lane, Type::CFloat(_)))
                && matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div)
                || matches!(left.ty, Type::Int(_) | Type::Error)
                || matches!(left.ty, Type::CFloat(_))
                    && (compare || matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div))
                || matches!(op, BinOp::Eq | BinOp::Ne)
                    && (matches!(left.ty, Type::Bool | Type::Char | Type::String)
                        || matches!(left.ty, Type::Record(_))
                            && adts::structural_equality(&left.ty)
                        || matches!(left.ty, Type::Option(_))
                            && (option_variants::is_option_none_syntax(lhs)
                                || option_variants::is_option_none_syntax(rhs)));
            if !supported {
                self.error(
                    "HUE-T006",
                    format!("operator {op:?} is unsupported on {}", left.ty),
                    span,
                );
            }
            let ty = if compare { Type::Bool } else { left.ty.clone() };
            (left, right, ty)
        };
        ex(K::Binary(op, Box::new(left), Box::new(right)), ty, span)
    }

    fn scoped_closure_call(&mut self, params: &[ast::ClosureParam], body: &ast::Expr, args: &[ast::Expr],
        marker: AllocationEffect, expected: Option<&Type>, span: Span) -> Expr {
        if self.proof_depth != 0 || self.staged_block || marker != AllocationEffect::Free || params.len() != args.len() {
            self.error("HUE-T013", "scoped closure invocation requires a runtime expression, no allocation marker, and matching parameter count", span);
            return error_expr(span);
        }
        // Evaluate arguments before any closure parameter enters lexical scope.
        // Internal binding names cannot be spelled in source.
        let mut temporaries = Vec::new();
        let mut bindings = Vec::new();
        for (index, (parameter, argument)) in params.iter().zip(args).enumerate() {
            let name = format!("<arrow:{}:{}:{}>", span.file, span.start, index);
            temporaries.push(ast::Stmt {
                span: argument.span,
                kind: S::Let { name: name.clone(), mutable: false, ty: parameter.ty.clone(), init: Some(argument.clone()) }
            });
            bindings.push(ast::Stmt {
                span: parameter.span,
                kind: S::Let { name: parameter.name.clone(), mutable: false, ty: None,
                    init: Some(ast::Expr { span: parameter.span, kind: E::Path(vec![name]) }) }
            });
        }
        let inner = ast::Expr { span: body.span, kind: E::Block(ast::Block {
            stmts: bindings, tail: Some(Box::new(body.clone())), span: body.span
        }) };
        let outer = ast::Block { stmts: temporaries, tail: Some(Box::new(inner)), span };
        self.closure_loop_boundaries.push(self.loops.len());
        let result = self.block_value(&outer, expected);
        self.closure_loop_boundaries.pop();
        result
    }

    fn call(
        &mut self,
        target: &ast::Expr,
        args: &[ast::Expr],
        marker: AllocationEffect,
        expected: Option<&Type>,
        span: Span,
    ) -> Expr {
        if let E::ValuePath {path, arguments} = &target.kind
            && self.project.lookup_function(self.project.functions[self.id].module,path).is_ok()
            && let Some(types)=ast::bare_type_arguments(arguments)
        {
            let typed=ast::Expr{kind:E::MixedValuePath{path:path.clone(),types,arguments:Vec::new(),member:None,method_types:Vec::new()},span:target.span};
            return self.call(&typed,args,marker,expected,span);
        }
        if let E::MixedValuePath{path,types,arguments,member,method_types}=&target.kind {
            if !arguments.is_empty() || member.is_some() || !method_types.is_empty() {
                self.error("HUE-R009","compile-time values are not specialized",target.span);
                return error_expr(span);
            }
            let module=self.project.functions[self.id].module;
            let Ok(id)=self.project.lookup_function(module,path) else {
                self.error("HUE-T015","cannot resolve explicit mixed value specialization",target.span);
                return error_expr(span);
            };
            let signature=&self.signatures[id];
            if signature.type_params!=types.len() || signature.params.len()!=args.len() || types.is_empty() {
                self.error("HUE-T015","explicit mixed specialization needs the exact type and runtime argument counts",span);
                return error_expr(span);
            }
            self.check_call_marker(marker,signature.allocation,span,Some(signature.declaration));
            let types=types.iter().map(|ty|self.type_in_body(ty,module)).collect::<Vec<_>>();
            if types.iter().any(|ty| !generics::supported_argument(ty)) {
                self.error("HUE-T015","explicit type arguments must be supported Copy types",target.span);
                return error_expr(span);
            }
            self.callees.insert(path.clone(),id);
            return self.generic_call(id,None,args,span,Some(types));
        }
        if let E::ArrowClosure { params, body } = &target.kind {
            return self.scoped_closure_call(params, body, args, marker, expected, span);
        }
        if let E::TraitMethodPath(path) = &target.kind
            && let Some((path, parent, tag, ty)) = self.explicit_variant(path, span)
        {
            if ty == Type::Error {
                return error_expr(span);
            }
            self.check_call_marker(marker, AllocationEffect::Free, span, None);
            return self.enum_tuple(&path, parent, tag, args, Some(&ty), span);
        }
        if let E::Path(path) = &target.kind
            && self.path_local(path).is_none()
            && let Some((parent, tag)) =
                self.project.lookup_variant(self.proof_scope_module(), path)
        {
            self.check_call_marker(marker, AllocationEffect::Free, span, None);
            return self.enum_tuple(path, parent, tag, args, expected, span);
        }
        if let E::Path(path) = &target.kind
            && let [name] = path.as_slice()
            && let Some(int) = integer_type(name)
            && self.path_local(path).is_none()
        {
            self.check_call_marker(marker, AllocationEffect::Free, span, None);
            let [argument] = args else {
                self.error(
                    "HUE-T008",
                    "integer conversion takes exactly one argument",
                    span,
                );
                return error_expr(span);
            };
            let ty = Type::Int(int);
            let literal = matches!(argument.kind, E::Int(_))
                || matches!(&argument.kind, E::Unary(UnOp::Neg, inner) if matches!(inner.kind, E::Int(_)));
            let value = self.expression(argument, literal.then_some(&ty));
            if !matches!(value.ty, Type::Int(_) | Type::Char) {
                if value.ty != Type::Error {
                    self.error(
                        "HUE-T004",
                        "integer conversion requires an integer or Unicode character argument",
                        argument.span,
                    );
                }
                return error_expr(span);
            }
            return ex(K::IntCast(Box::new(value)), ty, span);
        }
        if self.proof_depth != 0 {
            return self.proof_call(target, args, marker, span);
        }
        if let E::TraitMethodPath(path) = &target.kind {
            let module=self.project.functions[self.id].module;
            if path.target.is_none()
                && let Ok(record)=self.project.lookup_record(module,&path.trait_path)
                && !self.project.enums.contains_key(&record)
            {
                let actual=path.arguments.iter().map(|ty|self.type_in_body(ty,module)).collect::<Vec<_>>();
                if actual.iter().any(|ty|!generics::supported_argument(ty)) {
                    self.error("HUE-T015","associated type arguments must be supported Copy types",target.span);
                    return error_expr(span);
                }
                let (id,permutation)=match self.project.inherent_generic_associated(module,self.id,path,&actual) {
                    Ok(candidate)=>candidate,
                    Err(reason)=>{
                        self.error("HUE-T015",reason,target.span);
                        return error_expr(span);
                    }
                };
                let signature=&self.signatures[id];
                if signature.type_params<permutation.len() || signature.params.len()!=args.len(){
                    self.error("HUE-T015","associated call requires exact type and runtime argument counts",span);
                    return error_expr(span);
                }
                let own=signature.type_params-permutation.len();
                if !path.method_types.is_empty() && path.method_types.len()!=own{
                    self.error("HUE-T015","associated call requires the exact independent method type argument count",span);
                    return error_expr(span);
                }
                self.check_call_marker(marker,signature.allocation,span,Some(signature.declaration));
                let mut types=permutation.iter().map(|&index|actual[index].clone()).collect::<Vec<_>>();
                let explicit=path.method_types.iter().map(|ty|self.type_in_body(ty,module)).collect::<Vec<_>>();
                if explicit.iter().any(|ty|!generics::supported_argument(ty)){
                    self.error("HUE-T015","method type arguments must be supported Copy types",target.span);
                    return error_expr(span);
                }
                types.extend(explicit);
                self.scoped_callees.push((CallPath::AssociatedRecord{path:Box::new(path.clone()),permutation,actual},id));
                if signature.type_params==0{return self.direct_call(id,args,marker,span);}
                return self.generic_call(id,None,args,span,Some(types));
            }
            let Some(id) = self.explicit_trait_method(path, target.span) else {
                return error_expr(span);
            };
            return self.direct_call(id, args, marker, span);
        }
        let E::Path(path) = &target.kind else {
            return self.indirect_call(target, args, marker, span);
        };
        if self.path_local(path).is_some() {
            return self.indirect_call(target, args, marker, span);
        }
        if path.as_slice() == ["init"] {
            return self.raw_init(args, marker, span);
        }
        if path.as_slice() == ["try_filled_array"] {
            self.check_call_marker(marker,AllocationEffect::MayAllocate,span,None);
            let [length,initializer]=args else {
                self.error("HUE-T008","try_filled_array takes a length and Copy initializer",span);
                return error_expr(span);
            };
            let count=self.expression(length,Some(&Type::USIZE));
            if count.ty!=Type::USIZE {return error_expr(span);}
            let hint=expected.and_then(|ty|match ty {Type::Option(a)=>match a.as_ref(){Type::HeapArray(t)=>Some(t.as_ref()),_=>None},_=>None});
            let value=self.expression(initializer,hint);
            if !value.ty.is_copy() || !value.ty.heap_payload() || !crate::layout::value(&value.ty).is_some_and(|l|l.size>0&&l.align<=16) {
                self.error("HUE-T015","try_filled_array requires a closed Copy element with native layout and alignment at most 16",span);
                return error_expr(span);
            }
            let ty=Type::Option(Box::new(Type::HeapArray(Box::new(value.ty.clone()))));
            return ex(K::FillArray(Box::new(count),Box::new(value)),ty,span);
        }
        if path.as_slice() == ["try_copy_slice"] {
            self.check_call_marker(marker, AllocationEffect::MayAllocate, span, None);
            let [source] = args else {
                self.error("HUE-T008", "try_copy_slice takes exactly one slice", span);
                return error_expr(span);
            };
            let value = self.expression(source, None);
            let Type::Ptr { inner, .. } = &value.ty else {
                self.error("HUE-T015", "try_copy_slice requires an initialized slice", span);
                return error_expr(span);
            };
            let Type::Slice(item) = inner.as_ref() else {
                self.error("HUE-T015", "try_copy_slice requires an initialized slice", span);
                return error_expr(span);
            };
            if !item.is_copy() || !item.heap_payload() || !crate::layout::value(item).is_some_and(|l| l.size > 0 && l.align <= 16) {
                self.error("HUE-T015", "try_copy_slice requires a closed Copy element with native layout and alignment at most 16", span);
                return error_expr(span);
            }
            let ty = Type::Option(Box::new(Type::HeapArray(item.clone())));
            return ex(K::CopySlice(Box::new(value)), ty, span);
        }
        if path.as_slice() == ["try_alloc"] {
            self.check_call_marker(marker, AllocationEffect::MayAllocate, span, None);
            let [initializer] = args else {
                self.error("HUE-T008", "try_alloc takes exactly one initializer", span);
                return error_expr(span);
            };
            let value =
                self.expression(initializer, expected.and_then(Type::optional_boxed_payload));
            if !value.ty.unique_heap_payload() {
                if value.ty != Type::Error {
                    self.error(
                        "HUE-T015",
                        "try_alloc requires a self-contained scalar, fixed array, or closed record (including nested owned strings) with native alignment of at most 16 bytes",
                        value.span,
                    );
                }
                return error_expr(span);
            }
            let owner = Type::Owner(Box::new(value.ty.clone()));
            return ex(
                K::Alloc(Box::new(value)),
                Type::Option(Box::new(owner)),
                span,
            );
        }
        let module = self.project.functions[self.id].module;
        let project = self.project;
        if project.is_value_function(module, path) {
            if args.is_empty() {
                self.error("HUE-T015", "cannot infer a compile-time extent without an array argument; use ::<N>", span);
                return error_expr(span);
            }
            // Inspect type and literal shape hints before lowering arguments.
            // Inferred later dimensions do not cause a second evaluation of
            // earlier effectful operands or change source argument ordering.
            let mut hints: Vec<_> = args.iter().map(|arg| self.extent_hint(arg)).collect();
            let mut first = None;
            let n = match project.infer_value_extent(module, path, &hints) {
                Ok(n) => n,
                Err(message) if hints[0].is_none() && !message.starts_with("conflicting inferred extents") => {
                    // Preserve the old first-argument inference fallback, and
                    // use the lowered value directly in the actual call.
                    let value = self.expression(&args[0], None);
                    if value.ty == Type::Error { return error_expr(span); }
                    hints[0] = Some(value.ty.clone());
                    first = Some(value);
                    match project.infer_value_extent(module,path,&hints) {
                        Ok(n)=>n,
                        Err(message)=>{self.error("HUE-T015",message,span);return error_expr(span);}
                    }
                }
                Err(message)=>{self.error("HUE-T015",message,span);return error_expr(span);}
            };
            let mut selected = path.clone();
            selected.push(ast::value_member(&n));
            let Ok(id) = project.lookup_function(module, &selected) else {
                project.request_value_instance(module, path, n);
                self.error("HUE-T015", "compile-time extent arguments await specialization", span);
                return error_expr(span);
            };
            self.scoped_callees.push((CallPath::Value{path:path.clone(),arguments:hints},id));
            let rest=&args[usize::from(first.is_some())..];
            return self.direct_call_with_first(id, first, rest, marker, span);
        }
        if let Some(template) = project.lookup_bound_function(module, path) {
            if template.function.second_trait_bound.is_some(){return self.bound_pair_call(template,path,args,marker,span);}
            let Some((first, rest)) = args.split_first() else {
                self.error(
                    "HUE-T008",
                    "a trait-bound call needs a first argument to select the implementation",
                    span,
                );
                return error_expr(span);
            };
            let value = self.expression(first, None);
            if value.ty == Type::Error {
                return error_expr(span);
            }
            let selection =
                bound_call_target(project, self.signatures, self.id, template, &value.ty);
            let selected = match selection {
                Ok(selected) => selected,
                Err(error) => {
                    self.errors.push(project.trait_error(error, first.span));
                    return error_expr(span);
                }
            };
            let Some(id) = selected else {
                let mut diagnostic = Diagnostic::error(
                    "HUE-T015",
                    format!(
                        "no matching trait implementation for argument type {} in call to '{}'",
                        value.ty,
                        path.join("::")
                    ),
                    first.span,
                );
                diagnostic.related.push(Related {
                    span: template
                        .function
                        .trait_bound
                        .as_ref()
                        .expect("trait-bound declaration")
                        .span,
                    message: "Generic trait bound declared here".into(),
                });
                diagnostic.help.push("Pass a value or reference that matches the first parameter and implements the required trait.".into());
                self.errors.push(diagnostic);
                return error_expr(span);
            };
            self.scoped_callees.push((
                CallPath::Bound {
                    path: path.clone(),
                    receiver: Box::new(value.ty.clone()),
                },
                id,
            ));
            return self.direct_call_with_first(id, Some(value), rest, marker, span);
        }
        if let Some((name, family)) = path.split_last()
            && name == "literal"
            && self.project.lookup_standard(module, family)
                == Some(StandardItem::CScalar(CScalar::Str))
        {
            self.type_refs.insert(
                family.to_vec(),
                TypeDependency::Standard(StandardItem::CScalar(CScalar::Str)),
            );
            self.check_call_marker(marker, AllocationEffect::Free, span, None);
            let [
                ast::Expr {
                    kind: E::Text(text),
                    ..
                },
            ] = args
            else {
                self.error(
                    "HUE-F007",
                    "CStr::literal requires one string literal",
                    span,
                );
                return error_expr(span);
            };
            if text.contains('\0') {
                self.error(
                    "HUE-F007",
                    "a C string literal cannot contain an interior NUL",
                    args[0].span,
                );
                return error_expr(span);
            }
            let mut terminated = text.clone();
            terminated.push('\0');
            return ex(
                K::Text(terminated),
                Type::Ptr {
                    mutable: false,
                    inner: Box::new(Type::CStr),
                },
                span,
            );
        }
        if let Some((name, family)) = path.split_last()
            && matches!(
                name.as_str(),
                "local" | "atomic" | "try_local" | "try_atomic"
            )
            && self.project.lookup_standard(module, family) == Some(StandardItem::Shared)
        {
            self.type_refs.insert(
                family.to_vec(),
                TypeDependency::Standard(StandardItem::Shared),
            );
            self.check_call_marker(marker, AllocationEffect::MayAllocate, span, None);
            let [arg] = args else {
                self.error("HUE-T008", "shared construction takes one payload", span);
                return error_expr(span);
            };
            let recoverable = matches!(name.as_str(), "try_local" | "try_atomic");
            let mode = if matches!(name.as_str(), "local" | "try_local") {
                SharingMode::Local
            } else {
                SharingMode::Atomic
            };
            let expected_owner = if recoverable {
                match expected {
                    Some(Type::Option(owner)) => Some(owner.as_ref()),
                    _ => None,
                }
            } else {
                expected
            };
            let hint = match expected_owner {
                Some(Type::Shared(payload, expected_mode)) if *expected_mode == mode => {
                    Some(payload.as_ref())
                }
                _ => None,
            };
            let value = self.expression(arg, hint);
            if recoverable && !value.ty.heap_payload() {
                if value.ty != Type::Error {
                    self.error(
                        "HUE-T015",
                        "recoverable shared construction needs a self-contained scalar, fixed array, or record with native alignment of at most 16 bytes",
                        arg.span,
                    );
                }
                return error_expr(span);
            }
            if !shared_payload(&value.ty) {
                if value.ty != Type::Error {
                    self.error("HUE-T015", "shared payloads currently exclude pointers, Shared, Watch, and custom destruction", arg.span);
                }
                return error_expr(span);
            }
            let ty = Type::Shared(Box::new(value.ty.clone()), mode);
            if recoverable {
                return ex(
                    K::Shared(SharedOp::TryNew, Box::new(value)),
                    Type::Option(Box::new(ty)),
                    span,
                );
            }
            return ex(K::Shared(SharedOp::New, Box::new(value)), ty, span);
        }
        if let Some((last, family)) = path.split_last()
            && self.project.lookup_standard(module, family) == Some(StandardItem::String)
        {
            self.type_refs.insert(
                family.to_vec(),
                TypeDependency::Standard(StandardItem::String),
            );
            return self.owned_string_constructor(last, args, marker, span);
        }
        if let Some((method, family)) = path.split_last()
            && self.project.lookup_standard(module, family) == Some(StandardItem::InlineString)
        {
            if !matches!(method.as_str(), "from" | "from_bytes") {
                self.error(
                    "HUE-T002",
                    format!("InlineString has no constructor '{method}'"),
                    span,
                );
                return error_expr(span);
            }
            let capacity = match expected {
                Some(Type::Record(record)) => self.project.inline_string_capacity(record),
                Some(Type::Error) => return error_expr(span),
                _ => None,
            };
            let Some(capacity) = capacity else {
                self.error(
                    "HUE-T015",
                    "give the result a type such as Option<InlineString<32>> or use InlineString<32>::from(...) to specify the capacity",
                    span,
                );
                return error_expr(span);
            };
            let mut selected = family.to_vec();
            selected.extend([format!("<{capacity}>"), method.clone()]);
            let id = match self.project.lookup_function(module, &selected) {
                Ok(id) => id,
                Err(message) => {
                    self.error("HUE-T002", message, span);
                    return error_expr(span);
                }
            };
            self.callees.insert(selected, id);
            return self.direct_call(id, args, marker, span);
        }
        if let Some((last, family)) = path.split_last()
            && self.project.lookup_standard(module, family) == Some(StandardItem::Simd)
        {
            self.type_refs.insert(
                family.to_vec(),
                TypeDependency::Standard(StandardItem::Simd),
            );
            self.check_call_marker(marker, AllocationEffect::Free, span, None);
            use crate::ir::SimdOp;
            if matches!(last.as_str(), "len" | "extract_range" | "swizzle_dyn") {
                return self.simd_ergonomic_call(last, args, expected, span);
            }
            if let Some((op, arity)) = match last.as_str() {
                "abs" => Some((SimdOp::FloatAbs, 1)),
                "neg" => Some((SimdOp::FloatNeg, 1)),
                "recip" => Some((SimdOp::FloatRecip, 1)),
                "sqrt" => Some((SimdOp::FloatSqrt, 1)),
                "signum" => Some((SimdOp::FloatSignum, 1)),
                "to_degrees" => Some((SimdOp::FloatToDegrees, 1)),
                "to_radians" => Some((SimdOp::FloatToRadians, 1)),
                "mul_add" => Some((SimdOp::FloatMulAdd, 3)),
                "sin" => Some((SimdOp::FloatSin, 1)),
                "cos" => Some((SimdOp::FloatCos, 1)),
                "exp" => Some((SimdOp::FloatExp, 1)),
                "exp2" => Some((SimdOp::FloatExp2, 1)),
                "ln" => Some((SimdOp::FloatLn, 1)),
                "log" => Some((SimdOp::FloatLog, 2)),
                "log2" => Some((SimdOp::FloatLog2, 1)),
                "log10" => Some((SimdOp::FloatLog10, 1)),
                "trunc" => Some((SimdOp::FloatTrunc, 1)),
                "floor" => Some((SimdOp::FloatFloor, 1)),
                "ceil" => Some((SimdOp::FloatCeil, 1)),
                "round" => Some((SimdOp::FloatRound, 1)),
                "round_ties_even" => Some((SimdOp::FloatRoundTiesEven, 1)),
                "fract" => Some((SimdOp::FloatFract, 1)),
                "copysign" => Some((SimdOp::FloatCopySign, 2)),
                "is_nan" => Some((SimdOp::FloatIsNan, 1)),
                "is_finite" => Some((SimdOp::FloatIsFinite, 1)),
                "is_infinite" => Some((SimdOp::FloatIsInfinite, 1)),
                "is_sign_positive" => Some((SimdOp::FloatIsSignPositive, 1)),
                "is_sign_negative" => Some((SimdOp::FloatIsSignNegative, 1)),
                "is_normal" => Some((SimdOp::FloatIsNormal, 1)),
                "is_subnormal" => Some((SimdOp::FloatIsSubnormal, 1)),
                "is_zero" => Some((SimdOp::FloatIsZero, 1)),
                _ => None,
            } {
                if op.hosted_math()
                    && (self.project.target != crate::resolve::TargetKind::Hosted
                        || self.project.ape)
                {
                    self.error(
                        "HUE-T015",
                        "This SIMD operation requires a hosted math runtime",
                        span,
                    );
                    return error_expr(span);
                }
                if args.len() != arity {
                    self.error("HUE-T008", "invalid floating SIMD arity", span);
                    return error_expr(span);
                }
                let input = self.expression(&args[0], None);
                let Type::Simd(l, n) = &input.ty else {
                    self.error("HUE-T015", "expected floating SIMD vector", span);
                    return error_expr(span);
                };
                if matches!(l.as_ref(), Type::Int(i) if i.signed)
                    && matches!(
                        op,
                        SimdOp::FloatAbs | SimdOp::FloatNeg | SimdOp::FloatSignum
                    )
                {
                    let ty = input.ty.clone();
                    let op = match op {
                        SimdOp::FloatAbs => SimdOp::WrappingAbs,
                        SimdOp::FloatNeg => SimdOp::WrappingNeg,
                        _ => SimdOp::IntSignum,
                    };
                    return ex(K::Simd(op, vec![input]), ty, span);
                }
                if !matches!(l.as_ref(), Type::CFloat(_)) {
                    self.error("HUE-T015", "expected floating SIMD lanes", span);
                    return error_expr(span);
                }
                let ty = input.ty.clone();
                let result = if op.is_float_class() {
                    Type::SimdMask(l.clone(), *n)
                } else {
                    ty.clone()
                };
                let mut values = vec![input];
                for arg in args.iter().skip(1) {
                    values.push(self.expression(arg, Some(&ty)));
                }
                return ex(K::Simd(op, values), result, span);
            }
            if matches!(last.as_str(), "to_le_bytes" | "to_be_bytes" | "to_ne_bytes" | "from_le_bytes" | "from_be_bytes" | "from_ne_bytes" | "to_le_byte_array" | "to_be_byte_array" | "to_ne_byte_array" | "from_le_byte_array" | "from_be_byte_array" | "from_ne_byte_array") {
                return self.simd_byte_call(last,args,expected,span);
            }
            if matches!(
                last.as_str(),
                "cast" | "cast_proven" | "to_int_proven" | "to_bits" | "from_bits"
            ) {
                return self.simd_cast_call(last, args, false, expected, span);
            }
            if matches!(
                last.as_str(),
                "rotate_lanes_left"
                    | "rotate_lanes_right"
                    | "rotate_elements_left"
                    | "rotate_elements_right"
                    | "shift_lanes_left"
                    | "shift_lanes_right"
                    | "shift_elements_left"
                    | "shift_elements_right"
            ) {
                return self.simd_rotate_call(last, args, false, span);
            }
            if matches!(
                last.as_str(),
                "swizzle"
                    | "swizzle_or"
                    | "shuffle"
                    | "shuffle_or"
                    | "reverse"
                    | "resize"
                    | "interleave"
                    | "deinterleave"
                    | "interleave_low"
                    | "interleave_high"
                    | "deinterleave_even"
                    | "deinterleave_odd"
            ) {
                return self.simd_permute_call(last, args, false, expected, span);
            }
            if matches!(
                last.as_str(),
                "extract"
                    | "extract_or"
                    | "replace"
                    | "replace_if_in_bounds"
                    | "set"
                    | "set_if_in_bounds"
            ) {
                return self.simd_lane_call(last, args, false, span);
            }
            if matches!(last.as_str(),
                "gather_refs" | "gather_refs_select" | "gather_ptrs_proven" | "gather_ptrs_select_proven"
                | "scatter_refs" | "scatter_refs_select" | "scatter_ptrs_proven" | "scatter_ptrs_select_proven"
                | "gather_ptr_vector_proven" | "gather_ptr_vector_select_proven"
                | "scatter_ptr_vector_proven" | "scatter_ptr_vector_select_proven"
                | "load_ptr_proven" | "store_ptr_proven" | "load_select_ptr_proven" | "store_select_ptr_proven")
            {
                let writing = last.starts_with("scatter") || last.starts_with("store");
                let contiguous=last.starts_with("load")||last.starts_with("store");
                let raw = contiguous || last.contains("ptrs") || last.contains("ptr_vector");
                let selected = last.contains("select");
                let base = usize::from(writing);
                let count = if selected {3} else {base+1};
                if args.len() != count {
                    self.error("HUE-T008",format!("Simd::{last} requires {count} arguments"),span);
                    return error_expr(span);
                }
                let source = writing.then(||self.expression(&args[0],None));
                // A fixed-array pointer already specifies both lane type and
                // count; no result annotation is necessary for a raw load.
                let inferred_base=(!writing && contiguous && expected.is_none()).then(||self.expression(&args[base],None));
                let inferred=inferred_base.as_ref().and_then(|pointer|match &pointer.ty{
                    Type::RawPtr{inner,..}=>match inner.as_ref(){
                        Type::Inline(item,n) if Type::simd_shape(item,*n)=>Some(Type::Simd(item.clone(),*n)),
                        _=>None,
                    },
                    _=>None,
                });
                let result = source.as_ref().map(|v|&v.ty).or(expected).or(inferred.as_ref());
                let Some(ty @ Type::Simd(lane,n)) = result else {
                    self.error("HUE-T015",format!("Simd::{last} requires a numeric vector type"),span);
                    return error_expr(span);
                };
                let output = ty.clone();
                let mask_ty = Type::SimdMask(lane.clone(), *n);
                let pointer = if raw {Type::RawPtr{mutable:writing,inner:lane.clone()}}
                    else {Type::Ptr{mutable:writing,inner:lane.clone()}};
                if !matches!(lane.as_ref(),Type::Int(_)|Type::CFloat(_)){
                    self.error("HUE-T015","pointer gather/scatter loads or stores numeric values",span);
                    return error_expr(span);
                }
                let array_ty = if contiguous{
                    Type::RawPtr{mutable:writing,inner:Box::new(Type::Inline(lane.clone(),*n))}
                }else if last.contains("ptr_vector"){Type::Simd(Box::new(pointer),*n)}
                    else{Type::Inline(Box::new(pointer),*n)};
                let mut inputs:Vec<_> = source.into_iter().collect();
                inputs.push(inferred_base.unwrap_or_else(||self.expression(&args[base],Some(&array_ty))));
                if selected {
                    inputs.push(self.expression(&args[base+1],Some(&mask_ty)));
                    if !writing { inputs.push(self.expression(&args[2],Some(&output))); }
                }
                let op = match (writing,selected) {
                    (false,false)=>SimdOp::GatherPointers,
                    (false,true)=>SimdOp::GatherPointersSelect,
                    (true,false)=>SimdOp::ScatterPointers,
                    (true,true)=>SimdOp::ScatterPointersSelect,
                };
                return ex(K::Simd(op,inputs),if writing {Type::Unit}else{output},span);
            }
            if matches!(
                last.as_str(),
                "gather_or"
                    | "gather_or_default"
                    | "gather_select"
                    | "gather_select_proven"
                    | "gather_proven"
            ) {
                let (count, op) = match last.as_str() {
                    "gather_or" => (3, SimdOp::GatherOr),
                    "gather_select" => (4, SimdOp::GatherSelect),
                    "gather_select_proven" => (4, SimdOp::GatherSelectProven),
                    "gather_proven" => (2, SimdOp::GatherProven),
                    _ => (2, SimdOp::GatherOrDefault),
                };
                if args.len() != count {
                    self.error(
                        "HUE-T008",
                        format!("Simd::{last} requires {count} arguments"),
                        span,
                    );
                    return error_expr(span);
                }
                let Some(result @ Type::Simd(lane, n)) = expected else {
                    self.error(
                        "HUE-T015",
                        format!("give Simd::{last} an expected vector type"),
                        span,
                    );
                    return error_expr(span);
                };
                let view = Type::Ptr {
                    mutable: false,
                    inner: Box::new(Type::Slice(lane.clone())),
                };
                let index_ty = Type::Simd(Box::new(Type::USIZE), *n);
                let mut inputs = vec![self.expression(&args[0], Some(&view))];
                if matches!(op, SimdOp::GatherSelect | SimdOp::GatherSelectProven) {
                    let mask = Type::SimdMask(lane.clone(), *n);
                    inputs.push(self.expression(&args[1], Some(&mask)));
                }
                let pos = usize::from(matches!(
                    op,
                    SimdOp::GatherSelect | SimdOp::GatherSelectProven
                )) + 1;
                inputs.push(self.expression(&args[pos], Some(&index_ty)));
                if matches!(
                    op,
                    SimdOp::GatherOr | SimdOp::GatherSelect | SimdOp::GatherSelectProven
                ) {
                    inputs.push(self.expression(args.last().unwrap(), Some(result)));
                }
                return ex(K::Simd(op, inputs), result.clone(), span);
            }
            if matches!(
                last.as_str(),
                "scatter" | "scatter_select" | "scatter_select_proven" | "scatter_proven"
            ) {
                let (count, op) = match last.as_str() {
                    "scatter_select" => (4, SimdOp::ScatterSelect),
                    "scatter_select_proven" => (4, SimdOp::ScatterSelectProven),
                    "scatter_proven" => (3, SimdOp::ScatterProven),
                    _ => (3, SimdOp::Scatter),
                };
                if args.len() != count {
                    self.error(
                        "HUE-T008",
                        format!("Simd::{last} requires {count} arguments"),
                        span,
                    );
                    return error_expr(span);
                }
                let vector = self.expression(&args[0], None);
                let Type::Simd(lane, n) = &vector.ty else {
                    self.error("HUE-T015", "SIMD scatter requires a vector", span);
                    return error_expr(span);
                };
                let view = Type::Ptr {
                    mutable: true,
                    inner: Box::new(Type::Slice(lane.clone())),
                };
                let index_ty = Type::Simd(Box::new(Type::USIZE), *n);
                let mask_ty = Type::SimdMask(lane.clone(), *n);
                let mut inputs = vec![vector, self.expression(&args[1], Some(&view))];
                if matches!(op, SimdOp::ScatterSelect | SimdOp::ScatterSelectProven) {
                    inputs.push(self.expression(&args[2], Some(&mask_ty)));
                }
                inputs.push(self.expression(args.last().unwrap(), Some(&index_ty)));
                return ex(K::Simd(op, inputs), Type::Unit, span);
            }
            if matches!(last.as_str(), "load_chunk_proven" | "store_chunk_proven" | "load_chunk_or" | "store_chunk_if_present") {
                let writing = matches!(last.as_str(), "store_chunk_proven" | "store_chunk_if_present");
                let fallback = last == "load_chunk_or";
                if args.len() != if writing || fallback { 3 } else { 2 } {
                    self.error("HUE-T008", format!("Simd::{last} requires a slice, chunk index and (for stores) source vector"), span);
                    return error_expr(span);
                }
                let vector = if writing { Some(self.expression(&args[0], None)) } else { None };
                let result = if let Some(v) = &vector { Some(&v.ty) } else { expected };
                let Some(ty @ Type::Simd(lane, _)) = result else {
                    self.error("HUE-T015", format!("Simd::{last} needs a vector type"), span);
                    return error_expr(span);
                };
                let result = ty.clone();
                let view = Type::Ptr { mutable: writing, inner: Box::new(Type::Slice(lane.clone())) };
                let base = self.expression(&args[usize::from(writing)], Some(&view));
                let index = self.expression(&args[usize::from(writing)+1], Some(&Type::USIZE));
                let mut inputs = vector.into_iter().collect::<Vec<_>>();
                inputs.extend([base, index]);
                if fallback { inputs.push(self.expression(&args[2], Some(&result))); }
                let op = match last.as_str() {
                    "load_chunk_or" => SimdOp::LoadChunkOr,
                    "store_chunk_if_present" => SimdOp::StoreChunkIfPresent,
                    "store_chunk_proven" => SimdOp::StoreChunkProven,
                    _ => SimdOp::LoadChunkProven,
                };
                return ex(K::Simd(op, inputs),
                    if writing { Type::Unit } else { result }, span);
            }
            if matches!(
                last.as_str(),
                "load_or"
                    | "load_or_default"
                    | "load_select"
                    | "load_select_or_default"
                    | "load_select_proven"
            ) {
                let count = match last.as_str() {
                    "load_or_default" => 1,
                    "load_or" | "load_select_or_default" => 2,
                    _ => 3,
                };
                if args.len() != count {
                    self.error(
                        "HUE-T008",
                        format!("Simd::{last} requires {count} arguments"),
                        span,
                    );
                    return error_expr(span);
                }
                let Some(result @ Type::Simd(lane, n)) = expected else {
                    self.error(
                        "HUE-T015",
                        format!("give Simd::{last} an expected vector type"),
                        span,
                    );
                    return error_expr(span);
                };
                let view = Type::Ptr {
                    mutable: false,
                    inner: Box::new(Type::Slice(lane.clone())),
                };
                let mut inputs = vec![self.expression(&args[0], Some(&view))];
                if matches!(lane.as_ref(),Type::RawPtr{..}) && matches!(last.as_str(),"load_or_default"|"load_select_or_default"){
                    self.error("HUE-T015","raw-pointer vectors require an explicit fallback",span);
                    return error_expr(span);
                }
                let op = match last.as_str() {
                    "load_or_default" => SimdOp::LoadOrDefault,
                    "load_or" => {
                        inputs.push(self.expression(&args[1], Some(result)));
                        SimdOp::LoadOr
                    }
                    _ => {
                        let mask = Type::SimdMask(lane.clone(), *n);
                        inputs.push(self.expression(&args[1], Some(&mask)));
                        if last == "load_select_or_default" {
                            let zero = ex(K::Int(0), lane.as_ref().clone(), span);
                            inputs.push(ex(
                                K::Simd(SimdOp::Splat, vec![zero]),
                                result.clone(),
                                span,
                            ));
                        } else {
                            inputs.push(self.expression(&args[2], Some(result)));
                        }
                        if last == "load_select_proven" {
                            SimdOp::LoadSelectProven
                        } else {
                            SimdOp::LoadSelect
                        }
                    }
                };
                return ex(K::Simd(op, inputs), result.clone(), span);
            }
            if matches!(last.as_str(), "store_select" | "store_select_proven") {
                let [source, destination, mask] = args else {
                    self.error(
                        "HUE-T008",
                        "Simd::store_select requires a vector, mutable slice and mask",
                        span,
                    );
                    return error_expr(span);
                };
                let vector = self.expression(source, None);
                let Type::Simd(lane, n) = &vector.ty else {
                    self.error("HUE-T015", "Simd::store_select requires a vector", span);
                    return error_expr(span);
                };
                let view = Type::Ptr {
                    mutable: true,
                    inner: Box::new(Type::Slice(lane.clone())),
                };
                let mask_ty = Type::SimdMask(lane.clone(), *n);
                let destination = self.expression(destination, Some(&view));
                let mask = self.expression(mask, Some(&mask_ty));
                return ex(
                    K::Simd(
                        if last == "store_select_proven" {
                            SimdOp::StoreSelectProven
                        } else {
                            SimdOp::StoreSelect
                        },
                        vec![vector, destination, mask],
                    ),
                    Type::Unit,
                    span,
                );
            }
            if matches!(
                last.as_str(),
                "as_slice" | "as_mut_slice" | "as_array" | "as_mut_array"
            ) {
                let [arg] = args else {
                    self.error(
                        "HUE-T008",
                        "SIMD borrowing requires one vector reference",
                        span,
                    );
                    return error_expr(span);
                };
                let input = self.expression(arg, None);
                let Type::Ptr { mutable, inner } = &input.ty else {
                    self.error(
                        "HUE-T015",
                        "SIMD slice requires a reference to an existing vector",
                        span,
                    );
                    return error_expr(span);
                };
                let Type::Simd(lane, n) = inner.as_ref() else {
                    self.error("HUE-T015", "SIMD slice requires a vector reference", span);
                    return error_expr(span);
                };
                let write = matches!(last.as_str(), "as_mut_slice" | "as_mut_array");
                if write && !*mutable {
                    self.error(
                        "HUE-T015",
                        "mutable SIMD slice requires a mutable vector reference",
                        span,
                    );
                    return error_expr(span);
                }
                let fixed = matches!(last.as_str(), "as_array" | "as_mut_array");
                let inner = if fixed {
                    Type::Inline(lane.clone(), *n)
                } else {
                    Type::Slice(lane.clone())
                };
                let result = Type::Ptr {
                    mutable: write,
                    inner: Box::new(inner),
                };
                return if fixed {
                    ex(K::Simd(SimdOp::BorrowArray, vec![input]), result, span)
                } else {
                    ex(K::Slice(Box::new(input)), result, span)
                };
            }
            if last == "from_slice" || last == "copy_to_slice" {
                if last == "from_slice" {
                    let [source] = args else {
                        self.error("HUE-T008", "Simd::from_slice requires one slice", span);
                        return error_expr(span);
                    };
                    let Some(result @ Type::Simd(lane, _)) = expected else {
                        self.error(
                            "HUE-T015",
                            "give Simd::from_slice an expected vector type",
                            span,
                        );
                        return error_expr(span);
                    };
                    let view = Type::Ptr {
                        mutable: false,
                        inner: Box::new(Type::Slice(lane.clone())),
                    };
                    let input = self.expression(source, Some(&view));
                    return ex(
                        K::Simd(SimdOp::FromSlice, vec![input]),
                        result.clone(),
                        span,
                    );
                }
                let [source, destination] = args else {
                    self.error(
                        "HUE-T008",
                        "Simd::copy_to_slice requires a vector and a mutable slice",
                        span,
                    );
                    return error_expr(span);
                };
                let vector = self.expression(source, None);
                let Type::Simd(lane, _) = &vector.ty else {
                    self.error("HUE-T015", "Simd::copy_to_slice requires a vector", span);
                    return error_expr(span);
                };
                let view = Type::Ptr {
                    mutable: true,
                    inner: Box::new(Type::Slice(lane.clone())),
                };
                let destination = self.expression(destination, Some(&view));
                return ex(
                    K::Simd(SimdOp::CopyToSlice, vec![vector, destination]),
                    Type::Unit,
                    span,
                );
            }
            if matches!(last.as_str(),"ptrs_from_slice_proven"|"ptrs_from_mut_slice_proven"|"ptrs_from_slice_select_proven"|"ptrs_from_mut_slice_select_proven"){
                let mutable=last.contains("mut_slice");
                let selected=last.contains("select");
                if args.len()!=if selected{4}else{2}{self.error("HUE-T008","indexed pointer construction expects a slice, indices and optional mask/fallback",span);return error_expr(span);}
                let Some(result @ Type::Simd(lane,n))=expected else{self.error("HUE-T015","give indexed pointer construction its expected raw-pointer vector type",span);return error_expr(span);};
                let Type::RawPtr{mutable:want,inner}=lane.as_ref() else{self.error("HUE-T015","expected thin raw-pointer lanes",span);return error_expr(span);};
                if *want!=mutable{self.error("HUE-T015","pointer mutability must match the slice permission",span);return error_expr(span);}
                let view=Type::Ptr{mutable,inner:Box::new(Type::Slice(inner.clone()))};
                let indices=Type::Simd(Box::new(Type::USIZE),*n);
                let mut values=vec![self.expression(&args[0],Some(&view)),self.expression(&args[1],Some(&indices))];
                if selected{
                    let mask=Type::SimdMask(Box::new(Type::Int(crate::ir::Int{signed:true,bits:64})),*n);
                    values.push(self.expression(&args[2],Some(&mask)));
                    values.push(self.expression(&args[3],Some(result)));
                }
                return ex(K::Simd(if selected{SimdOp::PtrsFromSliceSelect}else{SimdOp::PtrsFromSlice},values),result.clone(),span);
            }
            if matches!(last.as_str(),"ptr_cast"|"ptr_cast_const"|"ptr_cast_mut"){
                let [arg]=args else{self.error("HUE-T008","pointer vector cast requires one input",span);return error_expr(span);};
                let input=self.expression(arg,None);
                let Type::Simd(lane,n)=&input.ty else{self.error("HUE-T015","expected raw pointer SIMD",span);return error_expr(span);};
                let Type::RawPtr{inner,..}=lane.as_ref() else{self.error("HUE-T015","expected raw pointer SIMD",span);return error_expr(span);};
                let result=if last=="ptr_cast"{
                    let Some(ty @ Type::Simd(out,m))=expected else{self.error("HUE-T015","give raw pointer cast its expected pointer vector type",span);return error_expr(span);};
                    if n!=m||!matches!(out.as_ref(),Type::RawPtr{..}){self.error("HUE-T015","pointer casts preserve the lane count and pointer family",span);return error_expr(span);}
                    ty.clone()
                }else{Type::Simd(Box::new(Type::RawPtr{mutable:last=="ptr_cast_mut",inner:inner.clone()}),*n)};
                return ex(K::Simd(SimdOp::PtrCast,vec![input]),result,span);
            }
            if matches!(last.as_str(),"ptr_wrapping_add"|"ptr_wrapping_sub"|"ptr_wrapping_offset"|"ptr_wrapping_byte_add"|"ptr_wrapping_byte_sub"|"ptr_wrapping_byte_offset"|"ptr_with_addr_unproven"){
                let [base,offset]=args else{self.error("HUE-T008","pointer address operation requires two vectors",span);return error_expr(span);};
                let input=self.expression(base,None);
                let Type::Simd(lane,n)=&input.ty else{self.error("HUE-T015","expected raw pointer SIMD",span);return error_expr(span);};
                let Type::RawPtr{inner,..}=lane.as_ref() else{self.error("HUE-T015","expected raw pointer SIMD",span);return error_expr(span);};
                let signed=last.ends_with("offset");
                let byte=last.contains("byte");
                if !byte && last!="ptr_with_addr_unproven" && crate::layout::value(inner).is_none(){
                    self.error("HUE-T015","element offset requires a sized native pointee",span);return error_expr(span);
                }
                let result=input.ty.clone();
                let offsets=Type::Simd(Box::new(Type::Int(crate::ir::Int{signed,bits:64})),*n);
                let offset=self.expression(offset,Some(&offsets));
                let op=if last=="ptr_with_addr_unproven"{SimdOp::PtrWithAddrUnproven}else{SimdOp::PtrWrappingOffset{bytes:byte,subtract:last.ends_with("sub")}};
                return ex(K::Simd(op,vec![input,offset]),result,span);
            }
            if matches!(last.as_str(),"ptr_addr"|"ptr_from_addr_unproven"){
                let [arg]=args else{self.error("HUE-T008","pointer address conversion requires one vector",span);return error_expr(span);};
                let input=self.expression(arg,None);
                let Type::Simd(lane,n)=&input.ty else{self.error("HUE-T015","expected SIMD vector",span);return error_expr(span);};
                if last=="ptr_addr" && matches!(lane.as_ref(),Type::RawPtr{..}){
                    let ty=Type::Simd(Box::new(Type::USIZE),*n);
                    return ex(K::Simd(SimdOp::PtrAddr,vec![input]),ty,span);
                }
                if last=="ptr_from_addr_unproven" && lane.as_ref()==&Type::USIZE && let Some(result @ Type::Simd(target,m))=expected && *m==*n && matches!(target.as_ref(),Type::RawPtr{..}){
                    return ex(K::Simd(SimdOp::PtrFromAddrUnproven,vec![input]),result.clone(),span);
                }
                self.error("HUE-T015","address conversions preserve count and require raw-pointer or usize lanes",span);
                return error_expr(span);
            }
            if matches!(last.as_str(),"ptr_eq"|"ptr_ne"|"ptr_is_null"|"select_ptrs"){
                let select=last=="select_ptrs";
                let null=last=="ptr_is_null";
                if args.len()!=if select{3}else if null{1}else{2}{
                    self.error("HUE-T008","incorrect pointer vector operation argument count",span);
                    return error_expr(span);
                }
                let value=self.expression(&args[usize::from(select)],None);
                let Type::Simd(lane,n)=&value.ty else{self.error("HUE-T015","expected raw-pointer vector",span);return error_expr(span);};
                if !matches!(lane.as_ref(),Type::RawPtr{..}){
                    self.error("HUE-T015","expected raw-pointer vector",span);return error_expr(span);
                }
                let ty=value.ty.clone();
                let mask=Type::SimdMask(Box::new(Type::Int(crate::ir::Int{signed:true,bits:64})),*n);
                if select{
                    let m=self.expression(&args[0],Some(&mask));
                    let b=self.expression(&args[2],Some(&ty));
                    return ex(K::Simd(SimdOp::MaskSelect,vec![m,value,b]),ty,span);
                }
                if null{return ex(K::Simd(SimdOp::PtrIsNull,vec![value]),mask,span);}
                let rhs=self.expression(&args[1],Some(&ty));
                return ex(K::Simd(SimdOp::Compare(if last=="ptr_eq"{BinOp::Eq}else{BinOp::Ne}),vec![value,rhs]),mask,span);
            }
            if let Some(op) = match last.as_str() {
                "eq" | "simd_eq" => Some(BinOp::Eq),
                "ne" | "simd_ne" => Some(BinOp::Ne),
                "lt" | "simd_lt" => Some(BinOp::Lt),
                "le" | "simd_le" => Some(BinOp::Le),
                "gt" | "simd_gt" => Some(BinOp::Gt),
                "ge" | "simd_ge" => Some(BinOp::Ge),
                _ => None,
            } {
                let [a, b] = args else {
                    self.error("HUE-T008", "SIMD comparisons take two arguments", span);
                    return error_expr(span);
                };
                let hint = match expected {
                    Some(Type::SimdMask(lane, n)) => Some(Type::Simd(lane.clone(), *n)),
                    _ => None,
                };
                let lhs = self.expression(a, hint.as_ref());
                let Type::Simd(lane, n) = &lhs.ty else {
                    self.error("HUE-T015", "SIMD comparisons require vectors", span);
                    return error_expr(span);
                };
                if matches!(lane.as_ref(),Type::RawPtr{..}){
                    self.error("HUE-T015","raw-pointer vectors use ptr_eq/ptr_ne; ordered pointer comparisons are unsupported",span);
                    return error_expr(span);
                }
                let result = Type::SimdMask(lane.clone(), *n);
                let rhs = self.expression(b, Some(&lhs.ty));
                return ex(K::Simd(SimdOp::Compare(op), vec![lhs, rhs]), result, span);
            }
            if let Some(op) = match last.as_str() {
                "count_ones" | "count_ones_lanes" => Some(SimdOp::CountOnes),
                "count_zeros" | "count_zeros_lanes" => Some(SimdOp::CountZeros),
                "leading_zeros" | "leading_zeros_lanes" => Some(SimdOp::LeadingZeros),
                "trailing_zeros" | "trailing_zeros_lanes" => Some(SimdOp::TrailingZeros),
                "leading_ones" | "leading_ones_lanes" => Some(SimdOp::LeadingOnes),
                "trailing_ones" | "trailing_ones_lanes" => Some(SimdOp::TrailingOnes),
                "reverse_bits" => Some(SimdOp::ReverseBits),
                "swap_bytes" => Some(SimdOp::SwapBytes),
                "reduce_sum" | "wrapping_sum" => Some(SimdOp::ReduceSum),
                "reduce_product" | "wrapping_product" => Some(SimdOp::ReduceProduct),
                "reduce_min" => Some(SimdOp::ReduceMin),
                "reduce_max" => Some(SimdOp::ReduceMax),
                "reduce_and" => Some(SimdOp::ReduceAnd),
                "reduce_or" => Some(SimdOp::ReduceOr),
                "reduce_xor" => Some(SimdOp::ReduceXor),
                _ => None,
            } {
                let [arg] = args else {
                    self.error(
                        "HUE-T008",
                        "integer vector transform or reduction requires one input",
                        span,
                    );
                    return error_expr(span);
                };
                let input = self.expression(arg, None);
                let Type::Simd(lane, n) = &input.ty else {
                    self.error("HUE-T015", "expected integer SIMD vector", span);
                    return error_expr(span);
                };
                if matches!(lane.as_ref(), Type::CFloat(_))
                    && matches!(
                        last.as_str(),
                        "reduce_sum" | "reduce_product" | "reduce_min" | "reduce_max"
                    )
                {
                    let op = match last.as_str() {
                        "reduce_sum" => SimdOp::FloatReduceSum,
                        "reduce_product" => SimdOp::FloatReduceProduct,
                        "reduce_min" => SimdOp::FloatReduceMin,
                        _ => SimdOp::FloatReduceMax,
                    };
                    let ty = lane.as_ref().clone();
                    return ex(K::Simd(op, vec![input]), ty, span);
                }
                if !matches!(lane.as_ref(), Type::Int(_)) {
                    self.error("HUE-T015", "expected integer SIMD lane type", span);
                    return error_expr(span);
                }
                let ty = if op.is_bit_count() {
                    let Type::Int(i) = lane.as_ref() else {
                        unreachable!()
                    };
                    let same = Type::Simd(
                        Box::new(Type::Int(crate::ir::Int {
                            signed: false,
                            bits: i.bits,
                        })),
                        *n,
                    );
                    if last.ends_with("_lanes") || expected == Some(&same) {
                        same
                    } else {
                        Type::Simd(
                            Box::new(Type::Int(crate::ir::Int {
                                signed: false,
                                bits: 32,
                            })),
                            *n,
                        )
                    }
                } else if op.is_reduce_integer() {
                    lane.as_ref().clone()
                } else {
                    input.ty.clone()
                };
                return ex(K::Simd(op, vec![input]), ty, span);
            }
            if let Some((op, arity)) = match last.as_str() {
                "add" | "add_proven" => Some((SimdOp::ProvenAdd, 2)),
                "sub" | "sub_proven" => Some((SimdOp::ProvenSub, 2)),
                "mul" | "mul_proven" => Some((SimdOp::ProvenMul, 2)),
                "div" | "div_proven" => Some((SimdOp::ProvenDiv, 2)),
                "rem" | "rem_proven" => Some((SimdOp::ProvenRem, 2)),
                "div_or" => Some((SimdOp::DivOr, 3)),
                "rem_or" => Some((SimdOp::RemOr, 3)),
                "clamp" | "simd_clamp" => Some((SimdOp::IntClamp, 3)),
                "add_or" => Some((SimdOp::AddOr, 3)),
                "sub_or" => Some((SimdOp::SubOr, 3)),
                "mul_or" => Some((SimdOp::MulOr, 3)),
                "clamp_or" => Some((SimdOp::ClampOr, 4)),
                _ => None,
            } {
                if args.len() != arity {
                    self.error(
                        "HUE-T008",
                        format!("SIMD {last} requires {arity} arguments"),
                        span,
                    );
                    return error_expr(span);
                }
                let x = self.expression(&args[0], expected.filter(|t| matches!(t, Type::Simd(..))));
                if matches!(&x.ty,Type::Simd(l,_) if matches!(l.as_ref(),Type::CFloat(_)))
                    && matches!(op, SimdOp::IntClamp | SimdOp::ClampOr)
                {
                    let ty = x.ty.clone();
                    let mut values = vec![x];
                    for arg in &args[1..] {
                        values.push(self.expression(arg, Some(&ty)));
                    }
                    return ex(
                        K::Simd(
                            if op == SimdOp::IntClamp {
                                SimdOp::FloatClamp
                            } else {
                                SimdOp::FloatClampOr
                            },
                            values,
                        ),
                        ty,
                        span,
                    );
                }
                if !matches!(&x.ty,Type::Simd(l,_) if matches!(l.as_ref(),Type::Int(_))) {
                    self.error("HUE-T015", "expected integer SIMD vector", span);
                    return error_expr(span);
                }
                let ty = x.ty.clone();
                let mut values = vec![x];
                for arg in &args[1..] {
                    values.push(self.expression(arg, Some(&ty)));
                }
                return ex(K::Simd(op, values), ty, span);
            }
            if matches!(last.as_str(), "is_positive" | "is_negative") {
                let [arg] = args else {
                    self.error(
                        "HUE-T008",
                        "signed SIMD classification takes one vector",
                        span,
                    );
                    return error_expr(span);
                };
                let a = self.expression(arg, None);
                let Type::Simd(l, n) = &a.ty else {
                    self.error("HUE-T015", "expected signed integer SIMD", span);
                    return error_expr(span);
                };
                if !matches!(l.as_ref(),Type::Int(i) if i.signed) {
                    self.error("HUE-T015", "expected signed integer SIMD", span);
                    return error_expr(span);
                }
                let mask = Type::SimdMask(l.clone(), *n);
                let zero = ex(K::Int(0), l.as_ref().clone(), span);
                let splat = ex(K::Simd(SimdOp::Splat, vec![zero]), a.ty.clone(), span);
                return ex(
                    K::Simd(
                        SimdOp::Compare(if last == "is_positive" {
                            BinOp::Gt
                        } else {
                            BinOp::Lt
                        }),
                        vec![a, splat],
                    ),
                    mask,
                    span,
                );
            }
            if let Some((op, arity, signed_only)) = match last.as_str() {
                "bit_not" => Some((SimdOp::BitNot, 1, false)),
                "wrapping_neg" => Some((SimdOp::WrappingNeg, 1, false)),
                "wrapping_abs" => Some((SimdOp::WrappingAbs, 1, true)),
                "abs_diff" => Some((SimdOp::IntAbsDiff, 2, false)),
                "saturating_neg" => Some((SimdOp::SaturatingNeg, 1, true)),
                "saturating_abs" => Some((SimdOp::SaturatingAbs, 1, true)),
                "saturating_add" => Some((SimdOp::SaturatingAdd, 2, false)),
                "saturating_sub" => Some((SimdOp::SaturatingSub, 2, false)),
                "min" | "simd_min" => Some((SimdOp::IntMin, 2, false)),
                "max" | "simd_max" => Some((SimdOp::IntMax, 2, false)),
                "wrapping_shl" => Some((SimdOp::WrappingShl, 2, false)),
                "wrapping_shr" => Some((SimdOp::WrappingShr, 2, false)),
                "rotate_bits_left" => Some((SimdOp::BitRotateLeft, 2, false)),
                "rotate_bits_right" => Some((SimdOp::BitRotateRight, 2, false)),
                _ => None,
            } {
                if args.len() != arity {
                    self.error(
                        "HUE-T008",
                        format!("SIMD {last} takes {arity} arguments"),
                        span,
                    );
                    return error_expr(span);
                }
                let a = self.expression(
                    &args[0],
                    if op == SimdOp::IntAbsDiff {
                        None
                    } else {
                        expected.filter(|ty| matches!(ty, Type::Simd(..)))
                    },
                );
                if matches!(&a.ty,Type::Simd(lane,_) if matches!(lane.as_ref(),Type::CFloat(_)))
                    && matches!(op, SimdOp::IntMin | SimdOp::IntMax)
                {
                    let ty = a.ty.clone();
                    let b = self.expression(&args[1], Some(&ty));
                    return ex(
                        K::Simd(
                            if op == SimdOp::IntMin {
                                SimdOp::FloatMin
                            } else {
                                SimdOp::FloatMax
                            },
                            vec![a, b],
                        ),
                        ty,
                        span,
                    );
                }
                if !matches!(&a.ty,Type::Simd(lane,_) if matches!(lane.as_ref(),Type::Int(i) if !signed_only||i.signed))
                {
                    self.error("HUE-T015","integer SIMD operation requires matching numeric integer lanes (signed for abs/neg saturation)",span);
                    return error_expr(span);
                }
                let ty = a.ty.clone();
                let result = if op == SimdOp::IntAbsDiff {
                    let Type::Simd(l, n) = &ty else {
                        unreachable!()
                    };
                    let Type::Int(i) = l.as_ref() else {
                        unreachable!()
                    };
                    Type::Simd(
                        Box::new(Type::Int(crate::ir::Int {
                            signed: false,
                            bits: i.bits,
                        })),
                        *n,
                    )
                } else {
                    ty.clone()
                };
                let mut values = vec![a];
                if arity == 2 {
                    values.push(self.expression(&args[1], Some(&ty)));
                }
                return ex(K::Simd(op, values), result, span);
            }
            if let Some(op) = match last.as_str() {
                "wrapping_add" => Some(SimdOp::WrappingAdd),
                "wrapping_sub" => Some(SimdOp::WrappingSub),
                "wrapping_mul" => Some(SimdOp::WrappingMul),
                "bit_and" => Some(SimdOp::BitAnd),
                "bit_or" => Some(SimdOp::BitOr),
                "bit_xor" => Some(SimdOp::BitXor),
                _ => None,
            } {
                let [a, b] = args else {
                    self.error(
                        "HUE-T008",
                        "integer SIMD operations take two arguments",
                        span,
                    );
                    return error_expr(span);
                };
                let lhs = self.expression(a, expected.filter(|t| matches!(t, Type::Simd(..))));
                if !matches!(&lhs.ty, Type::Simd(lane, _) if matches!(&**lane, Type::Int(_))) {
                    self.error(
                        "HUE-T015",
                        "wrapping and bitwise SIMD operations require integer vectors",
                        span,
                    );
                    return error_expr(span);
                }
                let rhs = self.expression(b, Some(&lhs.ty));
                let result = lhs.ty.clone();
                return ex(K::Simd(op, vec![lhs, rhs]), result, span);
            }
            let [argument] = args else {
                self.error(
                    "HUE-T008",
                    "Simd conversion operations take exactly one argument",
                    span,
                );
                return error_expr(span);
            };
            let (op, value, result) = match last.as_str() {
                "from_array" => {
                    let input_hint = match expected {
                        Some(Type::Simd(lane, n)) => Some(Type::Inline(lane.clone(), *n)),
                        _ => None,
                    };
                    let value = self.expression(argument, input_hint.as_ref());
                    let Type::Inline(lane, n) = &value.ty else {
                        self.error("HUE-T015", "Simd::from_array requires a fixed array", span);
                        return error_expr(span);
                    };
                    if !Type::simd_shape(lane, *n) {
                        self.error("HUE-T015", "unsupported SIMD lane type or count", span);
                        return error_expr(span);
                    }
                    let result = Type::Simd(lane.clone(), *n);
                    (SimdOp::FromArray, value, result)
                }
                "to_array" => {
                    let value = self.expression(argument, None);
                    let Type::Simd(lane, n) = &value.ty else {
                        self.error("HUE-T015", "Simd::to_array requires a vector", span);
                        return error_expr(span);
                    };
                    let result = Type::Inline(lane.clone(), *n);
                    (SimdOp::ToArray, value, result)
                }
                "splat" => {
                    let Some(ty @ Type::Simd(lane, _)) = expected else {
                        self.error("HUE-T015", "give Simd::splat an expected vector type", span);
                        return error_expr(span);
                    };
                    (
                        SimdOp::Splat,
                        self.expression(argument, Some(lane)),
                        ty.clone(),
                    )
                }
                _ => {
                    self.error("HUE-T002", "unknown Simd operation", span);
                    return error_expr(span);
                }
            };
            return ex(K::Simd(op, vec![value]), result, span);
        }
        if let Some((last, family)) = path.split_last()
            && self.project.lookup_standard(module, family) == Some(StandardItem::SimdMask)
        {
            use crate::ir::SimdOp;
            self.type_refs.insert(
                family.to_vec(),
                TypeDependency::Standard(StandardItem::SimdMask),
            );
            self.check_call_marker(marker, AllocationEffect::Free, span, None);
            if last == "cast" {
                return self.simd_cast_call(last, args, true, expected, span);
            }
            if mask_order_arity(last).is_some() {
                return self.mask_order_call(last,args,span);
            }
            if matches!(
                last.as_str(),
                "rotate_lanes_left"
                    | "rotate_lanes_right"
                    | "rotate_elements_left"
                    | "rotate_elements_right"
                    | "shift_lanes_left"
                    | "shift_lanes_right"
                    | "shift_elements_left"
                    | "shift_elements_right"
            ) {
                return self.simd_rotate_call(last, args, true, span);
            }
            if matches!(
                last.as_str(),
                "swizzle"
                    | "swizzle_or"
                    | "shuffle"
                    | "shuffle_or"
                    | "reverse"
                    | "resize"
                    | "interleave"
                    | "deinterleave"
                    | "interleave_low"
                    | "interleave_high"
                    | "deinterleave_even"
                    | "deinterleave_odd"
            ) {
                return self.simd_permute_call(last, args, true, expected, span);
            }
            if matches!(
                last.as_str(),
                "test"
                    | "test_or"
                    | "replace"
                    | "replace_if_in_bounds"
                    | "set"
                    | "set_if_in_bounds"
            ) {
                return self.simd_lane_call(last, args, true, span);
            }
            if matches!(last.as_str(), "from_simd" | "from_nonzero") {
                let [arg] = args else {
                    self.error(
                        "HUE-T008",
                        "Mask conversion requires one integer vector",
                        span,
                    );
                    return error_expr(span);
                };
                let input = self.expression(arg, None);
                let Type::Simd(l, n) = &input.ty else {
                    self.error("HUE-T015", "expected integer SIMD", span);
                    return error_expr(span);
                };
                let Type::Int(i) = l.as_ref() else {
                    self.error("HUE-T015", "expected integer SIMD", span);
                    return error_expr(span);
                };
                if last == "from_simd" && !i.signed {
                    self.error(
                        "HUE-T015",
                        "canonical mask input must be a signed vector of -1 or 0",
                        span,
                    );
                    return error_expr(span);
                }
                let result = if let Some(Type::SimdMask(target, m)) = expected {
                    let width = match target.as_ref() {
                        Type::Int(j) => j.bits,
                        Type::CFloat(w) => *w,
                        _ => 0,
                    };
                    if *m != *n || width != i.bits {
                        self.error(
                            "HUE-T015",
                            "mask conversion preserves lane count and width",
                            span,
                        );
                        return error_expr(span);
                    }
                    expected.unwrap().clone()
                } else {
                    Type::SimdMask(l.clone(), *n)
                };
                return ex(
                    K::Simd(
                        if last == "from_simd" {
                            SimdOp::MaskFromSimd
                        } else {
                            SimdOp::MaskFromNonzero
                        },
                        vec![input],
                    ),
                    result,
                    span,
                );
            }
            if matches!(last.as_str(), "from_array" | "from_bitmask" | "splat") {
                let [arg] = args else {
                    self.error("HUE-T008", "mask constructors require one argument", span);
                    return error_expr(span);
                };
                let Some(result @ Type::SimdMask(_, n)) = expected else {
                    self.error(
                        "HUE-T015",
                        "give the mask constructor an expected Mask type",
                        span,
                    );
                    return error_expr(span);
                };
                let (op, hint) = match last.as_str() {
                    "from_array" => (
                        SimdOp::MaskFromArray,
                        Type::Inline(Box::new(Type::Bool), *n),
                    ),
                    "from_bitmask" => (SimdOp::MaskFromBitmask, Type::USIZE),
                    _ => (SimdOp::MaskSplat, Type::Bool),
                };
                let input = self.expression(arg, Some(&hint));
                return ex(K::Simd(op, vec![input]), result.clone(), span);
            }
            let Some((first, rest)) = args.split_first() else {
                self.error("HUE-T008", "mask operations require a mask argument", span);
                return error_expr(span);
            };
            let mask = self.expression(first, None);
            let Type::SimdMask(lane, n) = &mask.ty else {
                self.error(
                    "HUE-T015",
                    "mask operations require a comparison mask",
                    span,
                );
                return error_expr(span);
            };
            let ty = mask.ty.clone();
            let vector = Type::Simd(lane.clone(), *n);
            let count = *n;
            let mut values = vec![mask];
            let (op, result) = match (last.as_str(), rest) {
                ("any", []) => (SimdOp::MaskAny, Type::Bool),
                ("all", []) => (SimdOp::MaskAll, Type::Bool),
                ("to_array", []) => (
                    SimdOp::MaskToArray,
                    Type::Inline(Box::new(Type::Bool), count),
                ),
                ("len", []) => (SimdOp::LaneCount, Type::USIZE),
                ("to_bitmask", []) => (SimdOp::MaskToBitmask, Type::USIZE),
                ("to_simd", []) => {
                    let Type::SimdMask(l, n) = &ty else {
                        unreachable!()
                    };
                    let bits = match l.as_ref() {
                        Type::Int(i) => i.bits,
                        Type::CFloat(w) => *w,
                        _ => unreachable!(),
                    };
                    (
                        SimdOp::MaskToSimd,
                        Type::Simd(
                            Box::new(Type::Int(crate::ir::Int { signed: true, bits })),
                            *n,
                        ),
                    )
                }
                ("first_set", []) => (SimdOp::MaskFirstSet, Type::Option(Box::new(Type::USIZE))),
                ("last_set", []) => (SimdOp::MaskLastSet, Type::Option(Box::new(Type::USIZE))),
                ("bit_not", []) => (SimdOp::MaskNot, ty),
                ("bit_and" | "bit_or" | "bit_xor", [other]) => {
                    values.push(self.expression(other, Some(&ty)));
                    let op = match last.as_str() {
                        "bit_and" => SimdOp::MaskAnd,
                        "bit_or" => SimdOp::MaskOr,
                        _ => SimdOp::MaskXor,
                    };
                    (op, ty)
                }
                ("select", [a, b]) => {
                    values.push(self.expression(a, Some(&vector)));
                    values.push(self.expression(b, Some(&vector)));
                    (SimdOp::MaskSelect, vector)
                }
                ("select_mask", [a, b]) => {
                    values.push(self.expression(a, Some(&ty)));
                    values.push(self.expression(b, Some(&ty)));
                    (SimdOp::MaskSelect, ty)
                }
                _ => {
                    self.error(
                        "HUE-T008",
                        "unknown Mask operation or incorrect argument count",
                        span,
                    );
                    return error_expr(span);
                }
            };
            return ex(K::Simd(op, values), result, span);
        }
        if let Some((last, family)) = path.split_last()
            && last == "new"
            && matches!(self.project.lookup_standard(module, family), Some(StandardItem::HashMap | StandardItem::HashSet))
        {
            let set = self.project.lookup_standard(module, family) == Some(StandardItem::HashSet);
            return self.hash_map_new(family, args, marker, expected, span, set);
        }
        if let Some((last, family)) = path.split_last()
            && last == "new"
            && self.project.lookup_standard(module, family) == Some(StandardItem::SlotMap)
        {
            self.type_refs.insert(
                family.to_vec(),
                TypeDependency::Standard(StandardItem::SlotMap),
            );
            self.check_call_marker(marker, AllocationEffect::Free, span, None);
            if !args.is_empty() {
                self.error("HUE-T008", "SlotMap::new takes no arguments", span);
                return error_expr(span);
            }
            if let Some(ty @ Type::SlotMap(..)) = expected {
                return ex(K::Slots(SlotOp::New, Vec::new()), ty.clone(), span);
            }
            if expected == Some(&Type::Error) {
                return error_expr(span);
            }
            self.error(
                "HUE-T015",
                "give SlotMap::new a type such as SlotMap<i32; 256>",
                span,
            );
            return error_expr(span);
        }
        let id = match self
            .project
            .lookup_function(self.project.functions[self.id].module, path)
        {
            Ok(id) => id,
            Err(message) => {
                if let Some(Err(error)) = self.project.lookup_trait_method(module, path) {
                    self.errors
                        .push(self.project.trait_error(error, target.span));
                } else {
                    self.error("HUE-T002", message, target.span);
                }
                return error_expr(span);
            }
        };
        self.callees.insert(path.clone(), id);
        self.direct_call(id, args, marker, span)
    }

    fn raw_init(&mut self, args: &[ast::Expr], marker: AllocationEffect, span: Span) -> Expr {
        self.check_call_marker(marker, AllocationEffect::Free, span, None);
        let [pointer, value] = args else {
            self.error("HUE-T008", "init takes a raw pointer and a value", span);
            return error_expr(span);
        };
        let pointer = self.expression(pointer, None);
        let Some((inner, true)) = raw_target(&pointer.ty) else {
            if pointer.ty != Type::Error {
                self.error(
                    "HUE-T005",
                    "init requires a writable raw pointer to a sized object",
                    pointer.span,
                );
            }
            return error_expr(span);
        };
        if !inner.is_copy() {
            self.error(
                "HUE-T015",
                "init currently requires a Copy target",
                pointer.span,
            );
            return error_expr(span);
        }
        let value = self.expression(value, Some(inner));
        ex(
            K::RawInit {
                pointer: Box::new(pointer),
                value: Box::new(value),
            },
            Type::Unit,
            span,
        )
    }

    fn direct_call(
        &mut self,
        id: usize,
        args: &[ast::Expr],
        marker: AllocationEffect,
        span: Span,
    ) -> Expr {
        self.direct_call_with_first(id, None, args, marker, span)
    }

    fn bound_pair_call(&mut self,template:&BoundFunction,path:&[String],args:&[ast::Expr],marker:AllocationEffect,span:Span)->Expr {
        if self.proof_depth!=0 || self.project.functions[self.id].bound_instance.is_some(){
            self.error("HUE-T015","two-bound calls require a concrete ordinary runtime caller",span);return error_expr(span);
        }
        let Some(slot)=template.pair_input else{return error_expr(span);};
        let arity=template.function.params.len();
        if args.len()!=arity{self.error("HUE-T008",format!("expected {arity} argument(s)"),span);return error_expr(span);}
        let mut candidates=template.pair_instances.values().flatten().map(|&id|&self.signatures[id]).filter(|sig|sig.type_params==0&&sig.params.len()==arity);
        let Some(rep)=candidates.next() else{
            // This is a rejected provisional lowering, not executable code.
            // The final replay rechecks all arguments in normal authored order.
            let first=self.expression(&args[0],None);let second=self.expression(&args[slot],None);
            // No output-valid executable pair may exist, but the rejected
            // witnesses still provide the exact ambiguity/constraint error.
            if let Err(error)=bound_pair_target(self.project,self.signatures,self.id,template,&first.ty,&second.ty){
                self.errors.push(self.project.trait_error(error,span));return error_expr(span);
            }
            self.project.request_bound_pair(self.id,template,&first.ty,&second.ty);
            self.error("HUE-T015","no matching pair of visible trait implementations",span);return error_expr(span);
        };
        let hints=rep.params.iter().map(|p|p.ty.clone()).collect::<Vec<_>>();
        if candidates.any(|sig|sig.params.iter().enumerate().any(|(i,p)|i!=0&&i!=slot&&p.ty!=hints[i])){
            self.error("HUE-T015","two-bound non-witness signature depends on a selected input",span);return error_expr(span);
        }
        let mut values=Vec::with_capacity(arity);
        for (i,arg) in args.iter().enumerate(){let value=self.expression(arg,(i!=0&&i!=slot).then_some(&hints[i]));if value.ty==Type::Error{return error_expr(span);}values.push(value);}
        let first=values[0].ty.clone();let second=values[slot].ty.clone();
        let id=match bound_pair_target(self.project,self.signatures,self.id,template,&first,&second){
            Ok(Some(id))=>id,
            Ok(None)=>{self.project.request_bound_pair(self.id,template,&first,&second);self.error("HUE-T015",format!("no matching pair of visible trait implementations for {first} and {second}"),span);return error_expr(span);},
            Err(error)=>{self.errors.push(self.project.trait_error(error,span));return error_expr(span);}
        };
        let sig=&self.signatures[id];if sig.params.iter().zip(&values).any(|(p,v)|p.ty!=v.ty){self.error("HUE-T004","two-bound argument does not match the selected concrete signature",span);return error_expr(span);}
        let a=self.project.functions[id].bound_instance.as_ref().expect("pair");let b=a.secondary.as_ref().expect("second witness");
        self.scoped_callees.push((CallPath::BoundPair{path:path.to_vec(),first:Box::new(first),second:Box::new(second),first_impl:a.implementation,second_impl:b.implementation},id));
        self.check_call_marker(marker,sig.allocation,span,Some(sig.declaration));
        ex(K::Call(id,values,sig.allocation,Vec::new()),sig.ret.clone(),span)
    }

    fn direct_call_with_first(
        &mut self,
        id: usize,
        first: Option<Expr>,
        args: &[ast::Expr],
        marker: AllocationEffect,
        span: Span,
    ) -> Expr {
        if self.proof_depth != 0 {
            self.error(
                "HUE-T012",
                "a proof expression cannot execute a runtime method; use a pure specification",
                span,
            );
            return error_expr(span);
        }
        // Unlike the older raw HueSL adapter, this entry consumes a
        // compiler-authenticated typed artifact with a scalar layout tag.
        // It is not an API for re-labelling an arbitrary user byte slice.
        let entry=&self.project.functions[id];
        if entry.function.name=="prepare_bytes"&&self.project.is_std_module(entry.module)
            &&matches!(self.project.qualified_module(entry.module).as_str(),"std::gpu::metal"|"std::gpu::vulkan"|"std::gpu::resident")
            &&(first.is_some()||!args.first().is_some_and(|arg|matches!(arg.kind,E::GpuKernelArtifact{resident,..}
                if resident==(self.project.qualified_module(entry.module)=="std::gpu::resident")))) {
            self.error("HUE-R014","Typed GPU artifact preparation is only available through #gpu::prepare_fn or #gpu::resident::prepare_fn / prepare_packed8_fn / prepare_f16_bits_fn / prepare_wide128_fn",span);
            return error_expr(span);
        }
        let signature = &self.signatures[id];
        let offset = usize::from(first.is_some());
        let arg_count = offset + args.len();
        let marker = if signature.generated_thread_copy {
            signature.allocation
        } else { marker };
        self.check_call_marker(
            marker,
            signature.allocation,
            span,
            Some(
                self.project.functions[id]
                    .trait_contract
                    .unwrap_or(signature.declaration),
            ),
        );
        if signature.params.len() != arg_count {
            self.error(
                "HUE-T008",
                format!(
                    "expected {} argument(s), found {}",
                    signature.params.len(),
                    arg_count
                ),
                span,
            );
        }
        if signature.type_params != 0 {
            if signature.params.len() != arg_count {
                return error_expr(span);
            }
            return self.generic_call(id, first, args, span, None);
        }
        let mut lowered = Vec::with_capacity(arg_count);
        if let Some(first) = first {
            lowered.push(match signature.params.first() {
                Some(param) => self.coerce(first, &param.ty),
                None => first,
            });
        }
        lowered.extend(args.iter().enumerate().map(|(i, arg)| {
            let i = i + offset;
            let expected = signature.params.get(i).map(|p| &p.ty);
            if let Some(ForeignSignature {
                trust: Some(ForeignTrust::Read { pointer, .. }),
                ..
            }) = signature.foreign
                && pointer == i
                && let Some(Type::RawPtr { inner, .. }) = expected
            {
                let view = Type::Ptr {
                    mutable: false,
                    inner: Box::new(Type::Slice(inner.clone())),
                };
                self.expression(arg, Some(&view))
            } else if let Some(ForeignSignature {
                trust: Some(ForeignTrust::CStr { pointer, .. }),
                ..
            }) = signature.foreign
                && pointer == i
            {
                self.expression(
                    arg,
                    Some(&Type::Ptr {
                        mutable: false,
                        inner: Box::new(Type::CStr),
                    }),
                )
            } else {
                self.expression(arg, expected)
            }
        }));
        ex(
            K::Call(id, lowered, signature.allocation, Vec::new()),
            signature.ret.clone(),
            span,
        )
    }

    fn generic_call(
        &mut self,
        id: usize,
        first: Option<Expr>,
        args: &[ast::Expr],
        span: Span,
        explicit: Option<Vec<Type>>,
    ) -> Expr {
        let signature = &self.signatures[id];
        let mut types:Vec<Option<Type>> = explicit.map(|types|types.into_iter().map(Some).collect()).unwrap_or_default();
        // A qualified record fixes its implementing parameters. Any
        // independent method parameters follow that prefix and infer from
        // actual runtime argument types, like ordinary generic calls.
        if types.len()>signature.type_params{
            self.error("HUE-T015","too many explicit type parameters",span);
            return error_expr(span);
        }
        types.resize(signature.type_params,None);
        let arguments = first.into_iter().map(Ok).chain(args.iter().map(Err));
        let mut lowered = Vec::with_capacity(signature.params.len());
        for (argument, param) in arguments.zip(&signature.params) {
            let value = match argument {
                Ok(value) => value,
                Err(argument) => {
                    let hint = generics::substitute(&param.ty, &|index| types[index].clone());
                    self.expression(argument, hint.as_ref())
                }
            };
            if value.ty == Type::Error {
                return error_expr(span);
            }
            if !generics::infer_parameter(&param.ty, &value.ty, &mut types) {
                self.error(
                    "HUE-T015",
                    format!("cannot infer a matching Copy type from {} for parameter '{}'; type arguments must contain no pointers or ownership", value.ty, param.name),
                    value.span,
                );
                return error_expr(span);
            }
            let Some(ty) = generics::substitute(&param.ty, &|index| types[index].clone()) else {
                self.error(
                    "HUE-T015",
                    "cannot infer type parameters from this argument",
                    value.span,
                );
                return error_expr(span);
            };
            lowered.push(self.coerce(value, &ty));
        }
        let Some(types) = types.into_iter().collect::<Option<Vec<_>>>() else {
            self.error(
                "HUE-T015",
                "cannot infer all type arguments from the call",
                span,
            );
            return error_expr(span);
        };
        let result = generics::substitute(&signature.ret, &|index| types.get(index).cloned())
            .expect("checked type arguments");
        let allocation = signature.allocation;
        if let Some(instances) = self.specializations
            && instances.borrow().templates.contains(&id)
        {
            if !types
                .iter()
                .all(|ty| generics::substitute(ty, &|_| None).is_some())
            {
                self.error("HUE-C002", "a staged generic call needs concrete type arguments; a generic caller can itself use a staged branch", span);
                return error_expr(span);
            }
            self.used_staged_specialization = true;
            let target = instances.borrow_mut().request(id, types, span);
            return match target {
                Some(target) => ex(
                    K::Call(target, lowered, allocation, Vec::new()),
                    result,
                    span,
                ),
                None => {
                    self.error(
                        "HUE-C002",
                        "staged generic specialization exceeds the project instance limit",
                        span,
                    );
                    error_expr(span)
                }
            };
        }
        ex(K::Call(id, lowered, allocation, types), result, span)
    }

    fn indirect_call(
        &mut self,
        target: &ast::Expr,
        args: &[ast::Expr],
        marker: AllocationEffect,
        span: Span,
    ) -> Expr {
        let target = self.expression(target, None);
        let Type::Function {
            params,
            ret,
            allocation,
        } = &target.ty
        else {
            if target.ty != Type::Error {
                self.error(
                    "HUE-T002",
                    "indirect calls need a function value",
                    target.span,
                );
            }
            return error_expr(span);
        };
        let allocation = *allocation;
        self.check_call_marker(marker, allocation, span, None);
        if params.len() != args.len() {
            self.error(
                "HUE-T008",
                format!(
                    "expected {} argument(s), found {}",
                    params.len(),
                    args.len()
                ),
                span,
            );
        }
        let args = args
            .iter()
            .enumerate()
            .map(|(index, arg)| self.expression(arg, params.get(index)))
            .collect();
        let result = ret.as_ref().clone();
        ex(
            K::CallIndirect(Box::new(target), args, allocation),
            result,
            span,
        )
    }

    fn simd_byte_call(&mut self,name:&str,args:&[ast::Expr],expected:Option<&Type>,span:Span)->Expr {
        use crate::ir::{SimdOp,SimdByteOrder,Int};
        let [arg]=args else {self.error("HUE-T008","SIMD byte conversion requires one operand",span);return error_expr(span);};
        let input=self.expression(arg,None);
        let encode=name.starts_with("to_");
        let arrays=name.ends_with("_byte_array");
        let (lane,n)=match &input.ty {
            Type::Simd(lane,n) if encode||!arrays=>(lane,n),
            Type::Inline(lane,n) if !encode&&arrays=>(lane,n),
            _=>{self.error("HUE-T015","SIMD byte conversion needs the specified numeric vector or byte array",span);return error_expr(span);}
        };
        let numeric=|t:&Type|matches!(t,Type::Int(_)|Type::CFloat(32|64));
        let byte=Type::Int(Int{signed:false,bits:8});
        let order=if name.contains("_le_"){SimdByteOrder::Little}else if name.contains("_be_"){SimdByteOrder::Big}else{SimdByteOrder::Native};
        let output=if encode {
            if !numeric(lane){self.error("HUE-T015","byte conversion needs numeric lanes",span);return error_expr(span);}
            let Some(m)=Type::simd_bytes(lane,*n) else{return error_expr(span);};
            if arrays {Type::Inline(Box::new(byte),m)}else{
                if !(1..=64).contains(&m){self.error("HUE-T015","byte-vector payload exceeds 64 lanes; use to_*_byte_array",span);return error_expr(span);}
                Type::Simd(Box::new(byte),m)
            }
        }else{
            let Some(Type::Simd(to,m))=expected else{self.error("HUE-T015","give from_bytes an expected numeric SIMD type",span);return error_expr(span);};
            if lane.as_ref()!=&byte || !numeric(to) || Type::simd_bytes(to,*m)!=Some(*n){self.error("HUE-T015","byte vector and expected numeric vector must have equal payload size",span);return error_expr(span);}
            expected.unwrap().clone()
        };
        ex(K::Simd(SimdOp::ByteReshape{encode,order},vec![input]),output,span)
    }

    fn simd_cast_call(
        &mut self,
        name: &str,
        args: &[ast::Expr],
        mask: bool,
        expected: Option<&Type>,
        span: Span,
    ) -> Expr {
        use crate::ir::SimdOp;
        let [arg] = args else {
            self.error("HUE-T008", "SIMD cast requires one operand", span);
            return error_expr(span);
        };
        let input = self.expression(arg, None);
        let (lane, n) = match &input.ty {
            Type::Simd(l, n) if !mask => (l.clone(), *n),
            Type::SimdMask(l, n) if mask => (l.clone(), *n),
            _ => {
                self.error(
                    "HUE-T015",
                    "cast requires the correct SIMD vector or mask",
                    span,
                );
                return error_expr(span);
            }
        };
        let (op, result) = match name {
            "to_bits" => {
                let Type::CFloat(bits) = lane.as_ref() else {
                    self.error("HUE-T015", "to_bits requires floating SIMD lanes", span);
                    return error_expr(span);
                };
                (
                    SimdOp::ToBits,
                    Type::Simd(
                        Box::new(Type::Int(crate::ir::Int {
                            signed: false,
                            bits: *bits,
                        })),
                        n,
                    ),
                )
            }
            "from_bits" => {
                let Type::Int(int) = lane.as_ref() else {
                    self.error(
                        "HUE-T015",
                        "from_bits requires unsigned u32 or u64 lanes",
                        span,
                    );
                    return error_expr(span);
                };
                if int.signed || !matches!(int.bits, 32 | 64) {
                    self.error(
                        "HUE-T015",
                        "from_bits requires unsigned u32 or u64 lanes",
                        span,
                    );
                    return error_expr(span);
                }
                (
                    SimdOp::FromBits,
                    Type::Simd(Box::new(Type::CFloat(int.bits)), n),
                )
            }
            _ => {
                let Some(ty) = expected else {
                    self.error("HUE-T015", "give SIMD cast its expected output type", span);
                    return error_expr(span);
                };
                let target = match ty {
                    Type::Simd(l, m) if !mask && *m == n => l,
                    Type::SimdMask(l, m) if mask && *m == n => l,
                    _ => {
                        self.error(
                            "HUE-T015",
                            "SIMD casts preserve the lane count and vector/mask family",
                            span,
                        );
                        return error_expr(span);
                    }
                };
                if !mask && (!matches!(lane.as_ref(),Type::Int(_)|Type::CFloat(_)) || !matches!(target.as_ref(),Type::Int(_)|Type::CFloat(_))){
                    self.error("HUE-T015","numeric vector casts cannot convert raw pointers",span);
                    return error_expr(span);
                }
                if name == "to_int_proven"
                    && (!matches!(lane.as_ref(), Type::CFloat(_))
                        || !matches!(target.as_ref(), Type::Int(_)))
                {
                    self.error(
                        "HUE-T015",
                        "to_int_proven requires float input and integer output",
                        span,
                    );
                    return error_expr(span);
                }
                if name == "cast_proven"
                    && (!matches!(lane.as_ref(), Type::Int(_))
                        || !matches!(target.as_ref(), Type::Int(_)))
                {
                    self.error("HUE-T015", "cast_proven requires integer lane types", span);
                    return error_expr(span);
                }
                (
                    if mask {
                        SimdOp::MaskCast
                    } else if name == "to_int_proven" {
                        SimdOp::FloatToIntProven
                    } else if name == "cast_proven" {
                        SimdOp::ProvenCast
                    } else {
                        SimdOp::NumericCast
                    },
                    ty.clone(),
                )
            }
        };
        ex(K::Simd(op, vec![input]), result, span)
    }

    fn simd_rotate_call(&mut self, name: &str, args: &[ast::Expr], mask: bool, span: Span) -> Expr {
        use crate::ir::SimdOp;
        let shift = name.starts_with("shift");
        let left = name.ends_with("left");
        let count = if shift { 3 } else { 2 };
        if args.len() != count {
            self.error(
                "HUE-T008",
                format!("SIMD {name} requires {count} arguments"),
                span,
            );
            return error_expr(span);
        }
        let input = self.expression(&args[0], None);
        let (lane, n) = match &input.ty {
            Type::Simd(l, n) if !mask => (l.as_ref().clone(), *n),
            Type::SimdMask(_, n) if mask => (Type::Bool, *n),
            _ => {
                self.error("HUE-T015", "invalid SIMD rotation or shift input", span);
                return error_expr(span);
            }
        };
        let result = input.ty.clone();
        let amount = self.expression(&args[1], Some(&Type::USIZE));
        let fill = if shift {
            Some(self.expression(&args[2], Some(&lane)))
        } else {
            None
        };
        // Literal counts reuse the checked or proved static shuffle lowering.
        if let K::Int(k) = amount.kind {
            let k = if shift {
                k.min(n as u128) as usize
            } else {
                (k % n as u128) as usize
            };
            let indices = (0..n)
                .map(|i| {
                    if shift {
                        if left {
                            if i + k < n { i + k } else { n }
                        } else {
                            if i >= k { i - k } else { n }
                        }
                    } else if left {
                        (i + k) % n
                    } else {
                        (i + n - k) % n
                    }
                })
                .map(|i| ex(K::Int(i as u128), Type::USIZE, span))
                .collect();
            let array = ex(
                K::Array(indices),
                Type::Inline(Box::new(Type::USIZE), n),
                span,
            );
            let idx = ex(
                K::Simd(SimdOp::FromArray, vec![array]),
                Type::Simd(Box::new(Type::USIZE), n),
                span,
            );
            let mut values = vec![input, idx];
            let op = if let Some(fill) = fill {
                values.push(ex(
                    K::Simd(
                        if mask {
                            SimdOp::MaskSplat
                        } else {
                            SimdOp::Splat
                        },
                        vec![fill],
                    ),
                    result.clone(),
                    span,
                ));
                SimdOp::SwizzleOr
            } else {
                SimdOp::Swizzle
            };
            return ex(K::Simd(op, values), result, span);
        }
        let mut values = vec![input, amount];
        if let Some(fill) = fill {
            values.push(fill);
        }
        let op = match (shift, left) {
            (false, true) => SimdOp::RotateLanesLeft,
            (false, false) => SimdOp::RotateLanesRight,
            (true, true) => SimdOp::ShiftLanesLeft,
            (true, false) => SimdOp::ShiftLanesRight,
        };
        ex(K::Simd(op, values), result, span)
    }

    #[inline(never)]
    fn mask_order_call(&mut self, name:&str, args:&[ast::Expr], span:Span)->Expr {
        use crate::ir::SimdOp;
        let Some(arity)=mask_order_arity(name) else {return error_expr(span);};
        if args.len()!=arity{
            self.error("HUE-T008",format!("Mask::{name} requires {arity} arguments"),span);
            return error_expr(span);
        }
        let lhs=self.expression(&args[0],None);
        let ty=lhs.ty.clone();
        if !matches!(ty,Type::SimdMask(..)){
            self.error("HUE-T015","mask ordering requires matching masks",span);
            return error_expr(span);
        }
        let mut values=vec![lhs];
        for a in &args[1..]{ values.push(self.expression(a,Some(&ty))); }
        let canonical=name.trim_start_matches("simd_");
        let not=|v|ex(K::Simd(SimdOp::MaskNot,vec![v]),ty.clone(),span);
        let binary=|op,a,b|ex(K::Simd(op,vec![a,b]),ty.clone(),span);
        let op=match canonical{
            "min"=>SimdOp::MaskAnd,
            "max"=>SimdOp::MaskOr,
            "clamp"=>SimdOp::MaskClamp,
            "clamp_or"=>SimdOp::MaskClampOr,
            _=>{
                let mut inputs=values.into_iter();
                let a=inputs.next().unwrap(); let b=inputs.next().unwrap();
                // Retain left-to-right argument evaluation by nesting each operand once.
                return match canonical{
                    "eq"=>not(binary(SimdOp::MaskXor,a,b)),
                    "ne"=>binary(SimdOp::MaskXor,a,b),
                    "lt"=>binary(SimdOp::MaskAnd,not(a),b),
                    "le"=>binary(SimdOp::MaskOr,not(a),b),
                    "gt"=>binary(SimdOp::MaskAnd,a,not(b)),
                    "ge"=>binary(SimdOp::MaskOr,a,not(b)),
                    _=>unreachable!(),
                };
            }
        };
        ex(K::Simd(op,values),ty,span)
    }

    fn simd_ergonomic_call(
        &mut self,
        last: &str,
        args: &[ast::Expr],
        expected: Option<&Type>,
        span: Span,
    ) -> Expr {
        use crate::ir::SimdOp;
        if last == "len" {
            let [arg] = args else {
                self.error("HUE-T008", "Simd::len requires one vector", span);
                return error_expr(span);
            };
            let input = self.expression(arg, None);
            if !matches!(input.ty, Type::Simd(..)) {
                self.error("HUE-T015", "expected SIMD vector", span);
                return error_expr(span);
            }
            return ex(K::Simd(SimdOp::LaneCount, vec![input]), Type::USIZE, span);
        }
        if last == "extract_range" {
            let [value, start] = args else {
                self.error(
                    "HUE-T008",
                    "extract_range requires a vector and starting lane",
                    span,
                );
                return error_expr(span);
            };
            let value = self.expression(value, None);
            let Type::Simd(l, n) = &value.ty else {
                self.error("HUE-T015", "expected SIMD vector", span);
                return error_expr(span);
            };
            let Some(result @ Type::Simd(out, m)) = expected else {
                self.error(
                    "HUE-T015",
                    "give extract_range its expected result vector",
                    span,
                );
                return error_expr(span);
            };
            if out != l || m > n {
                self.error(
                    "HUE-T015",
                    "extract_range preserves lane type and cannot increase lane count",
                    span,
                );
                return error_expr(span);
            }
            let start = self.expression(start, Some(&Type::USIZE));
            if let K::Int(i) = start.kind
                && i <= (*n - *m) as u128
            {
                let indices = (0..*m)
                    .map(|j| ex(K::Int(i + j as u128), Type::USIZE, span))
                    .collect();
                let array = ex(
                    K::Array(indices),
                    Type::Inline(Box::new(Type::USIZE), *m),
                    span,
                );
                let indices = ex(
                    K::Simd(SimdOp::FromArray, vec![array]),
                    Type::Simd(Box::new(Type::USIZE), *m),
                    span,
                );
                return ex(
                    K::Simd(SimdOp::Swizzle, vec![value, indices]),
                    result.clone(),
                    span,
                );
            }
            return ex(
                K::Simd(SimdOp::ExtractRange, vec![value, start]),
                result.clone(),
                span,
            );
        }
        if last == "swizzle_dyn" {
            let [value, index] = args else {
                self.error(
                    "HUE-T008",
                    "swizzle_dyn requires a byte vector and index vector",
                    span,
                );
                return error_expr(span);
            };
            let value = self.expression(value, None);
            let Type::Simd(l, n) = &value.ty else {
                self.error("HUE-T015", "expected byte SIMD vector", span);
                return error_expr(span);
            };
            if !matches!(l.as_ref(),Type::Int(i) if !i.signed&&i.bits==8) {
                self.error("HUE-T015", "swizzle_dyn requires u8 lanes", span);
                return error_expr(span);
            }
            let ty = value.ty.clone();
            let index = self.expression(index, Some(&ty));
            let index = ex(
                K::Simd(SimdOp::NumericCast, vec![index]),
                Type::Simd(Box::new(Type::USIZE), *n),
                span,
            );
            let zero = ex(K::Int(0), l.as_ref().clone(), span);
            let fallback = ex(K::Simd(SimdOp::Splat, vec![zero]), ty.clone(), span);
            return ex(
                K::Simd(SimdOp::SwizzleOr, vec![value, index, fallback]),
                ty,
                span,
            );
        }
        unreachable!("validated SIMD convenience operation")
    }

    fn simd_permute_call(
        &mut self,
        name: &str,
        args: &[ast::Expr],
        mask: bool,
        expected: Option<&Type>,
        span: Span,
    ) -> Expr {
        use crate::ir::SimdOp;
        if matches!(name, "interleave" | "deinterleave") {
            let [a, b] = args else {
                self.error(
                    "HUE-T008",
                    "paired SIMD permutation requires two inputs",
                    span,
                );
                return error_expr(span);
            };
            let a = self.expression(a, None);
            if !matches!(
                (&a.ty, mask),
                (Type::Simd(..), false) | (Type::SimdMask(..), true)
            ) {
                self.error("HUE-T015", "expected matching vector or mask", span);
                return error_expr(span);
            }
            let ty = a.ty.clone();
            let b = self.expression(b, Some(&ty));
            let result = Type::Inline(Box::new(ty), 2);
            return ex(
                K::Simd(
                    if name == "interleave" {
                        SimdOp::InterleavePair
                    } else {
                        SimdOp::DeinterleavePair
                    },
                    vec![a, b],
                ),
                result,
                span,
            );
        }

        if matches!(
            name,
            "reverse"
                | "resize"
                | "interleave_low"
                | "interleave_high"
                | "deinterleave_even"
                | "deinterleave_odd"
        ) {
            let count = if name == "reverse" { 1 } else { 2 };
            if args.len() != count {
                self.error(
                    "HUE-T008",
                    format!("SIMD {name} requires {count} arguments"),
                    span,
                );
                return error_expr(span);
            }
            let input = self.expression(&args[0], None);
            let (lane, n) = match &input.ty {
                Type::Simd(l, n) if !mask => (l.clone(), *n),
                Type::SimdMask(l, n) if mask => (l.clone(), *n),
                _ => {
                    self.error("HUE-T015", "invalid SIMD permutation input", span);
                    return error_expr(span);
                }
            };
            let mut result = input.ty.clone();
            let mut values = vec![input];
            let mut fallback = None;
            let indexes: Vec<usize> = match name {
                "reverse" => (0..n).rev().collect(),
                "resize" => {
                    let Some(ty) = expected else {
                        self.error(
                            "HUE-T015",
                            "give SIMD resize its expected vector or mask type",
                            span,
                        );
                        return error_expr(span);
                    };
                    let m = match ty {
                        Type::Simd(l, m) if !mask && *l == lane => *m,
                        Type::SimdMask(l, m) if mask && *l == lane => *m,
                        _ => {
                            self.error("HUE-T015", "resize preserves the input lane type", span);
                            return error_expr(span);
                        }
                    };
                    result = ty.clone();
                    let fill_ty = if mask {
                        Type::Bool
                    } else {
                        lane.as_ref().clone()
                    };
                    let fill = self.expression(&args[1], Some(&fill_ty));
                    fallback = Some(ex(
                        K::Simd(
                            if mask {
                                SimdOp::MaskSplat
                            } else {
                                SimdOp::Splat
                            },
                            vec![fill],
                        ),
                        result.clone(),
                        span,
                    ));
                    (0..m).collect()
                }
                "interleave_low" | "interleave_high" => {
                    values.push(self.expression(&args[1], Some(&values[0].ty)));
                    let offset = if name == "interleave_high" { n } else { 0 };
                    (offset..offset + n)
                        .map(|i| i / 2 + if i % 2 == 1 { n } else { 0 })
                        .collect()
                }
                _ => {
                    values.push(self.expression(&args[1], Some(&values[0].ty)));
                    let offset = usize::from(name == "deinterleave_odd");
                    (0..n).map(|i| i * 2 + offset).collect()
                }
            };
            let m = indexes.len();
            let vector = ex(
                K::Array(
                    indexes
                        .into_iter()
                        .map(|i| ex(K::Int(i as u128), Type::USIZE, span))
                        .collect(),
                ),
                Type::Inline(Box::new(Type::USIZE), m),
                span,
            );
            values.push(ex(
                K::Simd(SimdOp::FromArray, vec![vector]),
                Type::Simd(Box::new(Type::USIZE), m),
                span,
            ));
            let op = if let Some(fill) = fallback {
                values.push(fill);
                SimdOp::SwizzleOr
            } else if count == 2 {
                SimdOp::Shuffle
            } else {
                SimdOp::Swizzle
            };
            return ex(K::Simd(op, values), result, span);
        }
        let two = matches!(name, "shuffle" | "shuffle_or");
        let checked = matches!(name, "swizzle_or" | "shuffle_or");
        let count = 2 + usize::from(two) + usize::from(checked);
        if args.len() != count {
            self.error(
                "HUE-T008",
                format!("SIMD {name} requires {count} arguments"),
                span,
            );
            return error_expr(span);
        }
        let input = self.expression(&args[0], None);
        let lane = match &input.ty {
            Type::Simd(lane, _) if !mask => lane.clone(),
            Type::SimdMask(lane, _) if mask => lane.clone(),
            _ => {
                self.error("HUE-T015", "invalid SIMD permutation input", span);
                return error_expr(span);
            }
        };
        let mut values = vec![input];
        if two {
            values.push(self.expression(&args[1], Some(&values[0].ty)));
        }
        let hint = match expected {
            Some(Type::Simd(_, n)) | Some(Type::SimdMask(_, n)) => {
                Some(Type::Simd(Box::new(Type::USIZE), *n))
            }
            _ => None,
        };
        let idx = self.expression(&args[1 + usize::from(two)], hint.as_ref());
        let Type::Simd(index, n) = &idx.ty else {
            self.error("HUE-T015", "permutation requires an index vector", span);
            return error_expr(span);
        };
        if index.as_ref() != &Type::USIZE {
            self.error("HUE-T015", "permutation indices must be usize lanes", span);
            return error_expr(span);
        }
        let ty = if mask {
            Type::SimdMask(lane, *n)
        } else {
            Type::Simd(lane, *n)
        };
        values.push(idx);
        if checked {
            values.push(self.expression(args.last().unwrap(), Some(&ty)));
        }
        let op = match (two, checked) {
            (false, false) => SimdOp::Swizzle,
            (false, true) => SimdOp::SwizzleOr,
            (true, false) => SimdOp::Shuffle,
            (true, true) => SimdOp::ShuffleOr,
        };
        ex(K::Simd(op, values), ty, span)
    }

    fn simd_lane_call(
        &mut self,
        name: &str,
        args: &[crate::syntax::Expr],
        mask: bool,
        span: Span,
    ) -> crate::ir::Expr {
        use crate::ir::SimdOp;
        let (op, count) = match name {
            "extract" | "test" => (SimdOp::LaneExtract, 2),
            "extract_or" | "test_or" => (SimdOp::LaneExtractOr, 3),
            "replace" => (SimdOp::LaneReplace, 3),
            "replace_if_in_bounds" => (SimdOp::LaneReplaceChecked, 3),
            "set" => (SimdOp::LaneSet, 3),
            _ => (SimdOp::LaneSetChecked, 3),
        };
        if args.len() != count {
            self.error(
                "HUE-T008",
                format!("SIMD {name} requires {count} arguments"),
                span,
            );
            return error_expr(span);
        }
        let value = self.expression(&args[0], None);
        let writing = matches!(op, SimdOp::LaneSet | SimdOp::LaneSetChecked);
        let vector_ty = if writing {
            let Type::Ptr {
                mutable: true,
                inner,
            } = &value.ty
            else {
                self.error(
                    "HUE-T015",
                    "SIMD set requires a mutable vector reference",
                    span,
                );
                return error_expr(span);
            };
            inner.as_ref()
        } else {
            &value.ty
        };
        let lane = match vector_ty {
            Type::Simd(lane, _) if !mask => lane.as_ref().clone(),
            Type::SimdMask(..) if mask => Type::Bool,
            _ => {
                self.error(
                    "HUE-T015",
                    "SIMD lane operation requires correct vector or mask type",
                    span,
                );
                return error_expr(span);
            }
        };
        let result = if writing {
            Type::Unit
        } else if matches!(op, SimdOp::LaneExtract | SimdOp::LaneExtractOr) {
            lane.clone()
        } else {
            vector_ty.clone()
        };
        let mut inputs = vec![value, self.expression(&args[1], Some(&Type::USIZE))];
        if count == 3 {
            inputs.push(self.expression(&args[2], Some(&lane)));
        }
        ex(K::Simd(op, inputs), result, span)
    }

    fn check_call_marker(
        &mut self,
        marker: AllocationEffect,
        expected: AllocationEffect,
        span: Span,
        declaration: Option<Span>,
    ) {
        if marker == expected {
            return;
        }
        let (code, message, help) = match expected {
            AllocationEffect::Free => (
                "HUE-T019",
                "allocation marker on an allocation-free call",
                "Remove the postfix @. Use prefix @ before the call if you intend to allocate its result.",
            ),
            AllocationEffect::MayAllocate => (
                "HUE-T018",
                "potentially allocating call requires postfix @",
                "Write name@(...) or receiver.method@(...). Call it from an @fn or move the work to an allocating caller.",
            ),
        };
        let mut error = Diagnostic::error(code, message, span);
        if let Some(declaration) = declaration {
            error.related.push(Related {
                span: declaration,
                message: "Callee interface declared here".into(),
            });
        }
        error.help.push(help.into());
        self.errors.push(error);
    }

    fn lower_bound_method_call(&mut self,template:usize,value:Expr,name:&str,args:&[ast::Expr],marker:AllocationEffect,span:Span,forwarded:Option<(usize,usize,usize)>)->Expr {
        if self.proof_depth!=0 {
            self.error("HUE-T012","a proof expression cannot execute a runtime method; use a pure specification",span);
            return error_expr(span);
        }
        let selected=&self.project.bound_methods[template];
        let input_index=selected.input_index;
        if args.len()+1!=selected.arity {
            self.error("HUE-T008",format!("expected {} argument(s) after self",selected.arity-1),span);
            return error_expr(span);
        }
        // All non-witness inputs share exact types across viable concrete
        // signatures. Do not infer a bound input from any representative.
        let mut candidates=selected.instances.values().flatten().map(|&id|&self.signatures[id])
            .filter(|sig|sig.type_params==0 && sig.params.len()==selected.arity && sig.params[0].ty==value.ty);
        let Some(first)=candidates.next() else {
            if forwarded.is_none(){let input=self.expression(&args[input_index-1],None);self.project.request_bound_witness(template,&input.ty);}
            self.error("HUE-T015",format!("method '{name}' requires a visible verified trait implementation"),span);
            return error_expr(span);
        };
        let hints=first.params.iter().map(|p|p.ty.clone()).collect::<Vec<_>>();
        if candidates.any(|sig|sig.params.iter().enumerate().any(|(i,p)|i!=input_index && p.ty!=hints[i]) || sig.ret!=first.ret) {
            self.error("HUE-T015","method-bound non-witness signature depends on the selected input",span);
            return error_expr(span);
        }
        let outer=selected.outer;
        let receiver=value.ty.clone();
        let mut lowered=vec![value];
        for (offset,argument) in args.iter().enumerate() {
            let i=offset+1;
            let value=self.expression(argument,(i!=input_index).then_some(&hints[i]));
            if value.ty==Type::Error{return error_expr(span);}
            lowered.push(value);
        }
        let input=lowered[input_index].ty.clone();
        let forwarding=match forwarded {
            Some((position,local,implementation)) if position==input_index && matches!(&lowered[input_index].kind,K::Local(index) if *index==local)=>Some(implementation),
            Some(_)=>{self.error("HUE-T015","forwarded bound value must occupy the selected method-bound input slot",span);return error_expr(span);},
            None=>None,
        };
        let id=match bound_method_instance(self.project,self.signatures,self.id,template,&receiver,&input,forwarding) {
            Ok(Some(id))=>id,
            Ok(None)=>{
                if forwarded.is_none(){self.project.request_bound_witness(template,&input);}
                self.error("HUE-T015",format!("method '{name}' requires a visible verified trait implementation for {}",input),args[input_index-1].span);
                return error_expr(span);
            }
            Err(error)=>{self.errors.push(self.project.trait_error(error,span));return error_expr(span);}
        };
        let signature=&self.signatures[id];
        if signature.params.iter().zip(&lowered).any(|(p,v)|p.ty!=v.ty) {
            self.error("HUE-T004","method-bound argument does not match the selected concrete signature",span);
            return error_expr(span);
        }
        let allocation=signature.allocation;
        let result=signature.ret.clone();
        self.check_call_marker(marker,allocation,span,Some(self.project.functions[id].trait_contract.unwrap_or(signature.declaration)));
        let inner=self.project.functions[id].bound_instance.as_ref().expect("bound method instance").implementation;
        self.scoped_callees.push((CallPath::MethodBound{method:name.into(),receiver:Box::new(receiver),
            input:Box::new(input),outer,inner,input_index,forwarded_local:forwarded.map(|(_,local,_)|local)},id));
        return ex(K::Call(id,lowered,allocation,Vec::new()),result,span);
    }

    fn method(
        &mut self,
        receiver: &ast::Expr,
        name: &str,
        args: &[ast::Expr],
        marker: AllocationEffect,
        span: Span,
        allow_temporary: bool,
    ) -> Expr {
        if let E::Path(path) = &receiver.kind
            && let Some(field) = self.stage_field(path).cloned()
        {
            return self.staged_projection(field, name, args, marker, span);
        }
        let value = self.expression(receiver, None);
        if Self::staged_place_base(receiver) && addressable(&value) {
            self.error("HUE-T005", "a nested #if selects a value, not an implicit receiver place; bind the value or use an explicit reference", receiver.span);
            return error_expr(receiver.span);
        }
        if let Some(pair)=self.project.functions[self.id].bound_instance.as_ref().filter(|a|a.secondary.is_some()) {
            let mut forwarded=None;
            for (i,arg) in args.iter().enumerate(){
                if let E::Path(path)=&arg.kind && let Some(local)=self.path_local(path) && self.paired_local_witness(local).is_some(){
                    let second=pair.secondary.as_ref().expect("pair");
                    if second.method_input!=Some(local)||forwarded.is_some(){self.error("HUE-T015","only one exact second bound input may be forwarded",span);return error_expr(span);}
                    forwarded=Some((i+1,local,second.implementation));
                }
            }
            if let Some(forwarded)=forwarded {
                if matches!(&value.kind,K::Local(index) if self.paired_local_witness(*index).is_some()) {
                    self.error("HUE-T015","a bound receiver cannot forward another generic input through its concrete methods",span);return error_expr(span);
                }
                if !matches!(variant_methods::inherent_target(self.project,self.signatures,self.proof_scope_module(),self.id,&value.ty,name),Ok(None)) {
                    self.error("HUE-T015","bound input forwarding requires an exact method-bound target, not an ordinary method",span);return error_expr(span);
                }
                match dot_selection(self.project,self.signatures,self.id,&value.ty,name) {
                    Ok(Some(crate::resolve::DotSelection::Bound(template))) if self.project.bound_methods[template].input_index==forwarded.0=>{
                        return self.lower_bound_method_call(template,value,name,args,marker,span,Some(forwarded));
                    }
                    _=>{self.error("HUE-T015","bound input forwarding requires the exact selected method interface",span);return error_expr(span);}
                }
            }
            if let K::Local(index)=&value.kind && let Some(witness)=self.paired_local_witness(*index) {
                let Some(id)=witness.methods.get(name).copied() else{self.error("HUE-T002",format!("method '{name}' is not declared by the selected input interface"),span);return error_expr(span);};
                if let Some(reason)=self.project.method_denial(self.proof_scope_module(),id){self.error("HUE-T002",format!("method '{name}' {reason}"),span);return error_expr(span);}
                self.scoped_callees.push((CallPath::WitnessLocal{index:*index,method:name.into()},id));
                return self.direct_call_with_first(id,Some(value),args,marker,span);
            }
        }
        if let Some(witness)=self.project.functions[self.id].bound_instance.as_ref()
            && let Some(index)=witness.method_input
            && matches!(&value.kind,K::Local(local) if *local==index)
        {
            let Some(id)=witness.methods.get(name).copied() else{
                self.error("HUE-T002",format!("method '{name}' is not declared by the selected input interface"),span);
                return error_expr(span);
            };
            if let Some(reason)=self.project.method_denial(self.proof_scope_module(),id){
                self.error("HUE-T002",format!("method '{name}' {reason}"),span);
                return error_expr(span);
            }
            self.scoped_callees.push((CallPath::Witness(name.into()),id));
            return self.direct_call_with_first(id,Some(value),args,marker,span);
        }
        if let Some(inner) = self.exact_option_inner(&value, name, args, marker, span) {
            return inner;
        }
        // Owned strings retain their built-in operations, but user trait
        // witnesses (including by-value consuming methods) are not hidden.
        if value.ty == Type::OwnedString
            && matches!(name,"len"|"capacity"|"as_string"|"try_append")
            && self.bound_method_target(&value.ty,name).is_none()
        {
            return self.owned_string_method(value, name, args, marker, span);
        }
        if let Type::HashMap(_) = &value.ty {
            return self.hash_map_method(value, name, args, marker, span);
        }
        if let Type::DataArray(item, _) = &value.ty {
            return match (name, args) {
                ("len", []) | ("capacity", []) => {
                    self.check_call_marker(marker, AllocationEffect::Free, span, None);
                    let kind = if name == "len" {
                        K::Len(Box::new(value))
                    } else {
                        K::DataCapacity(Box::new(value))
                    };
                    ex(kind, Type::USIZE, span)
                }
                ("push" | "try_push", [..]) | ("pop" | "clear", []) | ("truncate" | "remove", [_]) => {
                    self.check_call_marker(marker, AllocationEffect::Free, span, None);
                    if self.proof_depth != 0
                        || !matches!(value.kind, K::Local(_))
                        || !self.writable(&value)
                    {
                        self.error(
                            "HUE-T005",
                            "data-stack mutation requires a named mutable local in executable code",
                            span,
                        );
                        return error_expr(span);
                    }
                    if name == "clear" {
                        return ex(K::DataClear(Box::new(value)), Type::Unit, span);
                    }
                    if name=="remove" {let ty=Type::Option(item.clone());let index=self.expression(&args[0],Some(&Type::USIZE));return ex(K::DataRemove(Box::new(value),Box::new(index)),ty,span);}
                    if name=="truncate" {
                        let length=self.expression(&args[0],Some(&Type::USIZE));
                        return ex(K::DataTruncate(Box::new(value),Box::new(length)),Type::Unit,span);
                    }
                    if name == "pop" {
                        let result = Type::Option(item.clone());
                        return ex(K::DataPop(Box::new(value)), result, span);
                    }
                    let [argument] = args else {
                        self.error("HUE-T008", format!("{name} takes one element"), span);
                        return error_expr(span);
                    };
                    let argument = self.expression(argument, Some(item));
                    let fallible = name == "try_push";
                    let result = if fallible { Type::Bool } else { Type::Unit };
                    ex(
                        K::DataPush {
                            array: Box::new(value),
                            item: Box::new(argument),
                            fallible,
                        },
                        result,
                        span,
                    )
                }
                _ => {
                    self.error(
                        "HUE-T007",
                        format!(
                            "no supported method '{name}' with {} argument(s) on {}",
                            args.len(),
                            value.ty
                        ),
                        span,
                    );
                    error_expr(span)
                }
            };
        }
        if matches!(value.ty, Type::TraitInline(_)) {
            let borrowed = self.borrow_trait_inline(value, receiver.span);
            if borrowed.ty == Type::Error {
                return borrowed;
            }
            return self.call_trait_reference(borrowed, name, args, marker, span);
        }
        if matches!(&value.ty, Type::TraitRef(_)) {
            return self.call_trait_reference(value, name, args, marker, span);
        }
        if matches!(value.ty, Type::CFloat(_))
            && let Some(op) = match name {
                "sqrt" => Some(ir::SimdOp::FloatSqrt),
                "abs" => Some(ir::SimdOp::FloatAbs),
                "trunc" => Some(ir::SimdOp::FloatTrunc),
                "floor" => Some(ir::SimdOp::FloatFloor),
                "ceil" => Some(ir::SimdOp::FloatCeil),
                "round" => Some(ir::SimdOp::FloatRound),
                "round_ties_even" => Some(ir::SimdOp::FloatRoundTiesEven),
                "fract" => Some(ir::SimdOp::FloatFract),
                "is_nan" => Some(ir::SimdOp::FloatIsNan),
                "is_finite" => Some(ir::SimdOp::FloatIsFinite),
                "is_infinite" => Some(ir::SimdOp::FloatIsInfinite),
                "is_sign_positive" => Some(ir::SimdOp::FloatIsSignPositive),
                "is_sign_negative" => Some(ir::SimdOp::FloatIsSignNegative),
                _ => None,
            }
        {
            self.check_call_marker(marker, AllocationEffect::Free, span, None);
            if !args.is_empty() {
                self.error("HUE-T008",format!("{name} takes no arguments"),span);
                return error_expr(span);
            }
            let ty = if op.is_float_class() { Type::Bool } else { value.ty.clone() };
            return ex(K::Simd(op,vec![value]),ty,span);
        }
        if let Some(op) = integer_bits_op(name)
            && (matches!(&value.ty, Type::Int(Int { signed: false, .. })) || self.proof_depth != 0)
        {
            if !matches!(&value.ty, Type::Int(Int { signed: false, .. })) {
                self.error(
                    "HUE-T012",
                    "proof bit operations require an unsigned integer receiver",
                    receiver.span,
                );
                return error_expr(span);
            }
            self.check_call_marker(marker, AllocationEffect::Free, span, None);
            let [argument] = args else {
                self.error(
                    "HUE-T008",
                    format!("{name} takes one integer argument"),
                    span,
                );
                return error_expr(span);
            };
            let ty = value.ty.clone();
            let expected = if matches!(op, ir::IntBitsOp::Shl | ir::IntBitsOp::Shr) {
                &Type::USIZE
            } else {
                &ty
            };
            let argument = self.expression(argument, Some(expected));
            return ex(
                K::IntBits(op, Box::new(value), Box::new(argument)),
                ty,
                span,
            );
        }
        if let Some(id) = self.bound_method_target(&value.ty, name) {
            if let Some(reason) = self.project.method_denial(self.proof_scope_module(), id) {
                self.error("HUE-T002", format!("method '{name}' {reason}"), span);
                return error_expr(span);
            }
            self.scoped_callees
                .push((CallPath::Witness(name.into()), id));
            return self.direct_call_with_first(id, Some(value), args, marker, span);
        }
        match variant_methods::inherent_target(
            self.project,
            self.signatures,
            self.proof_scope_module(),
            self.id,
            &value.ty,
            name,
        ) {
            Ok(Some(candidate)) => {
                self.scoped_callees.push((
                    CallPath::Inherent {
                        method: name.into(),
                        receiver: Box::new(value.ty.clone()),
                    },
                    candidate.id,
                ));
                let receiver =
                    self.adapt_inherent_receiver(value, candidate.adaptation, allow_temporary);
                return self.direct_call_with_first(
                    candidate.id,
                    Some(receiver),
                    args,
                    marker,
                    span,
                );
            }
            Err(reason) => {
                self.error("HUE-T002", reason, span);
                return error_expr(span);
            }
            Ok(None) => {}
        }
        match dot_selection(self.project, self.signatures, self.id, &value.ty, name) {
            Ok(Some(crate::resolve::DotSelection::Bound(template))) => {
                return self.lower_bound_method_call(template,value,name,args,marker,span,None);
            }
            Ok(Some(crate::resolve::DotSelection::Ordinary(id))) => {
                self.scoped_callees.push((
                    CallPath::Dot {
                        method: name.into(),
                        receiver: Box::new(value.ty.clone()),
                    },
                    id,
                ));
                return self.direct_call_with_first(id, Some(value), args, marker, span);
            }
            Err(error) => {
                self.errors.push(self.project.trait_error(error, span));
                return error_expr(span);
            }
            Ok(None) => {}
        }
        if let Some(forwarded) =
            self.try_forwarded_method(&value, name, args, marker, span, allow_temporary)
        {
            return forwarded;
        }
        if value.ty == Type::OwnedString {
            return self.owned_string_method(value, name, args, marker, span);
        }
        if self.proof_depth == 0
            && let Some(inherited) =
                self.try_parent_method(&value, name, args, marker, span, allow_temporary)
        {
            return inherited;
        }
        if self.proof_depth == 0
            && let Some(dispatched) =
                self.try_variant_dispatch(&value, name, args, marker, span, allow_temporary)
        {
            return dispatched;
        }
        if let Type::RawPtr { .. } = &value.ty
            && name == "is_null"
            && args.is_empty()
        {
            self.check_call_marker(marker, AllocationEffect::Free, span, None);
            return ex(K::RawIsNull(Box::new(value)), Type::Bool, span);
        }
        if matches!(value.ty, Type::RawPtr { .. }) && matches!(name, "as_ref" | "as_mut") {
            self.check_call_marker(marker, AllocationEffect::Free, span, None);
            if !args.is_empty() {
                self.error("HUE-T008", format!("{name} takes no arguments"), span);
                return error_expr(span);
            }
            if matches!(&value.ty, Type::RawPtr { inner, .. } if matches!(inner.as_ref(), Type::COpaque { .. }))
            {
                self.error(
                    "HUE-F016",
                    "cannot convert an incomplete C type to a Hue reference",
                    receiver.span,
                );
                return error_expr(span);
            }
            let Some((inner, writable)) = raw_target(&value.ty) else {
                self.error(
                    "HUE-T007",
                    "reference conversion needs a raw pointer to a sized object",
                    receiver.span,
                );
                return error_expr(span);
            };
            let mutable = name == "as_mut";
            if mutable && !writable {
                self.error(
                    "HUE-T005",
                    "as_mut requires a writable raw pointer",
                    receiver.span,
                );
                return error_expr(span);
            }
            let ty = Type::Ptr {
                mutable,
                inner: Box::new(inner.clone()),
            };
            return ex(
                K::RawToRef {
                    pointer: Box::new(value),
                    mutable,
                },
                ty,
                span,
            );
        }
        let shared = match (&value.ty, name, args) {
            (Type::Shared(..), "share", []) => Some((SharedOp::Share, value.ty.clone())),
            (Type::Shared(payload, mode), "watch", []) => {
                Some((SharedOp::Watch, Type::Watch(payload.clone(), *mode)))
            }
            (Type::Shared(payload, _), "borrow", []) => Some((
                SharedOp::Borrow,
                Type::Ptr {
                    mutable: false,
                    inner: payload.clone(),
                },
            )),
            (Type::Watch(payload, mode), "upgrade", []) => Some((
                SharedOp::Upgrade,
                Type::Option(Box::new(Type::Shared(payload.clone(), *mode))),
            )),
            _ => None,
        };
        if let Some((op, result)) = shared {
            self.check_call_marker(marker, AllocationEffect::Free, span, None);
            if !addressable(&value) {
                self.error(
                    "HUE-T005",
                    "store the shared handle in a binding before calling this method",
                    receiver.span,
                );
                return error_expr(span);
            }
            return ex(K::Shared(op, Box::new(value)), result, span);
        }
        if let Type::SlotMap(payload, _) = &value.ty {
            let op = match (name, args) {
                ("capacity", []) => Some((SlotOp::Capacity, Type::USIZE)),
                ("try_insert", [_]) => {
                    Some((SlotOp::Insert, Type::Option(Box::new(Type::SlotKey))))
                }
                ("get", [_]) => Some((SlotOp::Get, Type::Option(payload.clone()))),
                ("take", [_]) => Some((SlotOp::Take, Type::Option(payload.clone()))),
                _ => None,
            };
            if let Some((op, result)) = op {
                self.check_call_marker(marker, AllocationEffect::Free, span, None);
                if !addressable(&value)
                    || matches!(op, SlotOp::Insert | SlotOp::Take) && !self.writable(&value)
                {
                    self.error(
                        "HUE-T005",
                        if matches!(op, SlotOp::Insert | SlotOp::Take) {
                            "this SlotMap method requires a writable place"
                        } else {
                            "this SlotMap method requires a stored map"
                        },
                        receiver.span,
                    );
                    return error_expr(span);
                }
                let mut values = Vec::with_capacity(1 + args.len());
                if let [arg] = args {
                    values.push(self.expression(
                        arg,
                        Some(if op == SlotOp::Insert {
                            payload
                        } else {
                            &Type::SlotKey
                        }),
                    ));
                }
                values.insert(0, value);
                return ex(K::Slots(op, values), result, span);
            }
        }
        match (name, args) {
            ("len", []) if element(&value.ty).is_some() || text_view(&value.ty) => {
                self.check_call_marker(marker, AllocationEffect::Free, span, None);
                ex(K::Len(Box::new(value)), Type::USIZE, span)
            }
            ("bytes", []) if value.ty == Type::String => {
                self.check_call_marker(marker, AllocationEffect::Free, span, None);
                ex(K::Slice(Box::new(value)), byte_view(), span)
            }
            ("to_string", []) if can_read_bytes(&value.ty) => {
                self.check_call_marker(marker, AllocationEffect::Free, span, None);
                let bytes = self.coerce(value, &byte_view());
                ex(
                    K::StringFromBytes(Box::new(bytes)),
                    Type::Option(Box::new(Type::String)),
                    span,
                )
            }
            ("inner", []) if matches!(value.ty, Type::Option(_)) => {
                self.check_call_marker(marker, AllocationEffect::Free, span, None);
                let Type::Option(inner) = &value.ty else {
                    unreachable!()
                };
                let ty = inner.as_ref().clone();
                ex(K::Inner(Box::new(value)), ty, span)
            }
            ("pop" | "clear", []) | ("truncate" | "remove", [_]) if matches!(value.ty, Type::HeapArray(_)) => {
                self.check_call_marker(marker, AllocationEffect::Free, span, None);
                let Type::HeapArray(item) = &value.ty else { unreachable!() };
                let mut owner=&value;
                while let K::Field(base, _) = &owner.kind { owner=base; }
                if self.proof_depth != 0 || self.staged_block || !matches!(owner.kind,K::Local(_))
                    || !self.writable(&value) || !item.is_copy() || !item.growable_element()
                {
                    self.error("HUE-T005","pop/clear/truncate/remove requires an exact mutable local growable array or its field with a Copy element",span);
                    return error_expr(span);
                }
                if name=="clear" { return ex(K::DataClear(Box::new(value)),Type::Unit,span); }
                if name=="remove" {let ty=Type::Option(item.clone());let index=self.expression(&args[0],Some(&Type::USIZE));return ex(K::DataRemove(Box::new(value),Box::new(index)),ty,span);}
                if name=="truncate" {let length=self.expression(&args[0],Some(&Type::USIZE));return ex(K::DataTruncate(Box::new(value),Box::new(length)),Type::Unit,span);}
                let ty=Type::Option(item.clone());
                ex(K::DataPop(Box::new(value)),ty,span)
            }
            ("push", [arg]) if matches!(value.ty, Type::HeapArray(_)) => {
                self.check_call_marker(marker, AllocationEffect::MayAllocate, span, None);
                let Type::HeapArray(inner) = &value.ty else {
                    unreachable!()
                };
                if !matches!(value.kind, K::Local(_)) || !self.writable(&value) {
                    self.error(
                        "HUE-T005",
                        "push requires a named mutable heap array",
                        receiver.span,
                    );
                }
                let arg = self.expression(arg, Some(inner));
                ex(K::Push(Box::new(value), Box::new(arg)), Type::Unit, span)
            }
            ("try_push", _) if matches!(value.ty, Type::HeapArray(_)) => {
                self.error(
                    "HUE-T007",
                    "Use try_push@ as an if or while condition, or bind its success result directly",
                    span,
                );
                error_expr(span)
            }
            _ => {
                self.error(
                    "HUE-T007",
                    format!(
                        "no supported method '{name}' with {} argument(s) on {}",
                        args.len(),
                        value.ty
                    ),
                    span,
                );
                error_expr(span)
            }
        }
    }
}

fn raw_target(ty: &Type) -> Option<(&Type, bool)> {
    let Type::RawPtr { mutable, inner } = ty else {
        return None;
    };
    let inner = inner.as_ref();
    (!matches!(
        inner,
        Type::Unit | Type::Slice(_) | Type::Str | Type::CStr | Type::COpaque { .. } | Type::Error
    ))
    .then_some((inner, *mutable))
}

/// Breadth-first lookup of explicitly embedded struct members. Each path
/// describes physical storage, never a synthesized or duplicate field.
fn forwarded_field_paths(record: &ir::Record, name: &str) -> Vec<Vec<usize>> {
    let mut level = vec![(record, Vec::new())];
    while !level.is_empty() {
        let mut found = Vec::new();
        let mut next = Vec::new();
        for (layout, prefix) in level {
            for (index, field) in layout.fields.iter().enumerate() {
                let mut path = prefix.clone();
                path.push(index);
                if field.name == name {
                    found.push(path.clone());
                }
                if field.forward && let Type::Record(child) = &field.ty {
                    next.push((child.as_ref(), path));
                }
            }
        }
        if !found.is_empty() { return found; }
        level = next;
    }
    Vec::new()
}

fn addressable(e: &Expr) -> bool {
    match &e.kind {
        K::Local(id) => *id != usize::MAX,
        K::Static(_) => true,
        K::Field(base, _) => addressable(base),
        K::Inner(base) => matches!(&base.kind, K::Deref(pointer)
            if matches!(pointer.ty, Type::Ptr { mutable: false, .. })),
        K::Deref(base) | K::Index(base, _) => {
            matches!(base.ty, Type::Ptr { .. } | Type::RawPtr { .. }) || addressable(base)
        }
        _ => false,
    }
}

fn byte_view() -> Type {
    Type::Ptr {
        mutable: false,
        inner: Box::new(Type::Slice(Box::new(Type::Int(Int {
            signed: false,
            bits: 8,
        })))),
    }
}

fn can_read_bytes(ty: &Type) -> bool {
    matches!(ty, Type::Ptr { inner, .. } if matches!(inner.as_ref(),
        Type::Slice(item) | Type::Inline(item, _) | Type::HeapArray(item)
            if matches!(item.as_ref(), Type::Int(Int { signed: false, bits: 8 }))))
}

fn text_view(ty: &Type) -> bool {
    *ty == Type::String
        || matches!(ty, Type::Ptr { inner, .. } | Type::Owner(inner) if matches!(inner.as_ref(), Type::Str | Type::CStr))
}

impl Lower<'_> {
    fn comptime(&mut self, e: &ast::Expr, expected: Option<&Type>, span: Span) -> Expr {
        if self.project.functions[self.id].bound_instance.is_some() {
            self.error("HUE-T015", "staged expressions inside trait-bound functions require abstract interface evaluation", span);
            return error_expr(span);
        }
        if matches!(e.kind, E::If { .. } | E::Match(..) | E::Block(_)) {
            let block = ast::Block {
                stmts: Vec::new(),
                tail: Some(Box::new(e.clone())),
                span,
            };
            return self.comptime_block(&block, expected, span);
        }
        let value = self.expression(e, expected);
        let ty = value.ty.clone();
        ex(K::Comptime(Box::new(value)), ty, span)
    }

    fn comptime_block(&mut self, block: &ast::Block, expected: Option<&Type>, span: Span) -> Expr {
        if self.project.functions[self.id].bound_instance.is_some() {
            self.error("HUE-T015", "staged expressions inside trait-bound functions require abstract interface evaluation", span);
            return error_expr(span);
        }
        let mut context = Lower::with_frame(
            self.project,
            self.signatures,
            self.record_types,
            self.id,
            self.errors,
            Vec::new(),
        );
        context.staged_block = true;
        context.statements(block);
        let result = if let Some(tail) = &block.tail {
            context.value(tail, expected)
        } else {
            ex(K::Unit, Type::Unit, block.span)
        };
        let ty = result.ty.clone();
        context.return_value(result, span);
        self.callees.extend(context.callees);
        self.explicit_trait_callees
            .extend(context.explicit_trait_callees);
        self.scoped_callees.extend(context.scoped_callees);
        self.type_refs.extend(context.type_refs);
        self.c_constants.extend(context.c_constants);
        self.static_refs.extend(context.static_refs);
        self.variants.extend(context.variants);
        self.restricted_fields.extend(context.restricted_fields);
        self.trait_queries.extend(context.trait_queries);
        let mut function = Function {
            id: self.id,
            signature: Signature {
                generated_thread_copy: false,
                provider_allocation:ir::ProviderAllocation::None,
                trait_handle_contract: ir::TraitHandleContract::None,
                trait_memory_contract: ir::TraitMemoryContract::None,
                unavailable_effect_closers: Vec::new(),
                name: "<compile-time block>".into(),
                type_params: 0,
                foreign: None,
                ffi: None,
                allocation: AllocationEffect::Free,
                body_allocation: AllocationEffect::Free,
                declaration: span,
                params: Vec::new(),
                ret: ty.clone(),
                span,
                requires: Vec::new(),
                inferred_requirement: false,
                inferred_origins: Vec::new(),
                call_write_footprint: None,
                permission_frame: None,
                call_permissions: None,
                call_memory: None,
                dispatch_ready: false,
                static_effects: None,
                starts_program: false,
                mutable_statics: false,
                ensures: Vec::new(),
                declared_ensures: None,
            },
            locals: context.locals,
            blocks: context.blocks,
            trait_contract: None,
            effects: ir::Effects::default(),
            callees: Vec::new(),
            address_taken: Vec::new(),
            has_staging: false,
            iteration_bound: None,
        };
        function.summarize();
        ex(K::ComptimeBlock(Box::new(function)), ty, span)
    }
}

fn mask_order_arity(name:&str)->Option<usize>{
    match name.trim_start_matches("simd_"){
        "eq"|"ne"|"lt"|"le"|"gt"|"ge"|"min"|"max"=>Some(2),
        "clamp"=>Some(3),
        "clamp_or" if name=="clamp_or"=>Some(4),
        _=>None
    }
}
