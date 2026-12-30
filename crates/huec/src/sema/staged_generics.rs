//! Deferred frontend specialization for runtime generics whose staged bodies
//! cannot be checked until their concrete Copy arguments are known.
use super::{Diagnostic, E, Function, Lower, Project, Signature, Span, Type, ast, generics, ir};
use crate::resolve::FunctionEntry;
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

const MAX_INSTANCES: usize = 256;

pub(crate) struct Metadata {
    pub entries: Vec<FunctionEntry>,
    pub records: Vec<Type>,
    pub templates: BTreeSet<usize>,
}

#[derive(Clone)]
struct Instance {
    original: usize,
    types: Vec<Type>,
    requested_at: Span,
}

pub(super) struct Instances {
    pub templates: BTreeSet<usize>,
    initial_count: usize,
    ids: HashMap<(usize, Vec<Type>), usize>,
    queue: Vec<Instance>,
}

fn generic_owning_shape(ty: &Type) -> bool {
    match ty {
        Type::Ptr {inner, ..} | Type::RawPtr {inner, ..} => generic_owning_shape(inner),
        _ => ty.needs_drop() && generics::substitute(ty, &|_| None).is_none(),
    }
}

fn valid_array_owner_shapes(ty: &Type) -> bool {
    match ty {
        Type::HeapArray(item) => item.growable_element()
            && crate::layout::value(item).is_some_and(|layout| layout.size > 0 && layout.align <= 16),
        Type::Ptr {inner,..} | Type::RawPtr {inner,..} | Type::Owner(inner)
        | Type::Option(inner) | Type::Inline(inner, _) => valid_array_owner_shapes(inner),
        Type::Record(record) => record.fields.iter().all(|field| valid_array_owner_shapes(&field.ty)),
        _ => true,
    }
}

impl Instances {
    pub(super) fn new(project: &Project, signatures: &[Signature]) -> Self {
        let templates = project
            .functions
            .iter()
            .enumerate()
            .filter(|(id, entry)| {
                let f = &entry.function;
                if f.generics.is_empty()
                    || f.kind != ast::FunctionKind::Runtime
                    || f.foreign.is_some()
                    || f.ffi.is_some()
                    || entry.bound_instance.is_some()
                {
                    return false;
                }
                // Owner representation and buffer geometry depend on the exact
                // Copy element layout. Verify the concrete body, just as for
                // explicit compile-time reflection, rather than inventing an
                // abstract native layout for T.
                let signature = &signatures[*id];
                if generic_owning_shape(&signature.ret)
                    || signature.params.iter().any(|p| generic_owning_shape(&p.ty))
                {
                    return true;
                }
                let mut f = f.clone();
                let mut staged = false;
                crate::traits::visit_function(&mut f, |node| {
                    if let crate::traits::Node::Expr(expr) = node
                        && matches!(
                            expr.kind,
                            E::If { staged: true, .. } | E::FieldsOf(_) | E::Layout(..)
                        )
                    {
                        staged = true;
                    }
                });
                staged
            })
            .map(|(id, _)| id)
            .collect();
        Self {
            templates,
            initial_count: project.functions.len(),
            ids: HashMap::new(),
            queue: Vec::new(),
        }
    }

    pub(super) fn request(
        &mut self,
        original: usize,
        types: Vec<Type>,
        requested_at: Span,
    ) -> Option<usize> {
        let key = (original, types);
        if let Some(id) = self.ids.get(&key) {
            return Some(*id);
        }
        if self.queue.len() == MAX_INSTANCES {
            return None;
        }
        let id = self.initial_count + self.queue.len();
        self.queue.push(Instance {
            original,
            types: key.1.clone(),
            requested_at,
        });
        self.ids.insert(key, id);
        Some(id)
    }
}

pub(super) fn lower_instances(
    project: &Project,
    records: &[Type],
    state: &RefCell<Instances>,
    signatures: &mut Vec<Signature>,
    functions: &mut Vec<Arc<Function>>,
    errors: &mut Vec<Diagnostic>,
) -> Metadata {
    let mut entries = Vec::new();
    let templates = state.borrow().templates.clone();
    loop {
        let Some(instance) = state.borrow().queue.get(entries.len()).cloned() else {
            break;
        };
        let id = signatures.len();
        let original = instance.original;
        let entry = &project.functions[original];
        let mut physical = generics::instantiate(&signatures[original], &instance.types);
        physical.type_params = 0;
        let type_names = instance
            .types
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        physical.name = format!("{}::<{}>", physical.name, type_names);
        let mut source_entry = entry.clone();
        source_entry.function.name = physical.name.clone();
        source_entry.function.generics.clear();
        source_entry.function.copy_generics.clear();
        source_entry.visibility = ast::Visibility::Private;
        let error_count = errors.len();
        if !valid_array_owner_shapes(&physical.ret)
            || physical.params.iter().any(|p| !valid_array_owner_shapes(&p.ty))
        {
            errors.push(Diagnostic::error("HUE-T015",
                "generic owner specialization requires a closed nonempty Copy array element with native alignment at most 16", instance.requested_at));
        }
        let mut cx = Lower::with_frame(
            project,
            signatures,
            records,
            original,
            errors,
            physical.params.clone(),
        );
        cx.specializations = Some(state);
        cx.active_signature = Some(physical.clone());
        cx.type_arguments = instance.types;
        cx.lower_body(&entry.function);
        let iteration_bound = cx
            .iteration_cost
            .and_then(|cost| cost.verify(cx.errors))
            .map(Box::new);
        for diagnostic in &mut cx.errors[error_count..] {
            diagnostic.related.push(crate::diag::Related {
                span: instance.requested_at,
                message: format!("while specializing {}", physical.name),
            });
        }
        let mut function = Function {
            id,
            signature: physical.clone(),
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
        signatures.push(physical);
        functions.push(Arc::new(function));
        entries.push(source_entry);
    }
    // A template body contains no runtime code. Never allow it to escape into
    // a native call or address, even if a new call path misses instantiation.
    for f in functions.iter() {
        if f.callees
            .iter()
            .chain(&f.address_taken)
            .any(|id| templates.contains(id))
        {
            errors.push(Diagnostic::error(
                "HUE-C002",
                "a staged generic call did not resolve to a concrete specialization",
                f.signature.declaration,
            ));
        }
    }
    Metadata {
        entries,
        templates,
        records: Vec::new(),
    }
}

impl Lower<'_> {
    pub(super) fn stage_type_comparison(&mut self, a: &ast::Expr, b: &ast::Expr) -> Option<bool> {
        let left_field = self.staged_field_type(a);
        let right_field = self.staged_field_type(b);
        if left_field.is_none() && right_field.is_none() {
            let (E::Path(left), E::Path(right)) = (&a.kind, &b.kind) else {
                return None;
            };
            if self.type_arguments.is_empty() {
                return None;
            }
            let params = &self.project.functions[self.id].function.generics;
            let is_parameter = |path: &[String]| matches!(path, [name] if params.contains(name));
            if !is_parameter(left) && !is_parameter(right) {
                return None;
            }
        }
        let module = self.proof_scope_module();
        let mut operand = |expr: &ast::Expr, reflected: Option<Type>| {
            if let Some(ty) = reflected {
                return Some(ty);
            }
            let E::Path(path) = &expr.kind else { return None };
            let ty = ast::Type {
                span: expr.span,
                kind: ast::TypeKind::Named(path.to_vec()),
            };
            Some(self.type_in_body(&ty, module))
        };
        let left = operand(a, left_field)?;
        let right = operand(b, right_field)?;
        (left != Type::Error && right != Type::Error).then(|| left == right)
    }
}
