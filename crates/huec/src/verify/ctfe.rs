use super::{Checked, Checker, Contents, HeapPolicy, State, Value, local_root, scalar_expression};
use crate::{
    diag::{Diagnostic, Related, Span},
    ir::{Expr, ExprKind as E, Function, InstrKind, Signature, Terminator, Type},
    syntax::BinOp,
};
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

const MAX_FUEL: usize = 10_000;
const MAX_CALL_DEPTH: usize = 32;
const MAX_FRAME_LOCALS: usize = 4_096;
const MAX_CONCRETE_INSTANCES: usize = 256;

#[derive(Default)]
pub(crate) struct StageCache {
    entries: HashMap<Span, CachedSite>,
}

impl StageCache {
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

struct CachedSite {
    original: Expr,
    folded: Expr,
    dependencies: Vec<(usize, Arc<Function>)>,
}

struct Pass<'a> {
    functions: &'a [Arc<Function>],
    signatures: &'a [Signature],
    project: &'a crate::resolve::Project,
    previous: StageCache,
    current: StageCache,
    errors: &'a mut Vec<Diagnostic>,
    gpu_artifacts: HashMap<(usize,u32,bool,bool,bool,bool),Result<Arc<[u8]>,String>>,
}

pub(crate) fn fold_staged(
    functions: Vec<Arc<Function>>,
    signatures: &[Signature],
    project: &crate::resolve::Project,
    cache: &mut StageCache,
    errors: &mut Vec<Diagnostic>,
) -> Vec<Arc<Function>> {
    if functions.iter().all(|f| !f.has_staging) {
        cache.entries.clear();
        return functions;
    }
    let mut pass = Pass {
        functions: &functions,
        signatures,
        project,
        previous: std::mem::take(cache),
        current: StageCache::default(),
        errors,
        gpu_artifacts:HashMap::new(),
    };
    let folded = functions
        .iter()
        .map(|function| {
            if !function.has_staging {
                return Arc::clone(function);
            }
            let mut function = function.as_ref().clone();
            for block in &mut function.blocks {
                for instruction in &mut block.instructions {
                    match &mut instruction.kind {
                        InstrKind::Live(_, Some(value))
                        | InstrKind::Eval(value)
                        | InstrKind::Assert(value)
                        | InstrKind::AssertProof(value)
                        | InstrKind::Trust(value, _)
                        | InstrKind::UncheckedRead(_, value, _)
                        | InstrKind::Destroy(value) => pass.fold(value),
                        InstrKind::Store { place, value, .. } => {
                            pass.fold(place);
                            pass.fold(value);
                        }
                        InstrKind::Live(_, None)
                        | InstrKind::End(_)
                        | InstrKind::ApplyContract { .. }
                        | InstrKind::AssertMethodCoverage(_) => {}
                    }
                }
                match &mut block.end {
                    Terminator::Branch { condition, .. } | Terminator::Return(condition) => {
                        pass.fold(condition);
                    }
                    Terminator::Goto(_)
                    | Terminator::Unreachable
                    | Terminator::RequirementFailed => {}
                }
            }
            function.summarize();
            Arc::new(function)
        })
        .collect();
    *cache = pass.current;
    folded
}

impl Pass<'_> {
    fn fold(&mut self, expr: &mut Expr) {
        match &mut expr.kind {
            E::Comptime(_) | E::ComptimeBlock(_) => self.fold_site(expr),
            E::GpuKernelArtifact(request)=>{
                // Extended-width resident maps have a distinct storage ABI;
                // ordinary 32-bit convenience/resident requests still share.
                let packed=request.resident&&self.signatures.get(request.function).is_some_and(|s|
                    matches!(s.ret,crate::ir::Type::Int(crate::ir::Int{bits:16|64,..})));
                let key=(request.function,request.width,packed,request.packed8,request.f16_bits,request.wide128);
                let bytes=if let Some(bytes)=self.gpu_artifacts.get(&key){bytes.clone()}
                    else if self.gpu_artifacts.len()>=32 {Err("GPU artifact budget exceeds 32 kernels".into())}
                    else {
                        let result=self.functions.get(request.function).filter(|f|f.id==request.function)
                            .ok_or_else(||"GPU kernel identity missing".to_string())
                            .and_then(|f|crate::shader::hue_map_ir::artifact(f,self.signatures,request.width,&self.project.shader_backend,packed,request.packed8,request.f16_bits,request.wide128,self.functions,self.project))
                            .and_then(|bytes|{
                                let total=self.gpu_artifacts.values().filter_map(|x|x.as_ref().ok()).map(|x|x.len()).sum::<usize>();
                                if bytes.len()>(64*1024*1024usize).saturating_sub(total){
                                    return Err("GPU artifact byte budget exceeded".into());
                                }
                                Ok(Arc::<[u8]>::from(bytes))
                            });
                        self.gpu_artifacts.insert(key,result.clone());result
                    };
                match bytes{Ok(bytes)=>expr.kind=E::AssetBytes(bytes),Err(err)=>self.errors.push(Diagnostic::error("HUE-R014",err,expr.span))}
            },
            E::Some(value)
            | E::Shared(_, value)
            | E::RawIsNull(value)
            | E::RawToRef { pointer: value, .. }
            | E::Alloc(value)
            | E::Deref(value)
            | E::Neg(value)
            | E::IntCast(value)
        | E::EnumRetype(value)
            | E::Not(value)
            | E::Len(value)
            | E::DataCapacity(value)
            | E::DataPop(value)
        | E::DataClear(value)
            | E::Inner(value)
            | E::Slice(value)
            | E::CopySlice(value)
            | E::StringFromBytes(value)
            | E::Borrow { place: value, .. } => self.fold(value),
            E::PackTraitRef { reference, .. } => self.fold(reference),
            E::PackTraitOwner { owner, .. }
            | E::PackTraitInline { value: owner, .. }
            | E::BorrowTraitOwner(owner)
            | E::BorrowTraitInline(owner)
            | E::TraitOwnerData(owner) => self.fold(owner),
            E::Field(base, _) => self.fold(base),
            E::InlineC(block) => {
                for argument in &mut block.arguments {
                    self.fold(argument);
                }
            }
            E::Record(fields) => {
                for (_, value) in fields {
                    self.fold(value);
                }
            }
            E::FillArray(left,right)
            | E::Binary(_, left, right)
            | E::ArithmeticFits(_, left, right)
            | E::IntBits(_, left, right)
            | E::Index(left, right)
            | E::Push(left, right)
            | E::DataTruncate(left,right)
            | E::DataRemove(left,right)
            | E::TryPush(left, right)
            | E::PushWithinCapacity(left, right)
            | E::DataPush {
                array: left,
                item: right,
                ..
            }
            | E::RawInit {
                pointer: left,
                value: right,
            } => {
                self.fold(left);
                self.fold(right);
            }
            E::Subslice { base, start, end } => {
                self.fold(base);
                self.fold(start);
                self.fold(end);
            }
            E::CallIndirect(target, args, _)
            | E::CallTrait {
                receiver: target,
                args,
                ..
            } => {
                self.fold(target);
                for argument in args {
                    self.fold(argument);
                }
            }
            E::Call(_, args, _, _)
            | E::Array(args)
            | E::HeapArray(args)
            | E::DataArray(args)
            | E::Slots(_, args)
            | E::Simd(_, args)
            | E::HashMap(_, args)
            | E::OwnedString(_, args)
            | E::MemoryPredicate(_, args) => {
                for arg in args {
                    self.fold(arg);
                }
            }
            E::Quantified {
                start,
                end,
                predicate,
                ..
            } => {
                self.fold(start);
                self.fold(end);
                self.fold(predicate);
            }
            E::Ghost {
                bindings,
                condition,
            } => {
                for (_, initializer) in bindings {
                    self.fold(initializer);
                }
                self.fold(condition);
            }
            E::Int(_)
            | E::Bool(_)
            | E::Char(_)
            | E::Text(_) | E::AssetBytes(_)
            | E::None
            | E::Unit
            | E::Local(_)
            | E::Static(_)
            | E::OldStatic(_)
            | E::Old { .. }
            | E::FunctionRef(_)
            | E::Error => {}
        }
    }

    fn fold_site(&mut self, expr: &mut Expr) {
        let key = expr.span;
        if let Some(cached) = self.current.entries.get(&key)
            && cached.original == *expr
        {
            *expr = cached.folded.clone();
            return;
        }
        if let Some(cached) = self.previous.entries.remove(&key)
            && cached.original == *expr
            && cached.dependencies.iter().all(|(id, previous)| {
                self.functions
                    .get(*id)
                    .is_some_and(|current| Arc::ptr_eq(previous, current) || previous == current)
            })
        {
            *expr = cached.folded.clone();
            self.current.entries.insert(key, cached);
            return;
        }

        let mut checker = Checker {
            signatures: self.signatures,
            verified_callees: &[],
            declared_interfaces: false,
            concrete_body: false,
            subset_read_helper: false,
            track_statics: false,
            assume_allocation_success: false,
            heap: HeapPolicy::Hosted,
            allocator: crate::ir::AllocatorMode::Inherit,
            body_effect: crate::syntax::AllocationEffect::Free,
            declaration: expr.span,
            locals: &[],
            permission_frame: None,
            trait_memory_frame:false,
            write_limits: Vec::new(),
            write_paths: None,
            report: Default::default(),
            emitted: BTreeSet::new(),
            established: BTreeSet::new(),
            reached_calls: BTreeSet::new(),
            range_observer: None,
            proving_assertion: true,
            quantified_steps: 0,
            quantified_counterexample: None,
            stage: Some(Run {
                functions: self.functions,
                project: self.project,
                fuel: MAX_FUEL,
                depth: 0,
                dependencies: BTreeSet::new(),
                concrete_instances: HashMap::new(),
            }),
        };
        let result = checker.eval(&mut State::new(0), expr);
        if let Ok(result) = result
            && let Some(folded) = scalar_expression(result, &expr.ty, expr.span)
        {
            let dependencies = checker
                .stage
                .unwrap()
                .dependencies
                .into_iter()
                .map(|id| (id, Arc::clone(&self.functions[id])))
                .collect();
            let original = std::mem::replace(expr, folded.clone());
            self.current.entries.insert(
                key,
                CachedSite {
                    original,
                    folded,
                    dependencies,
                },
            );
            return;
        }
        if checker.report.diagnostics.is_empty() {
            checker.stage_error(
                "HUE-C003",
                "compile-time expression did not produce a constant",
                key,
            );
        }
        for diagnostic in &mut checker.report.diagnostics {
            if diagnostic.span != key {
                diagnostic.related.push(Related {
                    span: key,
                    message: "Compile-time evaluation requested here".into(),
                });
            }
        }
        self.errors.extend(checker.report.diagnostics);
    }
}

pub(super) struct Run<'a> {
    functions: &'a [Arc<Function>],
    project: &'a crate::resolve::Project,
    fuel: usize,
    depth: usize,
    dependencies: BTreeSet<usize>,
    concrete_instances: HashMap<(usize, Vec<Type>), Arc<Function>>,
}

impl<'a> Checker<'a> {
    pub(super) fn stage_error(&mut self, code: &str, message: impl Into<String>, span: Span) {
        self.report
            .diagnostics
            .push(Diagnostic::error(code, message, span));
    }

    fn stage_tick(&mut self, span: Span) -> Checked<()> {
        let run = self
            .stage
            .as_mut()
            .expect("evaluation requires a stage context");
        if let Some(remaining) = run.fuel.checked_sub(1) {
            run.fuel = remaining;
            return Ok(());
        }
        let mut error = Diagnostic::error(
            "HUE-C004",
            "compile-time evaluation exhausted its step budget",
            span,
        );
        error
            .known
            .push(format!("The evaluation used {MAX_FUEL} steps."));
        error.help.push("Reduce recursion or iteration, split the computation, or evaluate it during normal execution.".into());
        self.report.diagnostics.push(error);
        Err(())
    }

    fn check_staged_effect_closer(&mut self,id:usize,span:Span)->Checked<()> {
        let Some(&closer)=self.signatures.get(id).and_then(|s|s.unavailable_effect_closers.first()) else{return Ok(())};
        let run=self.stage.as_ref().expect("evaluation requires a stage context");
        let message=run.project.unavailable_provider_message(closer)
            .unwrap_or_else(||"BorrowHandle closing provider is unavailable during compile-time evaluation".into());
        let mut diagnostic=Diagnostic::error("HUE-C003",message,span);
        diagnostic.related.push(Related{span:self.signatures[id].declaration,message:"wrapper names an unavailable BorrowHandle closer".into()});
        if let Some(declaration)=run.project.unavailable_provider_explicit_span(closer) {
            diagnostic.related.push(Related{span:declaration,message:"selected provider explicitly marks this method unavailable".into()});
        }
        self.report.diagnostics.push(diagnostic);
        Err(())
    }

    pub(super) fn check_staged_expression(&mut self, state: &State, expr: &Expr) -> Checked<()> {
        self.stage_tick(expr.span)?;
        if let E::Call(id,..)=&expr.kind {self.check_staged_effect_closer(*id,expr.span)?;}
        let foreign = match &expr.kind {
            E::Call(id, ..) => self.signatures[*id].foreign.is_some(),
            E::InlineC(_) => true,
            _ => false,
        };
        if foreign {
            self.stage_error(
                "HUE-C001",
                "foreign calls are unavailable during compile-time evaluation",
                expr.span,
            );
            return Err(());
        }
        if !staged_type(&expr.ty)
            || matches!(&expr.kind, E::Call(_, _, _, types) if types.iter().any(|ty| !staged_type(ty)))
            || matches!(&expr.kind, E::Index(base, _) | E::Len(base) if !matches!(base.ty, Type::Inline(..)) || !staged_type(&base.ty) || local_value_root(base).is_none())
            || matches!(&expr.kind, E::Field(base, _) if !matches!(base.ty, Type::Record(..)) || !staged_type(&base.ty) || (local_value_root(base).is_none() && !matches!(&base.ty, Type::Record(record) if record.enum_payloads.is_some())))
            || matches!(&expr.kind,E::Simd(op,args) if !staged_scalar_float(*op,args))
            || matches!(
                expr.kind,
                E::Borrow { .. }
                    | E::Alloc(_)
                    | E::Deref(_)
                    | E::Subslice { .. }
                    | E::CallIndirect(..)
                    | E::PackTraitRef { .. }
                    | E::PackTraitOwner { .. }
                    | E::BorrowTraitOwner(_)
                    | E::PackTraitInline { .. }
                    | E::BorrowTraitInline(_)
                    | E::TraitOwnerData(_)
                    | E::CallTrait { .. }
                    | E::Text(_) | E::AssetBytes(_) | E::GpuKernelArtifact(_)
                    | E::Push(..)
                    | E::TryPush(..)
                    | E::PushWithinCapacity(..)
                    | E::DataPush { .. }
                    | E::DataPop(_)
                    | E::DataClear(_)
                    | E::DataTruncate(..)
                    | E::DataRemove(..)
                    | E::DataCapacity(_)
                    | E::Slots(..)
                    | E::HashMap(..)
                    | E::OwnedString(..)
                    | E::Shared(..)
                    | E::RawIsNull(_)
                    | E::RawToRef { .. }
                    | E::RawInit { .. }
                    | E::MemoryPredicate(..)
                    | E::Slice(_)
                    | E::FillArray(..)
                    | E::CopySlice(_)
                    | E::StringFromBytes(_)
            )
        {
            let mut error = Diagnostic::error(
                "HUE-C001",
                "this operation is unavailable during compile-time evaluation",
                expr.span,
            );
            error.required.push(
                "Bounded scalar, optional, fixed-array, or Copy record/enum values with no pointer, heap, or external effects".into(),
            );
            self.report.diagnostics.push(error);
            return Err(());
        }
        if let Some(id) = local_value_root(expr).or_else(|| match &expr.kind { E::Len(base) => local_value_root(base), _ => None })
            && local_root(state, id).is_none()
        {
            let mut error = Diagnostic::error(
                "HUE-C001",
                "compile-time expression cannot read this runtime local",
                expr.span,
            );
            error.help.push(
                "Move the binding inside the compile-time block or pass a compile-time value."
                    .into(),
            );
            self.report.diagnostics.push(error);
            return Err(());
        }
        Ok(())
    }

    pub(super) fn call_staged(
        &mut self,
        state: &mut State,
        id: usize,
        args: &[Expr],
        types: &[Type],
        span: Span,
    ) -> Checked<Value> {
        self.check_staged_effect_closer(id,span)?;
        let arguments = args
            .iter()
            .map(|arg| self.eval(state, arg))
            .collect::<Checked<Vec<_>>>()?;
        let run = self
            .stage
            .as_mut()
            .expect("evaluation requires a stage context");
        if let Some(message)=run.project.unavailable_provider_message(id) {
            let mut diagnostic=Diagnostic::error("HUE-C003",message,span);
            if let Some(declaration)=run.project.unavailable_provider_explicit_span(id) {
                diagnostic.related.push(Related{span:declaration,message:"selected provider explicitly marks this method unavailable".into()});
            }
            self.report.diagnostics.push(diagnostic);
            return Err(());
        }
        run.dependencies.insert(id);
        let original = Arc::clone(&run.functions[id]);
        if run.depth == MAX_CALL_DEPTH || original.locals.len() > MAX_FRAME_LOCALS {
            self.stage_error(
                "HUE-C004",
                "compile-time evaluation exceeded its call or frame limit",
                span,
            );
            return Err(());
        }
        let function = if types.is_empty() && original.signature.type_params == 0 {
            original
        } else {
            let key = (id, types.to_vec());
            if let Some(function) = run.concrete_instances.get(&key) {
                Arc::clone(function)
            } else {
                if run.concrete_instances.len() == MAX_CONCRETE_INSTANCES {
                    self.stage_error(
                        "HUE-C004",
                        "compile-time evaluation exceeded its concrete generic instance limit",
                        span,
                    );
                    return Err(());
                }
                let Some(function) = instantiate_staged(&original, types) else {
                    self.stage_error("HUE-C001","compile-time generic call requires supported concrete scalar, optional, fixed-array, or Copy record/enum arguments",span);
                    return Err(());
                };
                let function = Arc::new(function);
                run.concrete_instances.insert(key, Arc::clone(&function));
                function
            }
        };
        let start = self.report.diagnostics.len();
        let result = self.execute_staged_function(&function, arguments, span);
        if result.is_err() {
            for diagnostic in &mut self.report.diagnostics[start..] {
                if diagnostic.span != span
                    && !diagnostic.related.iter().any(|entry| entry.span == span)
                {
                    diagnostic.related.push(Related {
                        span,
                        message: format!("Compile-time call to '{}' here", function.signature.name),
                    });
                }
            }
        }
        result
    }

    pub(super) fn execute_staged_function(
        &mut self,
        function: &Function,
        arguments: Vec<Value>,
        span: Span,
    ) -> Checked<Value> {
        let Some(run) = self.stage.as_mut() else {
            self.stage_error(
                "HUE-C002",
                "compile-time block was not staged before verification",
                span,
            );
            return Err(());
        };
        if run.depth == MAX_CALL_DEPTH || function.locals.len() > MAX_FRAME_LOCALS {
            self.stage_error(
                "HUE-C004",
                "compile-time evaluation exceeded its call or frame limit",
                span,
            );
            return Err(());
        }
        if !staged_type(&function.signature.ret)
            || function
                .signature
                .params
                .iter()
                .any(|param| !staged_type(&param.ty))
        {
            let mut error = Diagnostic::error(
                "HUE-C001",
                "this declaration is unavailable during compile-time evaluation",
                span,
            );
            error
                .required
                .push("A function or block with bounded scalar, optional, fixed-array, or Copy record/enum inputs and result".into());
            error.related.push(Related {
                span: function.signature.span,
                message: "Declaration evaluated here".into(),
            });
            self.report.diagnostics.push(error);
            return Err(());
        }
        run.depth += 1;
        let result = self.execute_staged_cfg(function, arguments);
        self.stage.as_mut().unwrap().depth -= 1;
        result
    }

    fn execute_staged_cfg(&mut self, function: &Function, arguments: Vec<Value>) -> Checked<Value> {
        let mut state = State::new(function.locals.len());
        for (id, value) in arguments.iter().enumerate() {
            state.bind(
                id,
                function.signature.params[id].span,
                Contents::Live(value.clone()),
            );
        }
        for condition in &function.signature.requires {
            if !self.assert_condition(
                &mut state,
                condition,
                "compile-time call did not establish its precondition",
            ) {
                return Err(());
            }
        }
        let mut current = 0;
        loop {
            self.stage_tick(function.signature.span)?;
            let block = &function.blocks[current];
            for instruction in &block.instructions {
                self.stage_tick(instruction.span)?;
                let allowed = match &instruction.kind {
                    InstrKind::Live(id, _) => staged_type(&function.locals[*id].ty),
                    InstrKind::Store { place, .. } => {
                        local_value_root(place).is_some() && staged_type(&place.ty)
                    }
                    InstrKind::Destroy(_) => false,
                    _ => true,
                };
                if !allowed {
                    self.stage_error(
                        "HUE-C001",
                        "compile-time code can only change its bounded local values",
                        instruction.span,
                    );
                    return Err(());
                }
            }
            // Use the same invariant-repair batch as runtime verification: adjacent
            // direct stores may temporarily open a record, but no observer or CFG
            // edge may see it until all invariant clauses have been restored.
            self.instructions(&mut state, &block.instructions)?;
            match &block.end {
                Terminator::Goto(next) => current = *next,
                Terminator::Branch { condition, yes, no } => {
                    let Value::Bool(Some(value)) = self.eval(&mut state, condition)? else {
                        self.stage_error(
                            "HUE-C003",
                            "compile-time control flow requires an exact Boolean condition",
                            condition.span,
                        );
                        return Err(());
                    };
                    current = if value { *yes } else { *no };
                }
                Terminator::Return(expr) => {
                    let result = self.eval(&mut state, expr)?;
                    if !function.signature.ensures.is_empty() {
                        let mut post = State::new(arguments.len() + 1);
                        for (id, value) in arguments.into_iter().enumerate() {
                            post.bind(
                                id,
                                function.signature.params[id].span,
                                Contents::Live(value),
                            );
                        }
                        post.bind(
                            function.signature.params.len(),
                            expr.span,
                            Contents::Live(result.clone()),
                        );
                        post.snapshot_parameters(&function.signature);
                        for condition in &function.signature.ensures {
                            if !self.assert_condition(
                                &mut post,
                                condition,
                                "compile-time return did not establish its postcondition",
                            ) {
                                return Err(());
                            }
                        }
                    }
                    return Ok(result);
                }
                Terminator::RequirementFailed => {
                    self.stage_error(
                        "HUE-C003",
                        "compile-time execution failed a runtime requirement",
                        function.signature.span,
                    );
                    return Err(());
                }
                Terminator::Unreachable => {
                    self.stage_error(
                        "HUE-C003",
                        "compile-time execution reached an unreachable control-flow block",
                        function.signature.span,
                    );
                    return Err(());
                }
            }
        }
    }
}

// Keep proof-bearing typed CFG intact. Native instantiation intentionally
// skips proof operands; the compile-time interpreter must still check them.
fn instantiate_staged(original: &Function, types: &[Type]) -> Option<Function> {
    if original.signature.type_params != types.len() || types.iter().any(|t| !staged_type(t)) {
        return None;
    }
    let mut f = original.clone();
    f.signature = crate::generics::instantiate(&f.signature, types);
    f.signature.type_params = 0;
    let replace = |ty: &Type| crate::generics::substitute(ty, &|id| types.get(id).cloned());
    for local in &mut f.locals {
        local.ty = replace(&local.ty)?;
    }
    fn expr(e: &mut Expr, replace: &impl Fn(&Type) -> Option<Type>) -> Result<(), ()> {
        e.ty = replace(&e.ty).ok_or(())?;
        match &mut e.kind {
            E::Call(_, _, _, types) => {
                for t in types {
                    *t = replace(t).ok_or(())?;
                }
            }
            E::Old { element, .. } => {
                if let Some(v) = element {
                    expr(v, replace)?;
                }
            }
            E::Quantified {
                start,
                end,
                predicate,
                ..
            } => {
                expr(start, replace)?;
                expr(end, replace)?;
                expr(predicate, replace)?;
            }
            E::Ghost {
                bindings,
                condition,
            } => {
                for (_, v) in bindings {
                    expr(v, replace)?;
                }
                expr(condition, replace)?;
            }
            E::Comptime(v) => expr(v, replace)?,
            E::ComptimeBlock(_) => return Err(()),
            _ => {}
        }
        crate::ir::runtime_children_mut(e, |v| expr(v, replace))
    }
    for b in &mut f.blocks {
        for i in &mut b.instructions {
            match &mut i.kind {
                InstrKind::Live(_, Some(v))
                | InstrKind::Eval(v)
                | InstrKind::Assert(v)
                | InstrKind::AssertProof(v)
                | InstrKind::Trust(v, _)
                | InstrKind::UncheckedRead(_, v, _)
                | InstrKind::Destroy(v) => expr(v, &replace).ok()?,
                InstrKind::Store { place, value, .. } => {
                    expr(place, &replace).ok()?;
                    expr(value, &replace).ok()?;
                }
                InstrKind::ApplyContract {
                    arguments,
                    guarantees,
                    ..
                } => {
                    for v in arguments.iter_mut().chain(guarantees) {
                        expr(v, &replace).ok()?;
                    }
                }
                _ => {}
            }
        }
        match &mut b.end {
            Terminator::Branch { condition, .. } | Terminator::Return(condition) => {
                expr(condition, &replace).ok()?
            }
            _ => {}
        }
    }
    Some(f)
}

// Stage only the scalar IEEE operations for which the evaluator has exact
// semantics. SIMD vectors, pointer operations and unimplemented intrinsics
// remain rejected, rather than using abstract unknown values in a computation.
fn staged_scalar_float(op:crate::ir::SimdOp,args:&[Expr])->bool{
    use crate::ir::SimdOp::*;
    args.len()==1&&matches!(args[0].ty,Type::CFloat(32|64))&&matches!(op,
        FloatAbs|FloatSqrt|FloatFract|FloatTrunc|FloatFloor|FloatCeil|FloatRound|FloatRoundTiesEven|
        FloatIsNan|FloatIsFinite|FloatIsInfinite|FloatIsSignPositive|FloatIsSignNegative)
}

// No runtime float theorem proving: this is called only in the concrete staged
// interpreter. Use the requested precision for every operation, avoiding an
// f64 intermediate for f32. A computed NaN has target-dependent payload bits,
// so reject it explicitly instead of silently selecting a representation.
pub(super) fn float_binary(op:BinOp,width:u8,a:u64,b:u64)->Option<Value>{
    macro_rules! evaluate {($x:expr,$y:expr)=>{{
        let (x,y)=($x,$y);
        match op{
            BinOp::Eq=>Some(Value::Bool(Some(x==y))),BinOp::Ne=>Some(Value::Bool(Some(x!=y))),
            BinOp::Lt=>Some(Value::Bool(Some(x<y))),BinOp::Le=>Some(Value::Bool(Some(x<=y))),
            BinOp::Gt=>Some(Value::Bool(Some(x>y))),BinOp::Ge=>Some(Value::Bool(Some(x>=y))),
            _=>{let n=match op{BinOp::Add=>x+y,BinOp::Sub=>x-y,BinOp::Mul=>x*y,BinOp::Div=>x/y,_=>return None};
                (!n.is_nan()).then_some(Value::ForeignFloat(Some(n.to_bits() as u64)))}
        }
    }}}
    match width{32=>evaluate!(f32::from_bits(a as u32),f32::from_bits(b as u32)),64=>evaluate!(f64::from_bits(a),f64::from_bits(b)),_=>None}
}
pub(super) fn float_sqrt_fract(width:u8,bits:u64,sqrt:bool)->Option<u64>{
    match width{
        32=>{let x=f32::from_bits(bits as u32);let y=if sqrt{x.sqrt()}else{x.fract()};(!y.is_nan()).then_some(y.to_bits() as u64)},
        64=>{let x=f64::from_bits(bits);let y=if sqrt{x.sqrt()}else{x.fract()};(!y.is_nan()).then_some(y.to_bits())},
        _=>None,
    }
}

// Bound aggregate expansion including nested arrays, even zero-length shapes.
const MAX_STAGED_VALUE_NODES: usize = 1024;
fn staged_type(ty: &Type) -> bool {
    fn size(ty: &Type, budget: usize) -> Option<usize> {
        if budget == 0 { return None; }
        match ty {
            Type::Int(_) | Type::Bool | Type::Char | Type::Unit | Type::CFloat(32|64) => Some(1),
            Type::Option(inner) => size(inner, budget - 1)?.checked_add(1),
            Type::Inline(inner, n) => {
                let element = size(inner, budget - 1)?;
                let total = element.checked_mul(*n)?.checked_add(1)?;
                (total <= budget).then_some(total)
            }
            Type::Record(record) if ty.is_copy() && record.prefix.is_none() && !record.scheduled_task => {
                let mut total = 1;
                for field in &record.fields {
                    total += size(&field.ty, budget.checked_sub(total)?)?;
                }
                Some(total)
            }
            _ => None,
        }
    }
    size(ty, MAX_STAGED_VALUE_NODES).is_some()
}
fn local_value_root(expr: &Expr) -> Option<usize> {
    match &expr.kind {
        E::Local(id) => Some(*id),
        E::Index(base, _) if matches!(base.ty, Type::Inline(..)) && staged_type(&base.ty) => local_value_root(base),
        E::Field(base, _) if matches!(base.ty, Type::Record(..)) && staged_type(&base.ty) => local_value_root(base),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::{Session, Settings};
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            Self(std::env::temp_dir().join(format!(
                "hue-ctfe-{}-{}.hue",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            )))
        }

        fn source(&self, text: &str) {
            fs::write(&self.0, text).expect("write test source");
        }

        fn check(&self, session: &mut Session) -> crate::Check {
            session.check(&self.0, Settings::default())
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[test]
    fn executes_helpers_local_blocks_and_absence() {
        let fixture = Fixture::new();
        fixture.source(
            r#"
            #[requires(n >= 0 && n <= 1073741823)]
            fn double(n: i32) -> i32 { n * 2 }

            #[requires(n >= 0 && n <= 1073741823)]
            fn maybe(n: i32, present: bool) -> Option<i32> {
                if present { return double(n); }
                None
            }

            fn check() {
                let computed = #{
                    let mut amount: i32 = double(2);
                    while amount < 12 { amount += 4; }
                    amount
                };
                let from_call = #maybe(16, true) ?? 0;
                let absent = #maybe(16, false);
                #[assert(computed == 12 && from_call == 32 && absent == None)]
            }
            "#,
        );
        let result = fixture.check(&mut Session::default());
        assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    }

    #[test]
    fn executes_resolved_concrete_trait_methods() {
        let fixture = Fixture::new();
        fixture.source(
            r#"
            trait Tag {
                fn value(self) -> i32;
            }
            impl Tag for i32 {
                fn value(self) -> i32 { self }
            }
            fn check() {
                let tag = #Tag::i32::value(7);
                #[assert(tag == 7)]
            }
        "#,
        );
        let result = fixture.check(&mut Session::default());
        assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    }

    #[test]
    fn rejects_unknown_runtime_values_and_false_preconditions() {
        let fixture = Fixture::new();
        fixture.source(
            r#"
            #[requires(n > 0)]
            fn positive(n: i32) -> i32 { n }
            fn use_runtime(n: i32) { #positive(n); }
            fn bad_require() { #positive(0); }
            "#,
        );
        let result = fixture.check(&mut Session::default());
        assert!(
            result.diagnostics.iter().any(|d| d.code == "HUE-C001"),
            "{:#?}",
            result.diagnostics
        );
        assert!(
            result.diagnostics.iter().any(|d| d.code == "HUE-M009"
                && d.related.iter().any(|r| r.message.contains("Compile-time"))),
            "{:#?}",
            result.diagnostics
        );
    }

    #[test]
    fn bounds_nested_recursion_and_forbidden_effects() {
        let fixture = Fixture::new();
        fixture.source(
            r#"
            fn recurse() -> i32 { recurse() }
            fn no_finish() { #recurse(); }
            fn heap() { #{ let x = @8; } }
            "#,
        );
        let result = fixture.check(&mut Session::default());
        assert!(
            result.diagnostics.iter().any(|d| d.code == "HUE-C004"),
            "{:#?}",
            result.diagnostics
        );
        assert!(
            result.diagnostics.iter().any(|d| d.code == "HUE-C001"),
            "{:#?}",
            result.diagnostics
        );
    }

    #[test]
    fn folds_raw_operation_operands_without_executing_raw_operations_at_compile_time() {
        let fixture = Fixture::new();
        fixture.source(
            r"
            fn initialize() {
                let mut number: i32;
                init(^mut number, #(65 + 3));
                #[assert(number == 68)];
            }
            ",
        );
        let mut session = Session::default();
        let checked = fixture.check(&mut session);
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);

        for body in [
            "let mut n: i32; init(^mut n, 1);",
            "let n = 1; (^n).as_ref();",
        ] {
            fixture.source(&format!("fn rejected() {{ #{{ {body} }} }}"));
            let checked = fixture.check(&mut session);
            let [error] = checked.diagnostics.as_slice() else {
                panic!("expected one staged error: {:#?}", checked.diagnostics);
            };
            assert_eq!(error.code, "HUE-C001", "{error:#?}");
        }
    }

    #[test]
    fn an_unbounded_compile_time_loop_exhausts_fuel() {
        let fixture = Fixture::new();
        fixture.source("fn never() { #{ loop {} } }");
        let result = fixture.check(&mut Session::default());
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code == "HUE-C004" && d.message.contains("step budget")),
            "{:#?}",
            result.diagnostics
        );
    }

    #[test]
    fn invalidates_stage_cache_on_transitive_body_changes() {
        let fixture = Fixture::new();
        let source = r#"
            fn use_helper() {
                let count = #outer();
                #[assert(count == 3)]
            }
            fn outer() -> i32 { leaf() }
            fn leaf() -> i32 { 3 }
        "#;
        fixture.source(source);
        let mut session = Session::default();
        assert!(fixture.check(&mut session).diagnostics.is_empty());
        assert!(fixture.check(&mut session).diagnostics.is_empty());

        fixture.source(&source.replace("{ 3 }", "{ 4 }"));
        let incremental = fixture.check(&mut session);
        let clean = fixture.check(&mut Session::default());
        assert!(
            clean.diagnostics.iter().any(|d| d.code == "HUE-M009"),
            "{:#?}",
            clean.diagnostics
        );
        assert_eq!(incremental.diagnostics, clean.diagnostics);
    }
}
