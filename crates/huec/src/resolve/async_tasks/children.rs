//! Concrete child frames for sequential awaits, joins and races.

use std::collections::BTreeMap;

use crate::syntax::{MatchArm, MatchPattern, Module, PayloadPattern, VariantPattern};

use super::*;

pub(super) const OUTPUT: &str = "<child output>";

#[derive(Default)]
pub(in crate::resolve) struct ModuleTasks {
    functions: BTreeMap<String, Function>,
    operations: BTreeMap<String, Operation>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Single,
    Join,
    Race,
}

enum Binding {
    Ignore,
    Return,
    Local(Stmt),
}

pub(super) struct Composition {
    operation: Operation,
    children: Vec<Child>,
    binding: Binding,
}

struct Child {
    name: String,
    params: Vec<Param>,
    result: Type,
    arguments: Vec<Expr>,
    has_requirements: bool,
    allocation: AllocationEffect,
    nested: Option<Box<Composition>>,
}

impl ModuleTasks {
    pub(in crate::resolve) fn new(module: &Module) -> Self {
        fn collect(items: &[Item], result: &mut ModuleTasks) {
            for item in items {
                match &item.kind {
                    ItemKind::Function(function) if function.async_contract.is_some() => {
                        result
                            .functions
                            .insert(function.name.clone(), function.clone());
                    }
                    ItemKind::Use { path, alias } => {
                        if let Some(operation) = operation(path) {
                            let name = alias.as_ref().or_else(|| path.last()).unwrap();
                            result.operations.insert(name.clone(), operation);
                        }
                    }
                    ItemKind::UseGroup(items) => collect(items, result),
                    _ => {}
                }
            }
        }
        let mut result = Self::default();
        collect(&module.items, &mut result);
        result
    }

    pub(super) fn composition(
        &self,
        expr: &Expr,
        captures: &[Param],
    ) -> Result<Option<Composition>, Diagnostic> {
        self.parse_composition(expr, captures, &mut Vec::new(), &mut 256)
    }

    fn parse_composition(
        &self,
        expr: &Expr,
        captures: &[Param],
        ancestors: &mut Vec<String>,
        remaining: &mut usize,
    ) -> Result<Option<Composition>, Diagnostic> {
        let direct = |expr: &Expr| {
            let E::Call(target, _, _) = &expr.kind else {
                return None;
            };
            let E::Path(parts) = &target.kind else {
                return None;
            };
            let [name] = parts.as_slice() else {
                return None;
            };
            if captures.iter().any(|param| param.name == *name) {
                return None;
            }
            self.functions.get(name)
        };
        let (operation, operands) = if direct(expr).is_some() {
            (Operation::Single, std::slice::from_ref(expr))
        } else {
            let E::Call(target, operands, marker) = &expr.kind else {
                return Ok(None);
            };
            let E::Path(parts) = &target.kind else {
                return Ok(None);
            };
            let selected = operation(parts).or_else(|| {
                let [name] = parts.as_slice() else {
                    return None;
                };
                if captures.iter().any(|param| param.name == *name) {
                    return None;
                }
                self.operations.get(name).copied()
            });
            let Some(selected) = selected else {
                return Ok(None);
            };
            if !operands.iter().any(|operand| direct(operand).is_some()) {
                return Ok(None);
            }
            if operands.len() != 2
                || operands.iter().any(|operand| direct(operand).is_none())
                || *marker != AllocationEffect::Free
            {
                return Err(error(
                    expr.span,
                    "Task join and race need two direct calls to async functions in this file",
                ));
            }
            (selected, operands.as_slice())
        };
        let mut children = Vec::with_capacity(operands.len());
        for operand in operands {
            let child = direct(operand).expect("classified child");
            if ancestors.contains(&child.name) {
                return Err(error(
                    operand.span,
                    "Recursive async awaits cannot have an inline task frame",
                ));
            }
            // Each frame contributes at least a phase field to the existing
            // projected record budget, even if all calls share a declaration.
            if *remaining == 0 {
                return Err(error(
                    operand.span,
                    "Inline task composition exceeds the projected field budget",
                ));
            }
            *remaining -= 1;
            let E::Call(_, arguments, marker) = &operand.kind else {
                unreachable!()
            };
            if *marker != AllocationEffect::Free || arguments.len() != child.params.len() {
                return Err(error(
                    operand.span,
                    "A child task needs an ordinary construction call with all its arguments",
                ));
            }
            for argument in arguments {
                match &argument.kind {
                    E::Path(parts) if matches!(parts.as_slice(), [name] if captures.iter().any(|param| param.name == *name)) =>
                        {}
                    E::Int(_) | E::Float { .. } | E::Bool(_) | E::Char(_) => {}
                    E::Unary(UnOp::Neg, operand)
                        if matches!(operand.kind, E::Int(_) | E::Float { .. }) => {}
                    _ => {
                        return Err(error(
                            argument.span,
                            "An inline child argument must be a copied parent parameter or a scalar literal",
                        ));
                    }
                }
            }
            let result = child.ret.clone().unwrap_or(Type {
                kind: T::Unit,
                span: operand.span,
            });
            ancestors.push(child.name.clone());
            let nested = self.find_child(&child.body, &child.params, ancestors, remaining)?;
            ancestors.pop();
            children.push(Child {
                name: child.name.clone(),
                params: child.params.clone(),
                result,
                arguments: arguments.clone(),
                has_requirements: !child.requires.is_empty(),
                allocation: child.allocation,
                nested: nested.map(Box::new),
            });
        }
        Ok(Some(Composition {
            operation,
            children,
            binding: Binding::Ignore,
        }))
    }

    fn find_child(
        &self,
        body: &Block,
        captures: &[Param],
        ancestors: &mut Vec<String>,
        remaining: &mut usize,
    ) -> Result<Option<Composition>, Diagnostic> {
        for stmt in &body.stmts {
            match &stmt.kind {
                S::Expr(Expr {
                    kind: E::Await(value),
                    ..
                }) => {
                    if let Some(child) =
                        self.parse_composition(value, captures, ancestors, remaining)?
                    {
                        return Ok(Some(child));
                    }
                }
                S::Let {
                    init:
                        Some(Expr {
                            kind: E::Await(value),
                            ..
                        }),
                    ..
                } => {
                    return self.parse_composition(value, captures, ancestors, remaining);
                }
                _ => return Ok(None),
            }
        }
        if let Some(Expr {
            kind: E::Await(value),
            ..
        }) = body.tail.as_deref()
        {
            return self.parse_composition(value, captures, ancestors, remaining);
        }
        Ok(None)
    }

    pub(super) fn take_composition(
        &self,
        body: &mut Block,
        captures: &[Param],
    ) -> Result<Option<Composition>, Diagnostic> {
        if let Some(statement) = body.stmts.first() {
            let value = match &statement.kind {
                S::Expr(Expr {
                    kind: E::Await(value),
                    ..
                }) => value,
                S::Let {
                    init:
                        Some(Expr {
                            kind: E::Await(value),
                            ..
                        }),
                    ..
                } => value,
                _ => return Ok(None),
            };
            let Some(mut composition) = self.composition(value, captures)? else {
                return Ok(None);
            };
            let statement = body.stmts.remove(0);
            if matches!(statement.kind, S::Let { .. }) {
                composition.binding = Binding::Local(statement);
            }
            return Ok(Some(composition));
        }
        if let Some(Expr {
            kind: E::Await(value),
            ..
        }) = body.tail.as_deref()
            && let Some(mut composition) = self.composition(value, captures)?
        {
            body.tail = None;
            composition.binding = Binding::Return;
            return Ok(Some(composition));
        }
        Ok(None)
    }
}

fn operation(path: &[String]) -> Option<Operation> {
    match path {
        [root, module, name] if root == "std" && module == "task" => match name.as_str() {
            "join" => Some(Operation::Join),
            "race" => Some(Operation::Race),
            _ => None,
        },
        _ => None,
    }
}

fn error(span: Span, message: &str) -> Diagnostic {
    Diagnostic::error("HUE-A004", message, span)
}

fn frame_field(index: usize) -> String {
    format!("<child {index}>")
}

fn result_field(index: usize) -> String {
    format!("<child result {index}>")
}

impl Composition {
    fn result_type(&self, span: Span) -> Type {
        let results = || {
            self.children
                .iter()
                .map(|child| child.result.clone())
                .collect()
        };
        match self.operation {
            Operation::Single => self.children[0].result.clone(),
            Operation::Join => Type {
                kind: T::Tuple(results()),
                span,
            },
            Operation::Race => Type {
                kind: T::Generic(path(&["std", "task", "Winner"]), results()),
                span,
            },
        }
    }

    pub(super) fn bind_result(&self, function: &mut Function) {
        let g = Generated(function.header);
        function.params.push(Param {
            name: OUTPUT.into(),
            mutable: false,
            ty: self.result_type(g.0),
            span: g.0,
        });
        let body = Arc::make_mut(&mut function.body);
        match &self.binding {
            Binding::Ignore => {}
            Binding::Return => body.tail = Some(Box::new(g.path(&[OUTPUT]))),
            Binding::Local(statement) => {
                let mut statement = statement.clone();
                let S::Let { init, .. } = &mut statement.kind else {
                    unreachable!()
                };
                *init = Some(g.path(&[OUTPUT]));
                body.stmts.insert(0, statement);
            }
        }
    }

    pub(super) fn fields(&self, g: &Generated) -> Vec<StructField> {
        let field = |name, ty| StructField {
            visibility: Visibility::Private,
            name,
            ty,
            serialization: None,
            forward: false,
            default: None,
            span: g.0,
        };
        let mut fields = Vec::new();
        for (index, child) in self.children.iter().enumerate() {
            let name = format!("{SCHEDULED_TASK_PREFIX}{}>", child.name);
            fields.push(field(frame_field(index), g.named(&[&name])));
            if self.operation == Operation::Join {
                fields.push(field(
                    result_field(index),
                    Type {
                        kind: T::Option(Box::new(child.result.clone())),
                        span: g.0,
                    },
                ));
            }
        }
        fields
    }

    pub(super) fn initializers(&self, g: &Generated) -> Vec<(String, Expr)> {
        let mut values = Vec::new();
        for (index, child) in self.children.iter().enumerate() {
            let arguments = child
                .arguments
                .iter()
                .map(|arg| capture_argument(arg, |name| g.capture(&capture_name(name), false)))
                .collect();
            let recipe = g.call(&child.name, arguments, AllocationEffect::Free);
            values.push((
                frame_field(index),
                method(g, recipe, "schedule", Vec::new(), AllocationEffect::Free),
            ));
            if self.operation == Operation::Join {
                values.push((result_field(index), g.expr(E::None)));
            }
        }
        values
    }

    pub(super) fn capture_equalities(&self, g: &Generated) -> Vec<Expr> {
        let mut clauses = Vec::new();
        self.capture_clauses(
            g,
            &g.path(&["result"]),
            &|name| g.capture(&capture_name(name), false),
            &mut clauses,
        );
        clauses
    }

    fn capture_clauses(
        &self,
        g: &Generated,
        frame: &Expr,
        argument: &dyn Fn(&str) -> Expr,
        clauses: &mut Vec<Expr>,
    ) {
        for (index, child) in self.children.iter().enumerate() {
            let child_frame = g.field(frame.clone(), &frame_field(index));
            let values: Vec<_> = child
                .arguments
                .iter()
                .map(|arg| capture_argument(arg, argument))
                .collect();
            for (param, value) in child.params.iter().zip(&values) {
                if matches!(&param.ty.kind, T::Named(parts) if !matches!(parts[0].as_str(), "bool" | "char" | "f32" | "f64"))
                {
                    clauses.push(g.binary(
                        BinOp::Eq,
                        g.field(child_frame.clone(), &capture_name(&param.name)),
                        value.clone(),
                    ));
                }
            }
            if let Some(nested) = &child.nested {
                nested.capture_clauses(
                    g,
                    &child_frame,
                    &|name| {
                        let index = child
                            .params
                            .iter()
                            .position(|param| param.name == name)
                            .expect("child operand is a parameter of its parent");
                        values[index].clone()
                    },
                    clauses,
                );
            }
        }
    }

    pub(super) fn requirements(&self, g: &Generated) -> Vec<Expr> {
        let mut result = Vec::new();
        let receiver = g.expr(E::Unary(UnOp::Deref, Box::new(g.path(&["self"]))));
        self.required_at(g, &receiver, &mut result);
        result
    }

    fn required_at(&self, g: &Generated, frame: &Expr, result: &mut Vec<Expr>) {
        for (index, child) in self.children.iter().enumerate() {
            let nested = g.field(frame.clone(), &frame_field(index));
            if child.has_requirements {
                let args = child
                    .params
                    .iter()
                    .map(|param| g.field(nested.clone(), &capture_name(&param.name)))
                    .collect();
                result.push(g.call(
                    &format!("<requirements {}>", child.name),
                    args,
                    AllocationEffect::Free,
                ));
            }
            if let Some(children) = &child.nested {
                children.required_at(g, &nested, result);
            }
        }
    }

    pub(super) fn cancel(&self, g: &Generated) -> Vec<Stmt> {
        (0..self.children.len())
            .map(|index| cancel_child(g, index))
            .collect()
    }

    pub(super) fn poll(
        &self,
        g: &Generated,
        pending: &impl Fn() -> Vec<Stmt>,
        cancellation_proof: Option<Stmt>,
        allocation: AllocationEffect,
    ) -> Result<Vec<Stmt>, Diagnostic> {
        if allocation == AllocationEffect::Free
            && self
                .children
                .iter()
                .any(|child| child.allocation == AllocationEffect::MayAllocate)
        {
            return Err(error(g.0, "Polling an allocating child requires async @fn"));
        }
        let cancelled = || {
            let mut steps = self.cancel(g);
            steps.push(g.store(g.capture(PHASE, true), g.number(CANCELLED)));
            steps.extend(cancellation_proof.clone());
            steps.push(g.statement(S::Return(Some(g.poll_case("Cancelled", None)))));
            steps
        };
        let poll = |index: usize| {
            method(
                g,
                g.capture(&frame_field(index), true),
                "poll",
                vec![g.path(&[CLOCK])],
                self.children[index].allocation,
            )
        };
        let mut steps = Vec::new();
        let mut output = None;
        for index in 0..self.children.len() {
            let ready_value = g.path(&["<ready value>"]);
            let mut ready = Vec::new();
            let value = match self.operation {
                Operation::Single => Some(ready_value),
                Operation::Join => {
                    ready.push(g.store(g.capture(&result_field(index), true), ready_value));
                    None
                }
                Operation::Race => {
                    ready.push(cancel_child(g, 1 - index));
                    // Keep running the parent's completion body with the winner.
                    let case = if index == 0 { "First" } else { "Second" };
                    let winner = g.call_path(
                        &["std", "task", "Winner", case],
                        vec![ready_value],
                        AllocationEffect::Free,
                    );
                    ready.push(g.store(g.path(&["<winner>"]), winner));
                    None
                }
            };
            let on_pending = if self.operation == Operation::Single {
                pending()
            } else {
                Vec::new()
            };
            let selection = g.expr(E::Match(
                Box::new(poll(index)),
                vec![
                    poll_arm(g, "Ready", Some("<ready value>"), ready, value),
                    poll_arm(g, "Pending", None, on_pending, None),
                    MatchArm {
                        pattern: MatchPattern::Wildcard,
                        span: g.0,
                        value: block(g, cancelled(), None),
                    },
                ],
            ));
            match self.operation {
                Operation::Single => output = Some(selection),
                Operation::Join => {
                    let missing = g.binary(
                        BinOp::Eq,
                        g.capture(&result_field(index), true),
                        g.expr(E::None),
                    );
                    steps.push(g.branch(missing, vec![g.statement(S::Expr(selection))]));
                }
                Operation::Race => {
                    if index == 0 {
                        steps.push(binding(
                            g,
                            "<winner>",
                            true,
                            Some(Type {
                                kind: T::Option(Box::new(self.result_type(g.0))),
                                span: g.0,
                            }),
                            g.expr(E::None),
                        ));
                    }
                    let no_winner = g.binary(BinOp::Eq, g.path(&["<winner>"]), g.expr(E::None));
                    steps.push(g.branch(no_winner, vec![g.statement(S::Expr(selection))]));
                }
            }
        }
        let output = match self.operation {
            Operation::Single => output.expect("single child result"),
            Operation::Join => {
                let mut pair = Vec::new();
                for index in 0..2 {
                    let name = result_field(index);
                    steps.push(binding(g, &name, false, None, g.capture(&name, true)));
                    steps.push(g.branch(
                        g.binary(BinOp::Eq, g.path(&[&name]), g.expr(E::None)),
                        pending(),
                    ));
                    pair.push(method(
                        g,
                        g.path(&[&name]),
                        "inner",
                        Vec::new(),
                        AllocationEffect::Free,
                    ));
                }
                g.expr(E::Tuple(pair))
            }
            Operation::Race => {
                let winner = g.path(&["<winner>"]);
                steps.push(g.branch(
                    g.binary(BinOp::Eq, winner.clone(), g.expr(E::None)),
                    pending(),
                ));
                method(g, winner, "inner", Vec::new(), AllocationEffect::Free)
            }
        };
        steps.push(binding(
            g,
            OUTPUT,
            false,
            Some(self.result_type(g.0)),
            output,
        ));
        Ok(steps)
    }
}

fn capture_argument(arg: &Expr, value: impl FnOnce(&str) -> Expr) -> Expr {
    match &arg.kind {
        E::Path(parts) => value(&parts[0]),
        _ => arg.clone(),
    }
}

fn binding(g: &Generated, name: &str, mutable: bool, ty: Option<Type>, value: Expr) -> Stmt {
    g.statement(S::Let {
        name: name.into(),
        mutable,
        ty,
        init: Some(value),
    })
}

fn cancel_child(g: &Generated, index: usize) -> Stmt {
    g.statement(S::Expr(method(
        g,
        g.capture(&frame_field(index), true),
        "cancel",
        Vec::new(),
        AllocationEffect::Free,
    )))
}

fn method(
    g: &Generated,
    receiver: Expr,
    name: &str,
    arguments: Vec<Expr>,
    allocation: AllocationEffect,
) -> Expr {
    g.expr(E::Method(
        Box::new(receiver),
        name.into(),
        arguments,
        allocation,
    ))
}

fn block(g: &Generated, statements: Vec<Stmt>, tail: Option<Expr>) -> Expr {
    g.expr(E::Block(g.block(statements, tail)))
}

fn poll_arm(
    g: &Generated,
    variant: &str,
    binding: Option<&str>,
    statements: Vec<Stmt>,
    tail: Option<Expr>,
) -> MatchArm {
    MatchArm {
        pattern: MatchPattern::Variant {
            path: path(&["std", "task", "Poll", variant]),
            payload: match binding {
                Some(name) => VariantPattern::Tuple(vec![PayloadPattern::Bind(name.into())]),
                None => VariantPattern::Unit,
            },
        },
        span: g.0,
        value: block(g, statements, tail),
    }
}
