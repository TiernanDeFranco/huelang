use super::*;

pub(super) const MAX_PROOF_NODES: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Definition {
    Proof(usize),
    Function(usize),
}

pub(super) struct Argument {
    pub value: Expr,
    cost: usize,
}

pub(super) struct Frame {
    pub binder_base: usize,
    args: BTreeMap<String, Argument>,
}

enum SymbolicBody<'a> {
    Expression(&'a ast::Expr),
    PredicateBlock(&'a ast::Block),
}

impl<'a> SymbolicBody<'a> {
    fn of(function: &'a ast::Function) -> Option<Self> {
        let tail = function.body.tail.as_deref()?;
        if function.body.stmts.is_empty() {
            Some(Self::Expression(tail))
        } else if function.kind == ast::FunctionKind::Predicate {
            Some(Self::PredicateBlock(&function.body))
        } else {
            None
        }
    }

    fn lower(self, context: &mut Lower<'_>, expected: &Type) -> Expr {
        match self {
            Self::Expression(expression) => context.proof_expression(expression, expected),
            Self::PredicateBlock(block) => {
                if !context.spend_proof_node(1, block.span) {
                    return error_expr(block.span);
                }
                context.proof_block(block)
            }
        }
    }
}

fn parameters(
    project: &Project,
    records: &[Type],
    id: usize,
    errors: &mut Vec<Diagnostic>,
) -> Vec<Local> {
    let entry = &project.proofs[id];
    entry
        .function
        .params
        .iter()
        .map(|param| Local {
            name: param.name.clone(),
            ty: resolved_type(
                &param.ty,
                errors,
                project,
                entry.module,
                records,
                &entry.function.generics,
                &mut BTreeMap::new(),
            ),
            mutable: param.mutable,
            span: param.span,
        })
        .collect()
}

fn proof_result(
    project: &Project,
    records: &[Type],
    id: usize,
    errors: &mut Vec<Diagnostic>,
) -> Type {
    let entry = &project.proofs[id];
    match entry.function.kind {
        ast::FunctionKind::Predicate => Type::Bool,
        ast::FunctionKind::Spec => entry.function.ret.as_ref().map_or(Type::Error, |ty| {
            resolved_type(
                ty,
                errors,
                project,
                entry.module,
                records,
                &entry.function.generics,
                &mut BTreeMap::new(),
            )
        }),
        _ => unreachable!("only expression proofs have symbolic results"),
    }
}

pub(super) fn validate(
    project: &Project,
    signatures: &[Signature],
    records: &[Type],
    errors: &mut Vec<Diagnostic>,
) {
    for (id, entry) in project.proofs.iter().enumerate() {
        let function = &entry.function;
        if let Some(lemma) = entry.lemma {
            let scalar_or_view = |ty: &Type| {
                matches!(
                    ty,
                    Type::Int(_)
                        | Type::Bool
                        | Type::Char
                        | Type::Ptr { mutable: false, .. }
                        | Type::Error
                )
            };
            if !function.generics.is_empty()
                || signatures[lemma]
                    .params
                    .iter()
                    .any(|param| !scalar_or_view(&param.ty))
            {
                errors.push(Diagnostic::error("HUE-T012", "verified contracts currently take concrete scalars or read-only verified references", entry.span));
            }
            if function.ensures.is_empty() || function.body.tail.is_some() {
                errors.push(Diagnostic::error(
                    "HUE-T012",
                    "a verified contract needs at least one guarantee and has no return expression",
                    entry.span,
                ));
            }
            continue;
        }
        let mut names = BTreeSet::new();
        for name in &function.generics {
            if !names.insert(name) || crate::traits::is_named_concrete(name) || name == "Option" {
                errors.push(Diagnostic::error(
                    "HUE-T015",
                    format!("duplicate or reserved type parameter '{name}'"),
                    entry.span,
                ));
            }
        }
        let params = parameters(project, records, id, errors);
        for param in &params {
            if param.mutable {
                errors.push(Diagnostic::error(
                    "HUE-T012",
                    "contract parameters are immutable bindings",
                    param.span,
                ));
            }
        }
        let ret = proof_result(project, records, id, errors);
        if !matches!(ret, Type::Int(_) | Type::Bool | Type::Char | Type::Error) {
            errors.push(Diagnostic::error(
                "HUE-T012",
                "a specification function currently returns a scalar integer, Boolean or character",
                function.header,
            ));
        }
        let Some(body) = SymbolicBody::of(function) else {
            errors.push(Diagnostic::error(
                "HUE-T012",
                "a predicate or specification function needs one pure expression",
                function.body.span,
            ));
            continue;
        };
        if !function.requires.is_empty()
            || !function.ensures.is_empty()
            || !function.copy_generics.is_empty()
            || function.trait_bound.is_some()
        {
            errors.push(Diagnostic::error("HUE-T012", "expression proofs support unconstrained type parameters and carry no req or ens clauses", function.header));
        }
        let mut context = Lower::with_frame(project, signatures, records, 0, errors, params);
        context.proof_module = Some(entry.module);
        context.proof_stack.push(Definition::Proof(id));
        context.proof_fuel = MAX_PROOF_NODES;
        body.lower(&mut context, &ret);
    }
}

impl Lower<'_> {
    pub(super) fn apply_contract(&mut self, invocation: &ast::Expr) -> bool {
        let E::Call(target, args, marker) = &invocation.kind else {
            return false;
        };
        let E::Path(path) = &target.kind else {
            return false;
        };
        if self.path_local(path).is_some() {
            return false;
        }
        let Some(proof) = self.project.lookup_proof(self.proof_scope_module(), path) else {
            return false;
        };
        let Some(callee) = self.project.proofs[proof].lemma else {
            return false;
        };
        let callee_entry = &self.project.functions[callee];
        let params = &self.signatures[callee].params;
        let span = invocation.span;
        self.used_proof_call = true;
        if *marker != AllocationEffect::Free {
            self.error(
                "HUE-T012",
                "verified contract applications cannot allocate",
                span,
            );
            return true;
        }
        if params.len() != args.len() {
            self.error(
                "HUE-T008",
                format!(
                    "expected {} proof argument(s), found {}",
                    params.len(),
                    args.len()
                ),
                span,
            );
            return true;
        }
        self.proof_fuel = MAX_PROOF_NODES;
        let mut arguments = Vec::with_capacity(args.len());
        let mut bindings = BTreeMap::new();
        for (param, arg) in params.iter().zip(args) {
            let before = self.proof_fuel;
            let value = self.proof_expression(arg, &param.ty);
            if value.ty == Type::Error {
                return true;
            }
            bindings.insert(
                param.name.clone(),
                Argument {
                    value: value.clone(),
                    cost: 1 + before - self.proof_fuel,
                },
            );
            arguments.push(value);
        }
        let previous_module = self.proof_module.replace(callee_entry.module);
        self.proof_frames.push(Frame {
            binder_base: self.proof_binders.len(),
            args: bindings,
        });
        let guarantees = callee_entry
            .function
            .ensures
            .iter()
            .map(|clause| self.proof_expression(clause, &Type::Bool))
            .collect();
        self.proof_frames.pop();
        self.proof_module = previous_module;
        self.emit(
            I::ApplyContract {
                callee,
                arguments,
                guarantees,
            },
            span,
        );
        true
    }

    pub(super) fn proof_binder_type(&self, id: usize) -> &Type {
        &self.proof_binders[usize::MAX - 1 - id].2
    }

    pub(super) fn proof_block(&mut self, block: &ast::Block) -> Expr {
        let base = self.proof_binders.len();
        let result = self.lower_proof_block(block);
        self.proof_binders.truncate(base);
        result
    }

    fn lower_proof_block(&mut self, block: &ast::Block) -> Expr {
        let mut bindings = Vec::new();
        let mut names = BTreeSet::new();
        for statement in &block.stmts {
            let S::Let {
                name,
                mutable: false,
                ty,
                init: Some(init),
            } = &statement.kind
            else {
                self.error(
                    "HUE-T012",
                    "proof blocks allow only initialized, immutable ghost bindings followed by a Boolean expression",
                    statement.span,
                );
                return error_expr(block.span);
            };
            if !names.insert(name) {
                self.error(
                    "HUE-T012",
                    format!("duplicate ghost binding '{name}' in this proof block"),
                    statement.span,
                );
                return error_expr(block.span);
            }
            let declared = ty.as_ref().map(|ty| {
                let module = self.proof_scope_module();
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
            let value = self.lower_pure(init, declared.as_ref());
            if value.ty == Type::Error {
                return error_expr(block.span);
            }
            if !matches!(
                value.ty,
                Type::Int(_) | Type::Bool | Type::Char | Type::Unit
            ) {
                self.error(
                    "HUE-T012",
                    "a ghost binding must hold a scalar value",
                    init.span,
                );
                return error_expr(block.span);
            }
            let id = usize::MAX - 1 - self.proof_binders.len();
            self.proof_binders
                .push((name.clone(), id, value.ty.clone()));
            bindings.push((id, value));
        }
        let Some(condition) = &block.tail else {
            self.error(
                "HUE-T012",
                "a proof block needs a final Boolean expression",
                block.span,
            );
            return error_expr(block.span);
        };
        let condition = self.proof_expression(condition, &Type::Bool);
        if bindings.is_empty() {
            return condition;
        }
        ex(
            K::Ghost {
                bindings,
                condition: Box::new(condition),
            },
            Type::Bool,
            block.span,
        )
    }

    pub(super) fn proof_scope_module(&self) -> usize {
        self.proof_module
            .unwrap_or_else(|| self.project.functions[self.id].module)
    }

    pub(super) fn spend_proof_node(&mut self, cost: usize, span: Span) -> bool {
        if let Some(left) = self.proof_fuel.checked_sub(cost) {
            self.proof_fuel = left;
            true
        } else {
            if self.proof_fuel != 0
                || self
                    .errors
                    .last()
                    .is_none_or(|error| error.code != "HUE-T020")
            {
                self.error(
                    "HUE-T020",
                    "proof expression exceeded the expansion limit",
                    span,
                );
            }
            self.proof_fuel = 0;
            false
        }
    }

    pub(super) fn proof_argument(&self, path: &[String]) -> Option<&Argument> {
        let [name] = path else { return None };
        self.proof_frames.last()?.args.get(name)
    }

    pub(super) fn expand_proof_argument(&mut self, path: &[String], span: Span) -> Expr {
        let cost = self.proof_argument(path).expect("known argument").cost;
        if !self.spend_proof_node(cost, span) {
            return error_expr(span);
        }
        self.proof_argument(path)
            .expect("known argument")
            .value
            .clone()
    }

    pub(super) fn proof_call(
        &mut self,
        target: &ast::Expr,
        args: &[ast::Expr],
        marker: AllocationEffect,
        span: Span,
    ) -> Expr {
        let E::Path(path) = &target.kind else {
            return error_expr(span);
        };
        if marker != AllocationEffect::Free {
            self.error(
                "HUE-T012",
                "allocation-capable calls are unavailable in proofs",
                span,
            );
            return error_expr(span);
        }
        if let [name] = path.as_slice() {
            if name == "old" {
                return self.old_value(args, span);
            }
            use ir::MemoryPredicate as Predicate;
            let primitive = match name.as_str() {
                "Allocated" => Some(Predicate::Allocated),
                "Aligned" => Some(Predicate::Aligned),
                "Readable" => Some(Predicate::Readable),
                "Writable" => Some(Predicate::Writable),
                "Initialized" => Some(Predicate::Initialized),
                "Uninitialized" => Some(Predicate::Uninitialized),
                "Disjoint" => Some(Predicate::Disjoint),
                "SamePlace" => Some(Predicate::SamePlace),
                "SameInstance" => Some(Predicate::SameInstance),
                "CopiedFrom" => Some(Predicate::CopiedFrom),
                "WritesOnly" => Some(Predicate::WritesOnly),
                _ => None,
            };
            if let Some(primitive) = primitive {
                return self.memory_predicate(primitive, args, span);
            }
        }
        if self.path_local(path).is_some() || self.proof_argument(path).is_some() {
            self.error(
                "HUE-T012",
                "proof calls require a named specification or pure function",
                span,
            );
            return error_expr(span);
        }
        self.used_proof_call = true;
        let module = self.proof_scope_module();
        let project = self.project;
        if let Some((name, family)) = path.split_last() {
            let standard = project.lookup_standard(module, family);
            let vector = standard == Some(StandardItem::Simd)
                && matches!(name.as_str(), "extract" | "extract_or");
            let mask = standard == Some(StandardItem::SimdMask)
                && matches!(name.as_str(), "test" | "test_or");
            if vector || mask {
                self.type_refs
                    .insert(family.to_vec(), TypeDependency::Standard(standard.unwrap()));
                return self.simd_lane_call(name, args, mask, span);
            }
            if standard==Some(StandardItem::SimdMask) && super::mask_order_arity(name).is_some(){
                self.type_refs.insert(family.to_vec(),TypeDependency::Standard(StandardItem::SimdMask));
                return self.mask_order_call(name,args,span);
            }
            if standard == Some(StandardItem::SimdMask)
                && matches!(
                    name.as_str(),
                    "first_set" | "last_set" | "to_bitmask" | "any" | "all"
                )
            {
                self.type_refs.insert(
                    family.to_vec(),
                    TypeDependency::Standard(StandardItem::SimdMask),
                );
                let [arg] = args else {
                    self.error("HUE-T008", "mask summary requires one mask", span);
                    return error_expr(span);
                };
                let value = self.expression(arg, None);
                if !matches!(value.ty, Type::SimdMask(..)) {
                    self.error("HUE-T015", "expected SIMD mask", span);
                    return error_expr(span);
                }
                use ir::SimdOp;
                let (op, ty) = match name.as_str() {
                    "first_set" => (SimdOp::MaskFirstSet, Type::Option(Box::new(Type::USIZE))),
                    "last_set" => (SimdOp::MaskLastSet, Type::Option(Box::new(Type::USIZE))),
                    "to_bitmask" => (SimdOp::MaskToBitmask, Type::USIZE),
                    "any" => (SimdOp::MaskAny, Type::Bool),
                    _ => (SimdOp::MaskAll, Type::Bool),
                };
                return ex(K::Simd(op, vec![value]), ty, span);
            }
        }
        let (definition, module, origin, params, count, ret, body) = if let Some(id) =
            project.lookup_proof(module, path)
        {
            let entry = &project.proofs[id];
            if entry.lemma.is_some() {
                self.error(
                    "HUE-T012",
                    "apply a verified contract with a standalone `#[assert(Name(...))];`",
                    span,
                );
                return error_expr(span);
            }
            let Some(body) = SymbolicBody::of(&entry.function) else {
                return error_expr(span);
            };
            (
                Definition::Proof(id),
                entry.module,
                entry.span,
                parameters(project, self.record_types, id, self.errors),
                entry.function.generics.len(),
                proof_result(project, self.record_types, id, self.errors),
                body,
            )
        } else if let Ok(id) = project.lookup_function(module, path) {
            let entry = &project.functions[id];
            let f = &entry.function;
            let signature = &self.signatures[id];
            let body = match (f.body.stmts.as_slice(), &f.body.tail) {
                ([], Some(tail)) => Some(tail.as_ref()),
                (
                    [
                        ast::Stmt {
                            kind: S::Return(Some(value)),
                            ..
                        },
                    ],
                    None,
                ) => Some(value),
                _ => None,
            };
            let Some(body) = body.filter(|_| {
                f.foreign.is_none()
                    && f.allocation == AllocationEffect::Free
                    && entry.trait_contract.is_none()
                    && f.requires.is_empty()
                    && f.ensures.is_empty()
            }) else {
                self.error("HUE-T012", "proof helpers must be allocation-free, contract-free functions with a single pure expression", span);
                return error_expr(span);
            };
            (
                Definition::Function(id),
                entry.module,
                entry.span,
                signature.params.clone(),
                signature.type_params,
                signature.ret.clone(),
                SymbolicBody::Expression(body),
            )
        } else {
            let message = if path.as_slice() == ["disjoint"] {
                "disjoint storage proofs need tracked pointer provenance and verified storage ranges; use Disjoint with explicit element counts".into()
            } else {
                format!(
                    "no visible specification predicate or pure function '{}'",
                    path.join("::")
                )
            };
            self.error("HUE-T012", message, span);
            return error_expr(span);
        };
        if self.proof_stack.contains(&definition) || self.proof_stack.len() >= 32 {
            self.error(
                "HUE-T020",
                "recursive or too deeply nested specification call",
                span,
            );
            return error_expr(span);
        }
        if params.len() != args.len() {
            self.error(
                "HUE-T008",
                format!(
                    "expected {} proof argument(s), found {}",
                    params.len(),
                    args.len()
                ),
                span,
            );
            return error_expr(span);
        }
        let mut types = vec![None; count];
        let mut bindings = BTreeMap::new();
        for (param, actual) in params.iter().zip(args) {
            let before = self.proof_fuel;
            let hint = generics::substitute(&param.ty, &|index| types[index].clone());
            let value = self.expression(actual, hint.as_ref());
            if value.ty == Type::Error {
                return error_expr(span);
            }
            if !generics::infer_parameter(&param.ty, &value.ty, &mut types) {
                self.error(
                    "HUE-T015",
                    format!(
                        "proof argument '{}' has incompatible type {}",
                        param.name, value.ty
                    ),
                    actual.span,
                );
                return error_expr(span);
            }
            let Some(ty) = generics::substitute(&param.ty, &|index| types[index].clone()) else {
                return error_expr(span);
            };
            let value = self.coerce(value, &ty);
            bindings.insert(
                param.name.clone(),
                Argument {
                    value,
                    cost: 1 + before - self.proof_fuel,
                },
            );
        }
        let Some(ret) = generics::substitute(&ret, &|index| types[index].clone())
            .filter(|_| types.iter().all(Option::is_some))
        else {
            self.error(
                "HUE-T015",
                "cannot infer all specification type arguments",
                span,
            );
            return error_expr(span);
        };
        let previous_module = self.proof_module.replace(module);
        self.proof_frames.push(Frame {
            binder_base: self.proof_binders.len(),
            args: bindings,
        });
        self.proof_stack.push(definition);
        let before = self.errors.len();
        let mut result = body.lower(self, &ret);
        self.proof_stack.pop();
        self.proof_frames.pop();
        self.proof_module = previous_module;
        for error in &mut self.errors[before..] {
            error.related.push(Related {
                span,
                message: "Specification applied here".into(),
            });
            error.related.push(Related {
                span: origin,
                message: "Specification defined here".into(),
            });
        }
        result.span = span;
        result
    }

    fn memory_predicate(
        &mut self,
        predicate: ir::MemoryPredicate,
        args: &[ast::Expr],
        span: Span,
    ) -> Expr {
        use ir::MemoryPredicate as P;
        if predicate == P::WritesOnly {
            if args.len() != 2 && args.len() != 3 {
                self.error(
                    "HUE-T008",
                    "WritesOnly expects a writable slice or initialized prefix and one or two indices",
                    span,
                );
                return error_expr(span);
            }
            let ordinary = self.project.functions.get(self.id).is_some_and(|entry| {
                entry.function.kind == ast::FunctionKind::Runtime
                    && entry.function.foreign.is_none()
                    && entry.trait_contract.is_none()
            });
            if !self.direct_postcondition
                || !ordinary
                || self.result_override.is_some()
                || !self.proof_frames.is_empty()
            {
                self.error(
                    "HUE-T012",
                    "WritesOnly is only valid as a direct postcondition of an ordinary Hue function",
                    span,
                );
                return error_expr(span);
            }
            let Some((storage, owner, prefix)) = self.direct_writable_storage(&args[0]) else {
                self.error(
                    "HUE-T012",
                    "WritesOnly needs a writable slice parameter or the initialized array field of a mutable record reference parameter",
                    args[0].span,
                );
                return error_expr(span);
            };
            let mut values = Vec::with_capacity(args.len());
            values.push(storage);
            for arg in &args[1..] {
                let Some(index) = self.direct_writes_only_index(arg).or_else(|| {
                    prefix?;
                    let candidate = self.expression(arg, Some(&Type::USIZE));
                    let from_row = matches!(&candidate.kind, K::Old {
                        parameter, element: Some(_), fields, ..
                    } if *parameter == owner && fields.len() == 1 && candidate.ty == Type::USIZE);
                    (candidate.entry_frontier(owner, prefix) || from_row).then_some(candidate)
                }) else {
                    self.error(
                        "HUE-T012",
                        "WritesOnly needs a usize parameter, non-negative literal, the same prefix's old length or a usize field of an entry row in this record",
                        arg.span,
                    );
                    return error_expr(span);
                };
                values.push(index);
            }
            return ex(K::MemoryPredicate(predicate, values), Type::Bool, span);
        }
        if predicate == P::CopiedFrom {
            if args.len() != 2 {
                self.error(
                    "HUE-T008",
                    "CopiedFrom expects a result or element and an entry snapshot",
                    span,
                );
                return error_expr(span);
            }
            let values: Vec<_> = args.iter().map(|arg| self.expression(arg, None)).collect();
            if values.iter().any(|value| value.ty == Type::Error) {
                return error_expr(span);
            }
            let source = &values[1];
            let valid_source = match &source.kind {
                K::Old {
                    element: Some(_), ..
                } => true,
                K::Old {
                    deref: false,
                    fields,
                    element: None,
                    ..
                } => {
                    fields.is_empty()
                        && generics::supported_argument(&source.ty)
                        && self.result_override.is_none()
                        && self.project.functions[self.id].function.foreign.is_none()
                }
                _ => false,
            };
            if !valid_source {
                self.error(
                    "HUE-T012",
                    "CopiedFrom requires old(items[index]) or old(value) for a Copy parameter",
                    args[1].span,
                );
                return error_expr(span);
            }
            if !matches!(values[0].kind, K::Local(usize::MAX))
                && self.direct_element_access(&values[0], true).is_none()
            {
                self.error(
                    "HUE-T012",
                    "CopiedFrom needs the result, a direct slice element or an initialized prefix element as its first operand",
                    args[0].span,
                );
                return error_expr(span);
            }
            if values[0].ty != values[1].ty {
                self.error(
                    "HUE-T004",
                    "CopiedFrom operands must have the same Copy element type",
                    span,
                );
                return error_expr(span);
            }
            return ex(K::MemoryPredicate(predicate, values), Type::Bool, span);
        }
        let pointer_positions: &[usize] = match (predicate, args.len()) {
            (P::Allocated | P::Aligned, 1)
            | (P::Readable | P::Writable | P::Initialized | P::Uninitialized, 2) => &[0],
            (P::Disjoint, 4) => &[0, 2],
            (P::Disjoint, 6) => &[0, 3],
            (P::SamePlace | P::SameInstance, 2) => &[0, 1],
            _ => {
                self.error(
                    "HUE-T008",
                    "wrong argument count for memory predicate",
                    span,
                );
                return error_expr(span);
            }
        };
        let mut values = Vec::with_capacity(args.len());
        for (position, arg) in args.iter().enumerate() {
            let pointer = pointer_positions.contains(&position);
            let value = self.expression(arg, (!pointer).then_some(&Type::USIZE));
            if pointer
                && !matches!(
                    value.ty,
                    Type::Ptr { .. } | Type::RawPtr { .. } | Type::Error
                )
            {
                self.error(
                    "HUE-T004",
                    "memory predicates need a typed reference or raw pointer",
                    arg.span,
                );
                return error_expr(span);
            }
            values.push(value);
        }
        if matches!(predicate, P::SamePlace | P::SameInstance)
            && values.iter().all(|value| value.ty != Type::Error)
        {
            let valid = values.iter().all(|value| {
                let Type::Ptr { inner, .. } = &value.ty else {
                    return false;
                };
                crate::layout::value(inner).is_some()
                    && !matches!(inner.as_ref(), Type::Slice(_) | Type::Str | Type::CStr)
            });
            let same = matches!((&values[0].ty, &values[1].ty),
                (Type::Ptr { inner: left, .. }, Type::Ptr { inner: right, .. })
                    if left == right);
            if !valid || !same {
                self.error(
                    "HUE-T004",
                    "same-place predicates need two safe references to the same sized type",
                    span,
                );
                return error_expr(span);
            }
        }
        ex(K::MemoryPredicate(predicate, values), Type::Bool, span)
    }

    fn direct_writable_storage(
        &mut self,
        argument: &ast::Expr,
    ) -> Option<(Expr, usize, Option<ir::PrefixPath>)> {
        if !matches!(argument.kind, E::Path(_) | E::Field(..)) {
            return None;
        }
        // Lower the real field access so visibility and its cache dependencies
        // apply in a contract exactly as they do in the function body.
        let storage = self.expression(argument, None);
        let (owner, prefix) = self.direct_element_storage(&storage, true)?;
        Some((storage, owner, prefix))
    }

    fn direct_writes_only_index(&mut self, argument: &ast::Expr) -> Option<Expr> {
        match &argument.kind {
            E::Int(_) => {
                let value = self.expression(argument, Some(&Type::USIZE));
                (value.ty == Type::USIZE).then_some(value)
            }
            E::Path(path) => {
                let parameter = self.path_local(path)?;
                if parameter == usize::MAX {
                    return None;
                }
                let local = self.signatures.get(self.id)?.params.get(parameter)?;
                (local.ty == Type::USIZE).then(|| self.local(parameter, argument.span))
            }
            _ => None,
        }
    }

    // A slice is its own view. An inline array is admissible only through
    // the record's declared prefix, whose live length is a sibling field.
    fn direct_element_storage(
        &self,
        base: &Expr,
        writing: bool,
    ) -> Option<(usize, Option<ir::PrefixPath>)> {
        let (reference, path) = match &base.kind {
            K::Local(_) => (base, None),
            K::Field(..) => {
                let (pointer, path) = base.prefix_data()?;
                (pointer, Some(path))
            }
            _ => return None,
        };
        let K::Local(parameter) = reference.kind else {
            return None;
        };
        let ty = &self.signatures.get(self.id)?.params.get(parameter)?.ty;
        let Type::Ptr { mutable, inner } = ty else {
            return None;
        };
        if &reference.ty != ty || writing && !*mutable {
            return None;
        }
        match (inner.as_ref(), path) {
            (Type::Slice(element), None) if generics::supported_argument(element) => {
                Some((parameter, None))
            }
            (Type::Record(_), Some(prefix)) => {
                let Type::Inline(element, _) = &base.ty else {
                    return None;
                };
                generics::supported_argument(element).then_some((parameter, Some(prefix)))
            }
            _ => None,
        }
    }

    // Use only original parameter bindings for both entry and exit
    // indices. The verifier checks representability and bounds at each use.
    fn direct_element_access(&self, value: &Expr, destination: bool) -> Option<usize> {
        let K::Index(base, index) = &value.kind else {
            return None;
        };
        if index.ty != Type::USIZE {
            return None;
        }
        let (parameter, prefix) = self.direct_element_storage(base, false)?;
        let params = &self.signatures.get(self.id)?.params;
        if destination && index.entry_frontier(parameter, prefix) {
            return Some(parameter);
        }
        // A repair can move the observed value to a different row. Resolve
        // the inverse entry at exit, never against the pre-call mapping.
        // Both array reads still need separate bounds and live-prefix proofs.
        if destination
            && prefix.is_some()
            && let K::Index(inverse, slot) = &index.kind
            && let Some((owner, Some(_))) = self.direct_element_storage(inverse, false)
            && owner == parameter
            && let K::Field(key, _) = &slot.kind
            && let K::Local(id) = key.kind
            && params
                .get(id)
                .is_some_and(|p| p.ty == key.ty && p.ty.is_copy())
            && slot.ty == Type::USIZE
        {
            return Some(parameter);
        }
        match &index.kind {
            K::Int(_) => Some(parameter),
            K::Local(id) if params.get(*id)?.ty == Type::USIZE => Some(parameter),
            K::Binary(BinOp::Sub, left, right) if matches!(right.kind, K::Int(amount) if amount > 0) =>
            {
                let live_length = match (&left.kind, prefix) {
                    (K::Len(array), None) => matches!(array.kind, K::Local(id) if id == parameter),
                    (K::Field(owner, field), Some(p)) if *field == p.prefix.len => {
                        matches!(owner.prefix_owner(), Some((pointer, path))
                            if path == p && matches!(pointer.kind, K::Local(id) if id == parameter))
                    }
                    _ => false,
                };
                live_length.then_some(parameter)
            }
            _ => None,
        }
    }

    fn old_value(&mut self, args: &[ast::Expr], span: Span) -> Expr {
        let candidate = (|| {
            if (!self.result_visible && self.result_override.is_none())
                || !self.proof_frames.is_empty()
            {
                return None;
            }
            let [argument] = args else { return None };
            let value = self.expression(argument, None);
            if value.ty == Type::Error {
                return Some(error_expr(span));
            }
            // Capture the complete, independently bounds-checked row. A
            // projection names its original field even after a replacement.
            if self.result_override.is_none()
                && self.project.functions[self.id].function.foreign.is_none()
                && let K::Field(row, field) = &value.kind
                && matches!(&row.ty, Type::Record(r)
                    if row.ty.is_copy() && !r.is_enum_type()
                        && r.fields.iter().all(|f| matches!(f.ty, Type::Int(_))))
                && let Some(parameter) = self.direct_element_access(row, false)
            {
                return Some(ex(
                    K::Old {
                        parameter,
                        deref: false,
                        fields: vec![*field],
                        element: Some(row.clone()),
                    },
                    value.ty,
                    span,
                ));
            }
            if self.result_override.is_none()
                && self.project.functions[self.id].function.foreign.is_none()
                && let Some(parameter) = self.direct_element_access(&value, false)
            {
                let ty = value.ty.clone();
                return Some(ex(
                    K::Old {
                        parameter,
                        deref: false,
                        fields: Vec::new(),
                        element: Some(Box::new(value)),
                    },
                    ty,
                    span,
                ));
            }
            if let K::Static(storage) = value.kind {
                if storage.mutable
                    && self.project.functions[self.id]
                        .function
                        .name
                        .starts_with(crate::resolve::TASK_BODY_PREFIX)
                {
                    self.error(
                        "HUE-A003",
                        "A task postcondition cannot snapshot a mutable static across a suspension",
                        span,
                    );
                    return Some(error_expr(span));
                }
                return Some(ex(K::OldStatic(storage), value.ty, span));
            }
            let copy_parameter = self.result_override.is_none()
                && self.project.functions[self.id].function.foreign.is_none()
                && matches!(value.kind, K::Local(_))
                && generics::supported_argument(&value.ty);
            if !copy_parameter
                && !matches!(
                    value.ty,
                    Type::Int(_) | Type::Bool | Type::Char | Type::Unit
                )
            {
                return None;
            }
            let mut fields = Vec::new();
            let mut base = &value;
            while let K::Field(parent, index) = &base.kind {
                fields.push(*index);
                base = parent;
            }
            let (base, deref) = match &base.kind {
                K::Deref(pointer) if matches!(pointer.ty, Type::Ptr { .. }) => {
                    (pointer.as_ref(), true)
                }
                _ => (base, false),
            };
            let K::Local(parameter) = base.kind else {
                return None;
            };
            if self.result_override.is_some() {
                self.locals.get(parameter)?;
            } else {
                self.signatures[self.id].params.get(parameter)?;
            }
            fields.reverse();
            Some(ex(
                K::Old {
                    parameter,
                    deref,
                    fields,
                    element: None,
                },
                value.ty,
                span,
            ))
        })();
        candidate.unwrap_or_else(|| {
            self.error("HUE-T012", "old(...) needs a postcondition and a scalar input, static, scalar referent or field, or a direct slice or initialized prefix indexed by a usize parameter, literal, or its live length minus a positive literal", span);
            error_expr(span)
        })
    }
}
