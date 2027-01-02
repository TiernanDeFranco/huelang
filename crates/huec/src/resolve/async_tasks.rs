//! Lower source tasks to checked Hue functions and opaque concrete frames.
//! No backend has to reproduce a second ownership or proof model.

use std::sync::Arc;

use crate::diag::{Diagnostic, Span};
use crate::syntax::{
    AllocationEffect, BinOp, Block, Expr, ExprKind as E, FieldInit, Function, FunctionKind,
    ImplDecl, InherentImplDecl, Item, ItemKind, Method, Param, PermissionClause, Stmt,
    StmtKind as S, StructDecl, StructField, Type, TypeKind as T, UnOp, Visibility,
};

mod children;
pub(super) use children::ModuleTasks;

pub(crate) const SCHEDULED_TASK_PREFIX: &str = "<scheduled task ";
pub(crate) const TASK_BODY_PREFIX: &str = "<complete task ";
const PHASE: &str = "<phase>";
const STARTED: &str = "<started>";
const DELAY: &str = "<delay>";
const CLOCK: &str = "<now>";
const COMPLETE: u128 = u32::MAX as u128;
const CANCELLED: u128 = COMPLETE - 1;

pub(super) fn lower(
    mut source: Function,
    visibility: Visibility,
    span: Span,
    tasks: &ModuleTasks,
) -> Result<Vec<Item>, Diagnostic> {
    let contract = source.async_contract.take().expect("async declaration");
    if !source.generics.is_empty() || source.name == "main" {
        return Err(Diagnostic::error(
            "HUE-A002",
            "Async declarations require a concrete signature and an ordinary entry point",
            source.header,
        ));
    }
    for parameter in &source.params {
        if parameter.mutable || !scalar(&parameter.ty) {
            let mut diagnostic = Diagnostic::error(
                "HUE-A002",
                "A task can capture only immutable scalar values",
                parameter.span,
            );
            diagnostic.help.push(
                "Copy the needed value into the task. Perform work that borrows caller storage in an ordinary scoped call.".into(),
            );
            return Err(diagnostic);
        }
    }

    let generated = Generated(source.header);
    let task_name = format!("<task {}>", source.name);
    let frame_name = format!("{SCHEDULED_TASK_PREFIX}{}>", source.name);
    let result = source.ret.clone().unwrap_or(Type {
        kind: T::Unit,
        span,
    });
    let mut items = Vec::new();
    let required = generated.predicate(&source, "requirements", &source.requires, &mut items);
    let suspended = generated.predicate(&source, "suspension", &contract.suspend, &mut items);
    let cancelled = generated.predicate(&source, "cancellation", &contract.cancel, &mut items);

    let mut probes = Vec::new();
    let body = Arc::make_mut(&mut source.body);
    let mut prefix = 0;
    while let Some(Stmt {
        kind: S::Expr(Expr {
            kind: E::Await(timer),
            ..
        }),
        ..
    }) = body.stmts.get(prefix)
    {
        if tasks.composition(timer, &source.params)?.is_some() {
            break;
        }
        let label = format!("<timer {} {prefix}>", source.name);
        // The annotation checks the full timer expression before asking for its
        // duration. A same-named method on another type cannot impersonate Sleep.
        let mut read = generated.function(
            label.clone(),
            source.params.clone(),
            generated.named(&["u64"]),
            vec![Stmt {
                kind: S::Let {
                    name: "<sleep>".into(),
                    mutable: false,
                    ty: Some(generated.named(&["std", "task", "Sleep"])),
                    init: Some(timer.as_ref().clone()),
                },
                span: timer.span,
            }],
            Some(Expr {
                kind: E::Method(
                    Box::new(generated.path(&["<sleep>"])),
                    "duration".into(),
                    Vec::new(),
                    AllocationEffect::Free,
                ),
                span: timer.span,
            }),
        );
        read.requires.clone_from(&source.requires);
        read.permissions = Some(Box::new(PermissionClause {
            entries: Vec::new(),
            span: timer.span,
        }));
        items.push(generated.item(ItemKind::Function(read), Visibility::Private));
        probes.push(label);
        prefix += 1;
    }
    body.stmts.drain(..prefix);
    let nested = tasks.take_composition(body, &source.params)?;
    if nested.is_some() && source.cost.is_some() {
        return Err(Diagnostic::error(
            "HUE-A004",
            "Task cost bounds do not yet summarize child polls",
            source.cost.as_ref().unwrap().span,
        ));
    }
    let body_name = if probes.is_empty() && nested.is_none() {
        format!("<run task {}>", source.name)
    } else {
        format!("{TASK_BODY_PREFIX}{}>", source.name)
    };

    let captures = source.params.clone();
    let make_fields = |from: Option<bool>| {
        captures
            .iter()
            .map(|param| {
                let field = capture_name(&param.name);
                let value = from.map_or_else(
                    || generated.path(&[&param.name]),
                    |indirect| generated.capture(&field, indirect),
                );
                (field, value)
            })
            .collect::<Vec<_>>()
    };
    let task_fields = make_fields(None);
    // Keep empty recipes a usable record even when the task has no arguments.
    let cold_fields = if task_fields.is_empty() {
        vec![("<empty>".into(), generated.number(0))]
    } else {
        task_fields.clone()
    };
    let frame_fields = {
        let mut fields = make_fields(Some(false));
        fields.push((PHASE.into(), generated.number(0)));
        if !probes.is_empty() {
            fields.push((STARTED.into(), generated.number(0)));
            fields.push((DELAY.into(), generated.number(0)));
        }
        if let Some(nested) = &nested {
            fields.extend(nested.initializers(&generated));
        }
        fields
    };
    let mut constructor = generated.function(
        source.name.clone(),
        captures.clone(),
        generated.named(&[&task_name]),
        Vec::new(),
        Some(generated.record(&task_name, cold_fields)),
    );
    constructor.ensures = generated.captures_equal(&task_fields, &captures);
    items.push(generated.item(ItemKind::Function(constructor), visibility));
    items.push(generated.structure(
        &task_name,
        &captures,
        &[("<empty>", "u8")],
        visibility,
        true,
    ));
    let mut control = vec![(PHASE, "u32")];
    if !probes.is_empty() {
        control.extend([(STARTED, "u64"), (DELAY, "u64")]);
    }
    let mut frame = generated.structure(&frame_name, &captures, &control, visibility, false);
    if let Some(nested) = &nested {
        let ItemKind::Struct(decl) = &mut frame.kind else {
            unreachable!()
        };
        decl.fields.extend(nested.fields(&generated));
    }
    items.push(frame);

    let mut schedule = generated.function(
        "schedule".into(),
        vec![generated.receiver(None)],
        generated.named(&[&frame_name]),
        Vec::new(),
        Some(generated.record(&frame_name, frame_fields.clone())),
    );
    schedule.ensures =
        generated.captures_equal(&frame_fields[..captures.len() + control.len()], &captures);
    if let Some(nested) = &nested {
        schedule
            .ensures
            .extend(nested.capture_equalities(&generated));
    }
    items.push(generated.methods(&task_name, vec![schedule], visibility));

    let allocation = source.allocation;
    if let Some(nested) = &nested {
        nested.bind_result(&mut source);
    }
    source.name = body_name.clone();
    items.push(generated.item(ItemKind::Function(source), Visibility::Private));

    let args = make_fields(Some(true))
        .into_iter()
        .map(|(_, value)| value)
        .collect::<Vec<_>>();
    let pending = || {
        let mut stmts = Vec::new();
        if let Some(name) = &suspended {
            let proof = Generated(contract.suspend[0].span);
            stmts.push(proof.statement(S::Assert(proof.call(
                name,
                args.clone(),
                AllocationEffect::Free,
            ))));
        }
        stmts.push(generated.statement(S::Return(Some(generated.poll_case("Pending", None)))));
        stmts
    };
    let state = || generated.capture(PHASE, true);
    let has_phase = |phase| generated.binary(BinOp::Eq, state(), generated.number(phase));
    let set_phase = |phase| generated.store(state(), generated.number(phase));
    let mut step = vec![
        generated.branch(
            has_phase(COMPLETE),
            vec![generated.statement(S::Return(Some(generated.poll_case("Finished", None))))],
        ),
        generated.branch(
            has_phase(CANCELLED),
            vec![generated.statement(S::Return(Some(generated.poll_case("Cancelled", None))))],
        ),
    ];
    for (index, timer) in probes.iter().enumerate() {
        let begin = 2 * index as u128;
        let delay = generated.path(&["<duration>"]);
        let now = generated.path(&[CLOCK]);
        let mut waiting = vec![
            generated.store(generated.capture(STARTED, true), now.clone()),
            generated.store(generated.capture(DELAY, true), delay.clone()),
            set_phase(begin + 1),
        ];
        waiting.extend(pending());
        step.push(generated.branch(
            has_phase(begin),
            vec![
                generated.statement(S::Let {
                    name: "<duration>".into(),
                    mutable: false,
                    ty: None,
                    init: Some(generated.call(timer, args.clone(), AllocationEffect::Free)),
                }),
                generated.branch(
                    generated.binary(BinOp::Ne, delay, generated.number(0)),
                    waiting,
                ),
                set_phase(begin + 2),
            ],
        ));
        let ready = generated.call_path(
            &["std", "task", "timer_ready"],
            vec![
                generated.capture(STARTED, true),
                now,
                generated.capture(DELAY, true),
            ],
            AllocationEffect::Free,
        );
        step.push(generated.branch(
            has_phase(begin + 1),
            vec![
                generated.branch(
                    generated.expr(E::Unary(UnOp::Not, Box::new(ready))),
                    pending(),
                ),
                set_phase(begin + 2),
            ],
        ));
    }
    let mut completion_args = args.clone();
    if let Some(nested) = &nested {
        let cancellation_proof = cancelled.as_ref().map(|name| {
            let proof = Generated(contract.cancel[0].span);
            proof.statement(S::Assert(proof.call(
                name,
                args.clone(),
                AllocationEffect::Free,
            )))
        });
        let arm = nested.poll(&generated, &pending, cancellation_proof, allocation)?;
        step.extend(arm);
        completion_args.push(generated.path(&[children::OUTPUT]));
    }
    step.push(generated.statement(S::Let {
        name: "<result>".into(),
        mutable: false,
        ty: None,
        init: Some(generated.call(&body_name, completion_args, allocation)),
    }));
    step.push(set_phase(COMPLETE));
    let mut poll = generated.function(
        "poll".into(),
        vec![
            generated.receiver(Some(true)),
            Param {
                name: CLOCK.into(),
                mutable: false,
                ty: generated.named(&["u64"]),
                span,
            },
        ],
        Type {
            kind: T::Generic(path(&["std", "task", "Poll"]), vec![result.clone()]),
            span,
        },
        step,
        Some(generated.poll_case("Ready", Some(generated.path(&["<result>"])))),
    );
    poll.allocation = allocation;
    let own_condition =
        required.map(|name| generated.call(&name, args.clone(), AllocationEffect::Free));
    poll.requires.extend(own_condition);
    if let Some(nested) = &nested {
        poll.requires.extend(nested.requirements(&generated));
    }
    let can_poll = poll
        .requires
        .iter()
        .cloned()
        .reduce(|left, right| generated.binary(BinOp::And, left, right))
        .unwrap_or_else(|| generated.expr(E::Bool(true)));
    let mut cancel_steps = vec![generated.branch(
        generated.binary(BinOp::Or, has_phase(COMPLETE), has_phase(CANCELLED)),
        vec![generated.statement(S::Return(Some(generated.expr(E::Bool(false)))))],
    )];
    if let Some(nested) = &nested {
        cancel_steps.extend(nested.cancel(&generated));
    }
    cancel_steps.push(set_phase(CANCELLED));
    let mut cancel = generated.function(
        "cancel".into(),
        vec![generated.receiver(Some(true))],
        generated.named(&["bool"]),
        cancel_steps,
        Some(generated.expr(E::Bool(true))),
    );
    if let Some(name) = cancelled {
        let proof = Generated(contract.cancel[0].span);
        cancel.ensures.push(proof.binary(
            BinOp::Or,
            generated.expr(E::Unary(UnOp::Not, Box::new(generated.path(&["result"])))),
            generated.call(&name, args.clone(), AllocationEffect::Free),
        ));
    }
    let mut model = generated.function(
        "CanPoll".into(),
        vec![generated.receiver(Some(false))],
        generated.named(&["bool"]),
        Vec::new(),
        Some(can_poll),
    );
    model.kind = FunctionKind::Predicate;
    items.push(
        generated.item(
            ItemKind::Impl(ImplDecl {
                associated: None,
                plain_generics: Vec::new(), plain_capacity: None,
                generic_parameters:Vec::new(),where_predicates:Vec::new(),
                trait_ty: Type {
                    kind: T::Generic(path(&["std", "task", "Task"]), vec![result]),
                    span,
                },
                target: generated.named(&[&frame_name]),
                methods: vec![
                    model,
                    generated.forward_method(&poll),
                    generated.forward_method(&cancel),
                ]
                .into_iter()
                .map(|function| Method {
                    visibility: None,
                    function,
                    has_body: true,
                    span,
                })
                .collect(),
            }),
            Visibility::Private,
        ),
    );
    items.push(generated.methods(&frame_name, vec![poll, cancel], visibility));
    Ok(items)
}

fn scalar(ty: &Type) -> bool {
    matches!(&ty.kind, T::Named(path) if matches!(path.as_slice(), [name] if matches!(
        name.as_str(),
        "bool" | "char" | "u8" | "u16" | "u32" | "u64" | "usize" |
        "i8" | "i16" | "i32" | "i64" | "isize" | "f32" | "f64"
    )))
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).into()).collect()
}

fn capture_name(name: &str) -> String {
    format!("<capture {name}>")
}

struct Generated(Span);

impl Generated {
    fn item(&self, kind: ItemKind, visibility: Visibility) -> Item {
        Item {
            kind,
            visibility,
            span: self.0,
        }
    }

    fn expr(&self, kind: E) -> Expr {
        Expr { kind, span: self.0 }
    }

    fn named(&self, parts: &[&str]) -> Type {
        Type {
            kind: T::Named(path(parts)),
            span: self.0,
        }
    }

    fn path(&self, parts: &[&str]) -> Expr {
        self.expr(E::Path(path(parts)))
    }

    fn number(&self, value: u128) -> Expr {
        self.expr(E::Int(value))
    }

    fn binary(&self, op: BinOp, left: Expr, right: Expr) -> Expr {
        self.expr(E::Binary(op, Box::new(left), Box::new(right)))
    }

    fn field(&self, value: Expr, name: &str) -> Expr {
        self.expr(E::Field(Box::new(value), name.into(), self.0))
    }

    fn capture(&self, name: &str, indirect: bool) -> Expr {
        let base = self.path(&["self"]);
        let base = if indirect {
            self.expr(E::Unary(UnOp::Deref, Box::new(base)))
        } else {
            base
        };
        self.field(base, name)
    }

    fn statement(&self, kind: S) -> Stmt {
        Stmt { kind, span: self.0 }
    }

    fn block(&self, stmts: Vec<Stmt>, tail: Option<Expr>) -> Block {
        Block {
            stmts,
            tail: tail.map(Box::new),
            span: self.0,
        }
    }

    fn branch(&self, condition: Expr, body: Vec<Stmt>) -> Stmt {
        self.statement(S::Expr(self.expr(E::If {
            staged: false,
            condition: Box::new(condition),
            then_block: self.block(body, None),
            else_expr: None,
        })))
    }

    fn store(&self, target: Expr, value: Expr) -> Stmt {
        self.statement(S::Expr(self.expr(E::Assign(
            crate::syntax::AssignOp::Set,
            Box::new(target),
            Box::new(value),
        ))))
    }

    fn call(&self, name: &str, args: Vec<Expr>, allocation: AllocationEffect) -> Expr {
        self.call_path(&[name], args, allocation)
    }

    fn call_path(&self, parts: &[&str], args: Vec<Expr>, allocation: AllocationEffect) -> Expr {
        self.expr(E::Call(Box::new(self.path(parts)), args, allocation))
    }

    fn record(&self, name: &str, fields: Vec<(String, Expr)>) -> Expr {
        self.expr(E::Record(
            path(&[name]),
            fields
                .into_iter()
                .map(|(name, value)| FieldInit {
                    name,
                    value,
                    span: self.0,
                })
                .collect(),
        ))
    }

    fn poll_case(&self, case: &str, value: Option<Expr>) -> Expr {
        let parts = ["std", "task", "Poll", case];
        if let Some(value) = value {
            self.call_path(&parts, vec![value], AllocationEffect::Free)
        } else {
            self.path(&parts)
        }
    }

    fn receiver(&self, reference: Option<bool>) -> Param {
        let mut ty = self.named(&["Self"]);
        if let Some(mutable) = reference {
            ty = Type {
                kind: T::Pointer {
                    mutable,
                    inner: Box::new(ty),
                },
                span: self.0,
            };
        }
        Param {
            name: "self".into(),
            mutable: false,
            ty,
            span: self.0,
        }
    }

    fn function(
        &self,
        name: String,
        params: Vec<Param>,
        ret: Type,
        stmts: Vec<Stmt>,
        tail: Option<Expr>,
    ) -> Function {
        Function {
            origin: crate::syntax::FunctionOrigin::Authored,
            name,
            params,
            ret: Some(ret),
            header: self.0,
            kind: FunctionKind::Runtime,
            allocation: AllocationEffect::Free,
            async_contract: None,
            runtime_requirement: None,
            generics: Vec::new(),
            copy_generics: Vec::new(),
            value_params: Vec::new(),
            trait_bound: None, second_trait_bound: None,
            ffi: None,
            foreign: None,
            requires: Vec::new(),
            ensures: Vec::new(),
            permissions: None,
            cost: None,
            body: Arc::new(self.block(stmts, tail)),
        }
    }

    fn forward_method(&self, method: &Function) -> Function {
        let mut interface = method.clone();
        // Inherit the trait contract. An ordinary direct call then checks
        // the concrete method's requirements and allocation marker.
        interface.requires.clear();
        interface.ensures.clear();
        let args = method.params[1..]
            .iter()
            .map(|arg| self.path(&[&arg.name]))
            .collect();
        let call = self.expr(E::Method(
            Box::new(self.path(&["self"])),
            method.name.clone(),
            args,
            method.allocation,
        ));
        interface.body = Arc::new(self.block(Vec::new(), Some(call)));
        interface
    }

    fn predicate(
        &self,
        source: &Function,
        label: &str,
        clauses: &[Expr],
        items: &mut Vec<Item>,
    ) -> Option<String> {
        let mut clauses = clauses.iter().cloned();
        let first = clauses.next()?;
        let tail = clauses.fold(first, |left, right| self.binary(BinOp::And, left, right));
        let name = format!("<{label} {}>", source.name);
        let mut predicate = self.function(
            name.clone(),
            source.params.clone(),
            self.named(&["bool"]),
            Vec::new(),
            Some(tail),
        );
        predicate.kind = FunctionKind::Predicate;
        predicate.ret = None;
        items.push(self.item(ItemKind::Function(predicate), Visibility::Private));
        Some(name)
    }

    fn captures_equal(&self, fields: &[(String, Expr)], captures: &[Param]) -> Vec<Expr> {
        fields.iter().enumerate().filter(|(index, _)| {
            // Ordinary postconditions transport integer facts. In particular,
            // IEEE equality is not a proof of copying arbitrary float bits.
            captures.get(*index).is_none_or(|param| matches!(
                &param.ty.kind, T::Named(path) if !matches!(path[0].as_str(), "bool" | "char" | "f32" | "f64")
            ))
        }).map(|(_, (name, value))| {
            self.binary(BinOp::Eq, self.field(self.path(&["result"]), name), value.clone())
        }).collect()
    }

    fn structure(
        &self,
        name: &str,
        params: &[Param],
        internal: &[(&str, &str)],
        visibility: Visibility,
        empty_only: bool,
    ) -> Item {
        let mut fields = params
            .iter()
            .map(|param| StructField {
                visibility: Visibility::Private,
                name: capture_name(&param.name),
                ty: param.ty.clone(),
                serialization: None,
                forward: false,
                default: None,
                span: param.span,
            })
            .collect::<Vec<_>>();
        if !empty_only || fields.is_empty() {
            fields.extend(internal.iter().map(|&(name, ty)| StructField {
                visibility: Visibility::Private,
                name: name.into(),
                ty: self.named(&[ty]),
                serialization: None,
                forward: false,
                default: None,
                span: self.0,
            }));
        }
        self.item(
            ItemKind::Struct(StructDecl {
                name: name.into(),
                invariants: Vec::new(),
                generics: Vec::new(),
                capacity_param: None,
                c_layout: false,
                minimum_align: None,
                fields,
            }),
            visibility,
        )
    }

    fn methods(&self, name: &str, functions: Vec<Function>, visibility: Visibility) -> Item {
        self.item(
            ItemKind::InherentImpl(InherentImplDecl {
        target_selected: false,
                generics: Vec::new(),
                trait_bound: None,
                capacity: None,
                target: self.named(&[name]),
                methods: functions
                    .into_iter()
                    .map(|function| Method {
                        visibility: Some(visibility),
                        function,
                        has_body: true,
                        span: self.0,
                    })
                    .collect(),
                native_bindings: Vec::new(),
                unavailable_methods: Vec::new(),
            }),
            Visibility::Private,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::{Session, Settings, ir::Type};

    #[test]
    fn timer_tasks_have_inline_affine_native_layouts() {
        check_layouts("async_timers", &[("asset", 32), ("timer", 24)]);
        check_layouts("async_children", &[("joined", 144), ("raced", 80)]);
    }

    fn check_layouts(example: &str, layouts: &[(&str, u64)]) {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("examples/{example}/main.hue"));
        let checked = Session::default().check(&path, Settings::default());
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let main = checked
            .functions
            .iter()
            .find(|entry| entry.signature.name == "main")
            .unwrap();
        for &(binding, expected_bytes) in layouts {
            let local = main
                .locals
                .iter()
                .find(|local| local.name == binding)
                .unwrap();
            let Type::Record(record) = &local.ty else {
                panic!("expected concrete task frame");
            };
            assert!(!local.ty.is_copy());
            assert!(!local.ty.needs_drop());
            assert_eq!(record.native_layout().unwrap().size, expected_bytes);
        }
        let effects = checked.runtime_entry_summary().unwrap().effects;
        assert!(!effects.may_allocate && !effects.may_deallocate);
    }
}
