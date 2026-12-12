use crate::{
    diag::{Diagnostic, Span},
    ir::{
        self, Expr, ExprKind as K, Function, Instr, InstrKind as I, Int, Local, Signature,
        Terminator as T, Type,
    },
    resolve::Project,
    syntax::{self as ast, AssignOp, BinOp, ExprKind as E, StmtKind as S, UnOp},
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

#[derive(Default)]
pub(crate) struct TypeCache {
    bodies: HashMap<usize, CachedBody>,
    staged: crate::verify::StageCache,
}

struct CachedBody {
    ast: ast::Function,
    ir: Arc<Function>,
    callees: Vec<(Vec<String>, usize, Vec<Type>, Type)>,
}

pub fn lower(project: &Project) -> (Vec<Signature>, Vec<Function>, Vec<Diagnostic>) {
    let (signatures, functions, diagnostics, _) = lower_cached(project, &mut TypeCache::default());
    (
        signatures,
        functions.into_iter().map(Arc::unwrap_or_clone).collect(),
        diagnostics,
    )
}

pub(crate) fn lower_cached(
    project: &Project,
    cache: &mut TypeCache,
) -> (Vec<Signature>, Vec<Arc<Function>>, Vec<Diagnostic>, usize) {
    let mut errors = Vec::new();
    let mut signatures: Vec<_> = project
        .functions
        .iter()
        .map(|entry| {
            let f = &entry.function;
            if !f.ensures.is_empty()
                && let Some(parameter) = f.params.iter().find(|p| p.name == "result")
            {
                errors.push(Diagnostic::error(
                    "HUE-T012",
                    "postconditions reserve result for the returned value; rename this parameter",
                    parameter.span,
                ));
            }
            if !f.generics.is_empty() {
                errors.push(Diagnostic::error(
                    "HUE-T015",
                    "generic function checking is not available in this frontend",
                    entry.span,
                ));
            }
            Signature {
                name: f.name.clone(),
                unsafe_fn: f.unsafe_fn,
                params: f
                    .params
                    .iter()
                    .map(|p| Local {
                        name: p.name.clone(),
                        ty: type_of(&p.ty, &mut errors, false, (project, entry.module)),
                        mutable: p.mutable,
                        span: p.span,
                    })
                    .collect(),
                ret: f.ret.as_ref().map_or(Type::Unit, |t| {
                    type_of(t, &mut errors, false, (project, entry.module))
                }),
                span: f.body.span,
                requires: Vec::new(),
                ensures: Vec::new(),
            }
        })
        .collect();
    let contracts: Vec<_> = project
        .functions
        .iter()
        .enumerate()
        .map(|(id, entry)| {
            let mut cx = Lower::new(project, &signatures, id, &mut errors);
            let requires = entry
                .function
                .requires
                .iter()
                .map(|e| cx.predicate(e))
                .collect();
            cx.result_visible = true;
            let ensures = entry
                .function
                .ensures
                .iter()
                .map(|e| cx.predicate(e))
                .collect();
            (requires, ensures)
        })
        .collect();
    for (signature, (requires, ensures)) in signatures.iter_mut().zip(contracts) {
        signature.requires = requires;
        signature.ensures = ensures;
    }
    let mut hits = 0;
    cache.bodies.retain(|id, _| *id < project.functions.len());
    let signatures_valid = errors.is_empty();
    let functions = project
        .functions
        .iter()
        .enumerate()
        .map(|(id, entry)| {
            if signatures_valid
                && let Some(body) = cache.bodies.get(&id)
                && body.ast == entry.function
                && body.ir.signature == signatures[id]
                && body.ir.trait_contract == entry.trait_contract
                && body.callees.iter().all(|(path, callee, params, ret)| {
                    project.lookup_function(entry.module, path).ok() == Some(*callee)
                        && signatures[*callee].ret == *ret
                        && signatures[*callee].params.iter().map(|p| &p.ty).eq(params)
                })
            {
                hits += 1;
                return Arc::clone(&body.ir);
            }
            let errors_before = errors.len();
            let mut cx = Lower::new(project, &signatures, id, &mut errors);
            let ret = signatures[id].ret.clone();
            if entry.function.unsafe_fn {
                cx.unsafe_spans.push(entry.function.body.span);
            }
            cx.enter();
            cx.statements(&entry.function.body);
            if cx.current.is_some() {
                let span = entry.function.body.span;
                let value = if let Some(tail) = &entry.function.body.tail {
                    cx.value(tail, Some(&ret))
                } else {
                    if ret != Type::Unit && ret != Type::Error {
                        cx.error(
                            "HUE-T009",
                            "function can finish without returning a value",
                            span,
                        );
                    }
                    ex(K::Unit, Type::Unit, span)
                };
                cx.return_value(value, span);
            } else if let Some(tail) = &entry.function.body.tail {
                cx.in_unreachable(|cx| {
                    let value = cx.value(tail, Some(&ret));
                    cx.emit(I::Eval(value), tail.span);
                });
            }
            let callees = cx
                .callees
                .into_iter()
                .map(|(path, callee)| {
                    let signature = &signatures[callee];
                    (
                        path,
                        callee,
                        signature.params.iter().map(|p| p.ty.clone()).collect(),
                        signature.ret.clone(),
                    )
                })
                .collect();
            let mut function = Function {
                id,
                signature: signatures[id].clone(),
                locals: cx.locals,
                blocks: cx.blocks,
                unsafe_spans: cx.unsafe_spans,
                trait_contract: entry.trait_contract,
                effects: ir::Effects::default(),
                callees: Vec::new(),
                has_staging: false,
            };
            function.summarize();
            let function = Arc::new(function);
            if signatures_valid && errors.len() == errors_before {
                cache.bodies.insert(
                    id,
                    CachedBody {
                        ast: entry.function.clone(),
                        ir: Arc::clone(&function),
                        callees,
                    },
                );
            } else {
                cache.bodies.remove(&id);
            }
            function
        })
        .collect();
    let functions = if errors.is_empty() {
        crate::verify::fold_staged(functions, &signatures, &mut cache.staged, &mut errors)
    } else {
        functions
    };
    (signatures, functions, errors, hits)
}

fn type_of(
    ty: &ast::Type,
    errors: &mut Vec<Diagnostic>,
    behind_pointer: bool,
    scope: (&Project, usize),
) -> Type {
    use ast::TypeKind as A;
    match &ty.kind {
        A::Unit => Type::Unit,
        A::Error => Type::Error,
        A::Named(path) => {
            if let [name] = path.as_slice() {
                match name.as_str() {
                    "bool" => return Type::Bool,
                    "char" => return Type::Char,
                    "str" if behind_pointer => return Type::Str,
                    "str" => {
                        errors.push(Diagnostic::error(
                            "HUE-T001",
                            "str is unsized; use &str or @str",
                            ty.span,
                        ));
                        return Type::Error;
                    }
                    "usize" => return Type::USIZE,
                    "isize" => {
                        return Type::Int(Int {
                            signed: true,
                            bits: 64,
                        });
                    }
                    _ => {}
                }
                if let Some((&prefix, suffix)) = name.as_bytes().split_first()
                    && matches!(prefix, b'i' | b'u')
                    && let Ok(bits) = std::str::from_utf8(suffix).unwrap_or("").parse::<u8>()
                    && matches!(bits, 8 | 16 | 32 | 64)
                {
                    return Type::Int(Int {
                        signed: prefix == b'i',
                        bits,
                    });
                }
            }
            if scope.0.lookup_standard(scope.1, path).is_some() {
                errors.push(Diagnostic::error(
                    "HUE-T015",
                    format!(
                        "std type '{}' has no implementation in this frontend",
                        path.join("::")
                    ),
                    ty.span,
                ));
                return Type::Error;
            }
            errors.push(Diagnostic::error(
                "HUE-T001",
                format!("unknown type '{}'", path.join("::")),
                ty.span,
            ));
            Type::Error
        }
        A::Generic(path, _) => {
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
        A::InlineArray(inner, n) => {
            Type::Inline(Box::new(type_of(inner, errors, false, scope)), *n)
        }
        A::Owner(inner) if matches!(&inner.kind, A::Named(path) if path == &["str"]) => {
            Type::Owner(Box::new(Type::Str))
        }
        A::Owner(inner) => Type::Owner(Box::new(type_of(inner, errors, false, scope))),
        A::HeapArray(inner) => Type::HeapArray(Box::new(type_of(inner, errors, false, scope))),
        A::Slice(inner) if behind_pointer => {
            Type::Slice(Box::new(type_of(inner, errors, false, scope)))
        }
        A::Slice(_) => {
            errors.push(Diagnostic::error(
                "HUE-T001",
                "slice types need a pointer, such as &[i32]",
                ty.span,
            ));
            Type::Error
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
        A::Pointer { mutable, inner } => Type::Ptr {
            mutable: *mutable,
            inner: Box::new(type_of(inner, errors, true, scope)),
        },
        A::Option(inner) => Type::Option(Box::new(type_of(inner, errors, false, scope))),
    }
}

fn ex(kind: K, ty: Type, span: Span) -> Expr {
    Expr { kind, ty, span }
}
fn error_expr(span: Span) -> Expr {
    ex(K::Error, Type::Error, span)
}
fn element(ty: &Type) -> Option<&Type> {
    match ty {
        Type::Inline(inner, _) | Type::HeapArray(inner) | Type::Slice(inner) => Some(inner),
        Type::Ptr { inner, .. } => match inner.as_ref() {
            Type::Inline(item, _) | Type::HeapArray(item) | Type::Slice(item) => Some(item),
            _ => None,
        },
        _ => None,
    }
}

#[derive(Default)]
struct Scope {
    names: HashMap<String, usize>,
    locals: Vec<usize>,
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
    errors: &'a mut Vec<Diagnostic>,
    id: usize,
    locals: Vec<Local>,
    blocks: Vec<ir::Block>,
    scopes: Vec<Scope>,
    loops: Vec<LoopScope>,
    current: Option<usize>,
    result_visible: bool,
    proof_depth: usize,
    proof_binders: Vec<(String, usize)>,
    unsafe_spans: Vec<Span>,
    staged_block: bool,
    callees: BTreeMap<Vec<String>, usize>,
}

impl<'a> Lower<'a> {
    fn new(
        project: &'a Project,
        signatures: &'a [Signature],
        id: usize,
        errors: &'a mut Vec<Diagnostic>,
    ) -> Self {
        Self::with_frame(
            project,
            signatures,
            id,
            errors,
            signatures[id].params.clone(),
        )
    }

    fn with_frame(
        project: &'a Project,
        signatures: &'a [Signature],
        id: usize,
        errors: &'a mut Vec<Diagnostic>,
        locals: Vec<Local>,
    ) -> Self {
        let mut cx = Self {
            project,
            signatures,
            errors,
            id,
            locals,
            blocks: Vec::new(),
            scopes: vec![Scope::default()],
            loops: Vec::new(),
            current: None,
            result_visible: false,
            proof_depth: 0,
            proof_binders: Vec::new(),
            unsafe_spans: Vec::new(),
            staged_block: false,
            callees: BTreeMap::new(),
        };
        cx.current = Some(cx.block());
        for param in 0..cx.locals.len() {
            let name = cx.locals[param].name.clone();
            if cx.scopes[0].names.insert(name.clone(), param).is_some() {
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

    fn error(&mut self, code: &str, message: impl Into<String>, span: Span) {
        self.errors.push(Diagnostic::error(code, message, span));
    }

    fn block(&mut self) -> usize {
        let id = self.blocks.len();
        self.blocks.push(ir::Block {
            instructions: Vec::new(),
            end: T::Unreachable,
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
        self.scopes.push(Scope::default());
    }

    fn cleanup(&mut self, depth: usize, span: Span) {
        let ids: Vec<_> = self.scopes[depth..]
            .iter()
            .rev()
            .flat_map(|scope| scope.locals.iter().rev().copied())
            .collect();
        for id in ids {
            self.emit(I::End(id), span);
        }
    }

    fn leave(&mut self, span: Span) {
        self.cleanup(self.scopes.len() - 1, span);
        self.scopes.pop();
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
            .insert(name.into(), id);
        self.emit(I::Live(id, init), span);
    }

    fn local(&self, id: usize, span: Span) -> Expr {
        ex(K::Local(id), self.locals[id].ty.clone(), span)
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.names.get(name).copied())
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
        for stmt in &block.stmts {
            if self.current.is_some() {
                self.statement(stmt);
            } else {
                self.in_unreachable(|cx| cx.statement(stmt));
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

    fn statement(&mut self, stmt: &ast::Stmt) {
        match &stmt.kind {
            S::Let {
                name,
                mutable,
                ty,
                init,
            } => {
                let declared = ty.as_ref().map(|ty| {
                    type_of(
                        ty,
                        self.errors,
                        false,
                        (self.project, self.project.functions[self.id].module),
                    )
                });
                let init = init.as_ref().map(|e| self.value(e, declared.as_ref()));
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
                self.bind(name, ty, *mutable, init, stmt.span);
            }
            S::Expr(e) => self.effect(e),
            S::Assert(predicate) => {
                let proof = self.predicate(predicate);
                self.emit(I::AssertProof(proof), stmt.span);
            }
            S::Return(_) if self.staged_block => {
                self.error(
                    "HUE-C002",
                    "a compile-time block yields a tail expression; return exits only functions",
                    stmt.span,
                );
            }
            S::Return(value) => {
                let ret = self.signatures[self.id].ret.clone();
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
                name,
                iterable,
                invariants,
                body,
            } => self.for_loop(name, iterable, invariants, body),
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
            let condition = self.expression(condition, Some(&Type::Bool));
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

    fn for_loop(
        &mut self,
        name: &str,
        iterable: &ast::Expr,
        invariants: &[ast::Expr],
        body: &ast::Block,
    ) {
        let array = self.expression(iterable, None);
        let Some(item) = element(&array.ty).cloned() else {
            self.error(
                "HUE-T010",
                "for requires an array or an array pointer",
                iterable.span,
            );
            return;
        };
        if !matches!(array.kind, K::Local(_)) || !item.is_copy() {
            self.error(
                "HUE-T010",
                "for currently requires a named array of copyable elements",
                iterable.span,
            );
            return;
        }
        let span = iterable.span;
        self.enter();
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
        self.bind(name, item, false, Some(index), span);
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
        self.leave(body.span);
    }

    fn effect(&mut self, e: &ast::Expr) {
        match &e.kind {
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
                if !place.ty.is_copy() {
                    self.error(
                        "HUE-T013",
                        "overwriting a non-Copy value is unsupported; use a new binding",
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
            E::Unsafe(block) => {
                self.unsafe_spans.push(e.span);
                self.body(block);
            }
            E::If {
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
        let condition = self.expression(condition, Some(&Type::Bool));
        let yes = self.block();
        let no = self.block();
        let join = self.block();
        self.end(T::Branch { condition, yes, no });
        (yes, no, join)
    }

    fn value(&mut self, e: &ast::Expr, expected: Option<&Type>) -> Expr {
        match &e.kind {
            E::Block(block) => self.block_value(block, expected),
            E::Unsafe(block) => {
                self.unsafe_spans.push(e.span);
                self.block_value(block, expected)
            }
            E::If {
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
        fn unsupported(e: &ast::Expr) -> Option<&ast::Expr> {
            let first = |a, b| unsupported(a).or_else(|| unsupported(b));
            match &e.kind {
                E::Int(_) | E::Bool(_) | E::Char(_) | E::None | E::Path(_) => None,
                E::Index(base, index) => first(base, index),
                E::Unary(UnOp::Not | UnOp::Neg, value) => unsupported(value),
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
                E::Method(receiver, name, args)
                    if matches!(name.as_str(), "len" | "inner") && args.is_empty() =>
                {
                    unsupported(receiver)
                }
                _ => Some(e),
            }
        }
        if let Some(unsupported) = unsupported(e) {
            if let E::Call(target, _) = &unsupported.kind
                && matches!(&target.kind, E::Path(path) if path.as_slice() == ["disjoint"])
            {
                self.error(
                    "HUE-T012",
                    "disjoint storage proofs need tracked pointer provenance and verified storage ranges",
                    unsupported.span,
                );
            } else {
                self.error(
                    "HUE-T012",
                    "proof predicates support comparisons, Boolean logic, checked arithmetic, lengths, verified reads, and bounded quantifiers; old(...) snapshots and general calls are planned",
                    unsupported.span,
                );
            }
            return error_expr(e.span);
        }
        self.proof_depth += 1;
        let result = self.expression(e, Some(&Type::Bool));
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
        self.proof_binders.push((binder.into(), id));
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

    fn place(&mut self, e: &ast::Expr, write: bool) -> Expr {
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
            K::Deref(base) | K::Index(base, _) => match &base.ty {
                Type::Ptr { mutable, .. } => *mutable,
                _ => self.writable(base),
            },
            _ => false,
        }
    }

    fn coerce(&mut self, value: Expr, expected: &Type) -> Expr {
        if &value.ty == expected || value.ty == Type::Error || *expected == Type::Error {
            return value;
        }
        let span = value.span;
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

    fn expression(&mut self, e: &ast::Expr, expected: Option<&Type>) -> Expr {
        let hint = match expected {
            Some(Type::Option(inner)) => Some(inner.as_ref()),
            other => other,
        };
        let value = match &e.kind {
            E::Int(n) => {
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
            E::Text(text) => ex(
                K::Text(text.clone()),
                Type::Ptr {
                    mutable: false,
                    inner: Box::new(Type::Str),
                },
                e.span,
            ),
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
            E::None => {
                if let Some(ty @ Type::Option(_)) = expected {
                    ex(K::None, ty.clone(), e.span)
                } else {
                    self.error("HUE-T003", "None needs an expected Option<T> type", e.span);
                    error_expr(e.span)
                }
            }
            E::Path(path) => {
                if let Some(id) = self.path_local(path) {
                    if id == usize::MAX {
                        ex(K::Local(id), self.signatures[self.id].ret.clone(), e.span)
                    } else if id >= self.locals.len() {
                        ex(K::Local(id), Type::USIZE, e.span)
                    } else {
                        self.local(id, e.span)
                    }
                } else {
                    self.error(
                        "HUE-T002",
                        format!("unknown value '{}'", path.join("::")),
                        e.span,
                    );
                    error_expr(e.span)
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
            E::Quantified {
                binder,
                start,
                end,
                predicate,
            } => self.quantified(binder, start, end, predicate, e.span),
            E::Call(target, args) => self.call(target, args, e.span),
            E::Method(receiver, name, args) => self.method(receiver, name, args, e.span),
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

    fn path_local(&self, path: &[String]) -> Option<usize> {
        let [name] = path else { return None };
        if let Some((_, id)) = self
            .proof_binders
            .iter()
            .rev()
            .find(|(binder, _)| binder == name)
        {
            return Some(*id);
        }
        if self.result_visible && name == "result" {
            return Some(usize::MAX);
        }
        self.find(name)
    }

    fn hint(&self, e: &ast::Expr) -> Option<Type> {
        match &e.kind {
            E::Path(path) => self.path_local(path).map(|id| {
                if id == usize::MAX {
                    self.signatures[self.id].ret.clone()
                } else if id >= self.locals.len() {
                    Type::USIZE
                } else {
                    self.locals[id].ty.clone()
                }
            }),
            E::Method(_, name, _) if name == "len" => Some(Type::USIZE),
            E::Method(option, name, _) if name == "inner" => match self.hint(option) {
                Some(Type::Option(inner)) => Some(*inner),
                _ => None,
            },
            E::Index(base, _) => self.hint(base).and_then(|ty| element(&ty).cloned()),
            E::Call(target, _) => {
                let E::Path(path) = &target.kind else {
                    return None;
                };
                self.project
                    .lookup_function(self.project.functions[self.id].module, path)
                    .ok()
                    .map(|id| self.signatures[id].ret.clone())
            }
            E::Bool(_) => Some(Type::Bool),
            E::Char(_) => Some(Type::Char),
            E::Unary(UnOp::Neg, value) => self.hint(value),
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
            UnOp::Addr | UnOp::AddrMut => {
                let mutable = op == UnOp::AddrMut;
                let place = self.place(value, mutable);
                let pointee = if !mutable
                    && matches!(&place.ty, Type::Owner(inner) if **inner == Type::Str)
                {
                    Type::Str
                } else {
                    place.ty.clone()
                };
                let ty = Type::Ptr {
                    mutable,
                    inner: Box::new(pointee),
                };
                ex(
                    K::Borrow {
                        mutable,
                        place: Box::new(place),
                    },
                    ty,
                    span,
                )
            }
            UnOp::Deref => {
                let value = self.expression(value, None);
                let ty = match &value.ty {
                    Type::Ptr { inner, .. } | Type::Owner(inner)
                        if !matches!(inner.as_ref(), Type::Slice(_) | Type::Str) =>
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
                let value = self.expression(
                    value,
                    match hint {
                        Some(Type::Owner(inner)) if **inner != Type::Str => Some(inner),
                        _ => None,
                    },
                );
                let mut owned = value.ty.clone();
                if matches!(&owned, Type::Ptr { inner, .. } if **inner == Type::Str) {
                    owned = Type::Str;
                }
                let ty = Type::Owner(Box::new(owned));
                ex(K::Alloc(Box::new(value)), ty, span)
            }
            UnOp::Not => {
                let value = self.expression(value, Some(&Type::Bool));
                ex(K::Not(Box::new(value)), Type::Bool, span)
            }
            UnOp::Neg => {
                let ty = hint
                    .filter(|ty| matches!(ty, Type::Int(_)))
                    .cloned()
                    .or_else(|| self.hint(value));
                let value = if let E::Int(n) = value.kind {
                    let ty = ty.unwrap_or(Type::I32);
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
                if !matches!(value.ty, Type::Int(Int { signed: true, .. }) | Type::Error) {
                    self.error("HUE-T006", "negation requires a signed integer", span);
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
            let discovered = self.hint(lhs).or_else(|| self.hint(rhs));
            let expected = if compare {
                discovered.as_ref()
            } else {
                hint.or(discovered.as_ref())
            };
            let (left, right) = if matches!(lhs.kind, E::None) {
                let right = self.expression(rhs, expected);
                (self.expression(lhs, Some(&right.ty)), right)
            } else {
                let left = self.expression(lhs, expected);
                let right = self.expression(rhs, Some(&left.ty));
                (left, right)
            };
            let supported = matches!(left.ty, Type::Int(_) | Type::Error)
                || matches!(op, BinOp::Eq | BinOp::Ne)
                    && (matches!(left.ty, Type::Bool | Type::Char)
                        || matches!(left.ty, Type::Option(_))
                            && (matches!(lhs.kind, E::None) || matches!(rhs.kind, E::None)));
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

    fn call(&mut self, target: &ast::Expr, args: &[ast::Expr], span: Span) -> Expr {
        let E::Path(path) = &target.kind else {
            self.error(
                "HUE-T002",
                "only named functions can be called",
                target.span,
            );
            return error_expr(span);
        };
        if let [name] = path.as_slice()
            && self.find(name).is_some()
        {
            self.error(
                "HUE-T002",
                format!("local '{name}' is not a function"),
                target.span,
            );
            return error_expr(span);
        }
        let id = match self
            .project
            .lookup_function(self.project.functions[self.id].module, path)
        {
            Ok(id) => id,
            Err(message) => {
                self.error("HUE-T002", message, target.span);
                return error_expr(span);
            }
        };
        self.callees.insert(path.clone(), id);
        let signature = &self.signatures[id];
        if signature.params.len() != args.len() {
            self.error(
                "HUE-T008",
                format!(
                    "expected {} argument(s), found {}",
                    signature.params.len(),
                    args.len()
                ),
                span,
            );
        }
        let args = args
            .iter()
            .enumerate()
            .map(|(i, arg)| self.expression(arg, signature.params.get(i).map(|p| &p.ty)))
            .collect();
        ex(K::Call(id, args), signature.ret.clone(), span)
    }

    fn method(&mut self, receiver: &ast::Expr, name: &str, args: &[ast::Expr], span: Span) -> Expr {
        let value = self.expression(receiver, None);
        match (name, args) {
            ("len", []) if element(&value.ty).is_some() || text_view(&value.ty) => {
                ex(K::Len(Box::new(value)), Type::USIZE, span)
            }
            ("inner", []) if matches!(value.ty, Type::Option(_)) => {
                let Type::Option(inner) = &value.ty else {
                    unreachable!()
                };
                let ty = inner.as_ref().clone();
                ex(K::Inner(Box::new(value)), ty, span)
            }
            ("push", [arg]) if matches!(value.ty, Type::HeapArray(_)) => {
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

fn addressable(e: &Expr) -> bool {
    match &e.kind {
        K::Local(id) => *id != usize::MAX,
        K::Deref(base) | K::Index(base, _) => {
            matches!(base.ty, Type::Ptr { .. }) || addressable(base)
        }
        _ => false,
    }
}

fn text_view(ty: &Type) -> bool {
    matches!(ty, Type::Ptr { inner, .. } | Type::Owner(inner) if **inner == Type::Str)
}

impl Lower<'_> {
    fn comptime(&mut self, e: &ast::Expr, expected: Option<&Type>, span: Span) -> Expr {
        if matches!(e.kind, E::If { .. } | E::Block(_) | E::Unsafe(_)) {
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
        let mut context = Lower::with_frame(
            self.project,
            self.signatures,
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
        let mut function = Function {
            id: self.id,
            signature: Signature {
                name: "<compile-time block>".into(),
                unsafe_fn: false,
                params: Vec::new(),
                ret: ty.clone(),
                span,
                requires: Vec::new(),
                ensures: Vec::new(),
            },
            locals: context.locals,
            blocks: context.blocks,
            unsafe_spans: context.unsafe_spans,
            trait_contract: None,
            effects: ir::Effects::default(),
            callees: Vec::new(),
            has_staging: false,
        };
        function.summarize();
        ex(K::ComptimeBlock(Box::new(function)), ty, span)
    }
}
