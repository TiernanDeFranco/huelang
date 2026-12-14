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

impl Instances {
    pub(super) fn new(project: &Project) -> Self {
        let templates = project
            .functions
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                let f = &entry.function;
                if f.generics.is_empty()
                    || f.kind != ast::FunctionKind::Runtime
                    || f.foreign.is_some()
                    || f.ffi.is_some()
                    || entry.bound_instance.is_some()
                {
                    return false;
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
        let as_ty = |expr: &ast::Expr, path: &[String]| ast::Type {
            span: expr.span,
            kind: ast::TypeKind::Named(path.to_vec()),
        };
        let module = self.proof_scope_module();
        let left = self.type_in_body(&as_ty(a, left), module);
        let right = self.type_in_body(&as_ty(b, right), module);
        (left != Type::Error && right != Type::Error).then(|| left == right)
    }
}
