use std::collections::{BTreeMap, BTreeSet};

use crate::{
    diag::{Diagnostic, Related, Span},
    syntax::{
        BinOp, Block, Expr, ExprKind as E, Function, ImplDecl, StmtKind as S, TraitDecl, Type,
        TypeKind as T, UnOp,
    },
};

pub(crate) fn trait_reference(ty: &Type) -> Option<(&[String], &[Type])> {
    match &ty.kind {
        T::Named(path) => Some((path, &[])),
        T::Generic(path, args) => Some((path, args)),
        _ => None,
    }
}

pub(crate) fn canonical_name(name: &str) -> &str {
    match name {
        "usize" => "u64",
        "isize" => "i64",
        _ => name,
    }
}

pub(crate) fn is_named_concrete(name: &str) -> bool {
    matches!(
        canonical_name(name),
        "bool" | "char" | "str" | "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64"
    )
}

pub(crate) fn concrete_type_key(ty: &Type) -> Option<String> {
    type_key(ty, &BTreeMap::new())
}

fn type_key(ty: &Type, parameters: &BTreeMap<&str, String>) -> Option<String> {
    let key = |inner| type_key(inner, parameters);
    Some(match &ty.kind {
        T::Named(path) => match path.as_slice() {
            [name] if is_named_concrete(name) => canonical_name(name).into(),
            [name] => parameters.get(name.as_str())?.clone(),
            _ => return None,
        },
        T::Unit => "()".into(),
        T::InlineArray(inner, count) => format!("[{}; {count}]", key(inner)?),
        T::HeapArray(inner) => format!("@[{}]", key(inner)?),
        T::Owner(inner) => format!("@{}", key(inner)?),
        T::Slice(inner) => format!("[{}]", key(inner)?),
        T::Option(inner) => format!("Option<{}>", key(inner)?),
        T::Pointer { mutable, inner } => {
            let prefix = if *mutable { "&mut " } else { "&" };
            format!("{prefix}{}", key(inner)?)
        }
        T::Generic(..) | T::Error => return None,
    })
}

pub(crate) fn validate_declaration(
    declaration: &TraitDecl,
    span: Span,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut generics = BTreeMap::from([("Self", "Self".into())]);
    for name in &declaration.generics {
        if generics.contains_key(name.as_str()) || is_named_concrete(name) {
            diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!(
                    "duplicate or reserved type parameter '{name}' in trait '{}'",
                    declaration.name
                ),
                span,
            ));
        } else {
            generics.insert(name.as_str(), name.clone());
        }
    }
    let mut methods = BTreeSet::new();
    for method in &declaration.methods {
        let f = &method.function;
        if !methods.insert(f.name.as_str()) {
            diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!("duplicate trait method '{}'", f.name),
                method.span,
            ));
        }
        if method.has_body {
            diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "default trait method bodies are outside the supported subset; declare a signature ending in ';'",
                method.span,
            ));
        }
        if !f.generics.is_empty() {
            diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "method-level generic parameters require generic dispatch support",
                method.span,
            ));
        }
        let mut names = BTreeMap::new();
        for (index, parameter) in f.params.iter().enumerate() {
            if parameter.name == "result"
                || names
                    .insert(parameter.name.as_str(), parameter.name.as_str())
                    .is_some()
            {
                diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    format!("duplicate or reserved parameter '{}'", parameter.name),
                    parameter.span,
                ));
            }
            if parameter.name == "self" && index != 0 {
                diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "the trait receiver must be the first parameter",
                    parameter.span,
                ));
            }
        }
        for ty in f.params.iter().map(|p| &p.ty).chain(f.ret.iter()) {
            if type_key(ty, &generics).is_none() {
                diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "trait method signatures currently require supported types, Self or a declared trait type parameter",
                    ty.span,
                ));
            }
        }
        for (clauses, postcondition) in [(&f.requires, false), (&f.ensures, true)] {
            if postcondition {
                names.insert("result", "result");
            }
            for expression in clauses {
                if !predicate_may_be_boolean(expression, f, postcondition)
                    || normalize_contract(expression, &names, true).is_none()
                {
                    let mut diagnostic = Diagnostic::error(
                        "HUE-R010",
                        "trait contract needs a supported Boolean predicate over declared names",
                        expression.span,
                    );
                    diagnostic.required.push("A predicate over declared parameters, optionally result for a postcondition".into());
                    diagnostic.help.push(
                        "Use comparisons, Boolean logic, lengths or tracked array indexing.".into(),
                    );
                    diagnostics.push(diagnostic);
                }
            }
        }
    }
}

fn predicate_may_be_boolean(expr: &Expr, function: &Function, postcondition: bool) -> bool {
    match &expr.kind {
        E::Bool(_) => true,
        E::Path(path) => {
            let [name] = path.as_slice() else {
                return false;
            };
            let ty = if name == "result" && postcondition {
                function.ret.as_ref()
            } else {
                function
                    .params
                    .iter()
                    .find(|param| &param.name == name)
                    .map(|param| &param.ty)
            };
            matches!(ty.map(|ty| &ty.kind), Some(T::Named(path)) if matches!(path.as_slice(), [name] if name == "bool" || !is_named_concrete(name)))
        }
        E::Unary(UnOp::Not, operand) => predicate_may_be_boolean(operand, function, postcondition),
        E::Binary(BinOp::And | BinOp::Or, l, r) => {
            predicate_may_be_boolean(l, function, postcondition)
                && predicate_may_be_boolean(r, function, postcondition)
        }
        E::Binary(BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, ..)
        | E::Index(..)
        | E::Quantified { .. } => true,
        E::Method(_, name, args) => name == "inner" && args.is_empty(),
        _ => false,
    }
}

pub(crate) fn instantiate(
    declaration: &TraitDecl,
    declaration_span: Span,
    implementation: &ImplDecl,
    args: &[Type],
    span: Span,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<(String, Function, Span, Span)> {
    if declaration.generics.len() != args.len()
        || args.iter().any(|arg| concrete_type_key(arg).is_none())
    {
        let mut diagnostic = Diagnostic::error(
            "HUE-R009",
            format!(
                "trait '{}' needs {} supported concrete type arguments",
                declaration.name,
                declaration.generics.len()
            ),
            implementation.trait_ty.span,
        );
        diagnostic.related.push(Related {
            span: declaration_span,
            message: "trait declared here".into(),
        });
        diagnostics.push(diagnostic);
        return Vec::new();
    }

    let arguments = declaration
        .generics
        .iter()
        .map(String::as_str)
        .zip(args)
        .chain([("Self", &implementation.target)])
        .collect::<BTreeMap<_, _>>();
    let mut methods = BTreeMap::new();
    for method in &implementation.methods {
        let name = method.function.name.as_str();
        if methods.contains_key(name) {
            diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!("duplicate implementation of trait method '{name}'"),
                method.span,
            ));
        } else {
            methods.insert(name, method);
        }
    }

    let mut functions = Vec::new();
    for required in &declaration.methods {
        let name = required.function.name.as_str();
        let Some(method) = methods.remove(name) else {
            let mut diagnostic = Diagnostic::error(
                "HUE-R009",
                format!("implementation is missing required method '{name}'"),
                span,
            );
            diagnostic.related.push(Related {
                span: required.span,
                message: "required method".into(),
            });
            diagnostics.push(diagnostic);
            continue;
        };
        if !method.has_body {
            diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "trait implementation methods need a body",
                method.span,
            ));
            continue;
        }
        let mut function = method.function.clone();
        let contract = &required.function;
        let mut expected = contract.clone();
        substitute_signature(&mut expected, &arguments);
        let self_type = BTreeMap::from([("Self", &implementation.target)]);
        substitute_signature(&mut function, &self_type);
        substitute_block(&mut function.body, &self_type);
        if !same_signature(&expected, &function) {
            let mut diagnostic = Diagnostic::error(
                "HUE-R009",
                format!("implementation signature does not match trait method '{name}'"),
                method.span,
            );
            diagnostic.related.push(Related {
                span: required.span,
                message: "required signature, with Self and type arguments substituted".into(),
            });
            diagnostics.push(diagnostic);
            continue;
        }
        let mut renamed = contract
            .params
            .iter()
            .zip(&function.params)
            .map(|(from, to)| (from.name.as_str(), to.name.as_str()))
            .collect::<BTreeMap<_, _>>();
        if function.params.iter().any(|arg| arg.name == "result")
            || renamed.values().collect::<BTreeSet<_>>().len() != function.params.len()
        {
            diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "trait implementation parameter names must be distinct and reserve result",
                method.span,
            ));
            continue;
        }
        let mut parameters = function
            .params
            .iter()
            .map(|p| (p.name.as_str(), p.name.as_str()))
            .collect::<BTreeMap<_, _>>();
        let requires = inherit_requirements(
            &contract.requires,
            &function.requires,
            &renamed,
            &parameters,
            &function,
        );
        renamed.insert("result", "result");
        parameters.insert("result", "result");
        let ensures = inherit_guarantees(
            &contract.ensures,
            &function.ensures,
            &renamed,
            &parameters,
            &function,
        );
        let requires_unproven = requires.is_none();
        let ensures_unproven = ensures.is_none();
        let (Some(requires), Some(ensures)) = (requires, ensures) else {
            let mut diagnostic = Diagnostic::error(
                "HUE-R010",
                format!("cannot verify altered contract for trait method '{name}'"),
                method.span,
            );
            diagnostic.status = Some("UNPROVEN".into());
            if requires_unproven {
                diagnostic.required.push(
                    "The trait requirements must imply every implementation requirement.".into(),
                );
                diagnostic.reason.push("The checker could not establish the implementation requirements using the trait's published preconditions.".into());
                diagnostic
                    .related
                    .extend(contract.requires.iter().map(|clause| Related {
                        span: clause.span,
                        message: "Requirement published by the trait".into(),
                    }));
                diagnostic
                    .related
                    .extend(function.requires.iter().map(|clause| Related {
                        span: clause.span,
                        message: "Requirement proposed by the implementation".into(),
                    }));
            }
            if ensures_unproven {
                diagnostic
                    .required
                    .push("The implementation guarantees must imply every trait guarantee.".into());
                diagnostic.reason.push("The checker could not establish that the supplied postconditions preserve the trait's guarantees.".into());
                diagnostic
                    .related
                    .extend(contract.ensures.iter().map(|clause| Related {
                        span: clause.span,
                        message: "Guarantee published by the trait".into(),
                    }));
                diagnostic
                    .related
                    .extend(function.ensures.iter().map(|clause| Related {
                        span: clause.span,
                        message: "Guarantee proposed by the implementation".into(),
                    }));
            }
            diagnostic.help.push("Omit a method's directives to inherit the trait contract. To refine it, use weaker scalar requirements or keep all inherited guarantees and add narrower ones.".into());
            diagnostic.related.push(Related {
                span: required.span,
                message: "original trait contract".into(),
            });
            diagnostics.push(diagnostic);
            continue;
        };
        function.requires = requires;
        function.ensures = ensures;
        functions.push((name.into(), function, method.span, required.span));
    }
    for (name, method) in methods {
        diagnostics.push(Diagnostic::error(
            "HUE-R009",
            format!(
                "method '{name}' is not declared in trait '{}'",
                declaration.name
            ),
            method.span,
        ));
    }
    functions
}

fn same_signature(trait_fn: &Function, impl_fn: &Function) -> bool {
    let output = |f: &Function| {
        f.ret
            .as_ref()
            .map_or_else(|| Some("()".into()), concrete_type_key)
    };
    let matching_return = output(trait_fn)
        .zip(output(impl_fn))
        .is_some_and(|(a, b)| a == b);
    matching_return
        && trait_fn.generics.is_empty()
        && impl_fn.generics.is_empty()
        && trait_fn.unsafe_fn == impl_fn.unsafe_fn
        && trait_fn.params.len() == impl_fn.params.len()
        && trait_fn.params.iter().zip(&impl_fn.params).all(|(a, b)| {
            (a.name == "self") == (b.name == "self")
                && concrete_type_key(&a.ty)
                    .zip(concrete_type_key(&b.ty))
                    .is_some_and(|(a, b)| a == b)
        })
}

fn substitute_signature(f: &mut Function, arguments: &BTreeMap<&str, &Type>) {
    for t in f
        .params
        .iter_mut()
        .map(|p| &mut p.ty)
        .chain(f.ret.iter_mut())
    {
        substitute_type(t, arguments);
    }
}

fn substitute_type(ty: &mut Type, arguments: &BTreeMap<&str, &Type>) {
    match &mut ty.kind {
        T::Named(path) => {
            if let [name] = path.as_slice()
                && let Some(value) = arguments.get(name.as_str())
            {
                ty.kind = value.kind.clone();
            }
        }
        T::Pointer { inner, .. }
        | T::InlineArray(inner, _)
        | T::HeapArray(inner)
        | T::Owner(inner)
        | T::Slice(inner)
        | T::Option(inner) => substitute_type(inner, arguments),
        T::Generic(_, types) => {
            for inner in types {
                substitute_type(inner, arguments);
            }
        }
        T::Unit | T::Error => {}
    }
}

fn substitute_block(block: &mut Block, arguments: &BTreeMap<&str, &Type>) {
    for statement in &mut block.stmts {
        match &mut statement.kind {
            S::Let { ty, init, .. } => {
                if let Some(ty) = ty {
                    substitute_type(ty, arguments);
                }
                if let Some(value) = init {
                    substitute_expr(value, arguments);
                }
            }
            S::Expr(expr) | S::Assert(expr) | S::Return(Some(expr)) => {
                substitute_expr(expr, arguments);
            }
            S::While {
                condition, body, ..
            } => {
                substitute_expr(condition, arguments);
                substitute_block(body, arguments);
            }
            S::Loop { body, .. } => substitute_block(body, arguments),
            S::For { iterable, body, .. } => {
                substitute_expr(iterable, arguments);
                substitute_block(body, arguments);
            }
            S::Break | S::Continue | S::Return(None) => {}
        }
    }
    if let Some(tail) = &mut block.tail {
        substitute_expr(tail, arguments);
    }
}

fn substitute_expr(expr: &mut Expr, arguments: &BTreeMap<&str, &Type>) {
    match &mut expr.kind {
        E::Block(block) | E::Unsafe(block) | E::ComptimeBlock(block) => {
            substitute_block(block, arguments);
        }
        E::If {
            condition,
            then_block,
            else_expr,
        } => {
            substitute_expr(condition, arguments);
            substitute_block(then_block, arguments);
            if let Some(otherwise) = else_expr {
                substitute_expr(otherwise, arguments);
            }
        }
        E::Call(receiver, args) | E::Method(receiver, _, args) => {
            substitute_expr(receiver, arguments);
            for argument in args {
                substitute_expr(argument, arguments);
            }
        }
        E::Array(elements) | E::HeapArray(elements) => {
            for element in elements {
                substitute_expr(element, arguments);
            }
        }
        E::Binary(_, left, right) | E::Assign(_, left, right) | E::Index(left, right) => {
            substitute_expr(left, arguments);
            substitute_expr(right, arguments);
        }
        E::Unary(_, inner) | E::Comptime(inner) => substitute_expr(inner, arguments),
        E::Quantified {
            start,
            end,
            predicate,
            ..
        } => {
            substitute_expr(start, arguments);
            substitute_expr(end, arguments);
            substitute_expr(predicate, arguments);
        }
        _ => {}
    }
}

fn normalize_clauses(
    clauses: &[Expr],
    parameters: &BTreeMap<&str, &str>,
    keep_span: bool,
) -> Option<Vec<Expr>> {
    clauses
        .iter()
        .map(|clause| normalize_contract(clause, parameters, keep_span))
        .collect()
}

fn inherit_requirements(
    original: &[Expr],
    supplied: &[Expr],
    rename: &BTreeMap<&str, &str>,
    parameters: &BTreeMap<&str, &str>,
    function: &Function,
) -> Option<Vec<Expr>> {
    let inherited = normalize_clauses(original, rename, true)?;
    if supplied.is_empty() {
        return Some(inherited);
    }
    let origin = normalize_clauses(original, rename, false)?;
    let refinement = normalize_clauses(supplied, parameters, false)?;
    let scope = ContractScope::new(function, false);
    // Keep partial predicates in their established evaluation order. A
    // weakened requirement is erased after checking this implication, so
    // all its new or reordered predicates need independently known types
    // and total semantics. For example, an indexed read still needs its
    // preceding bounds guard.
    if origin.starts_with(&refinement)
        || (refinement.iter().all(|expr| total_boolean(expr, &scope))
            && implies(&origin, &refinement, &scope))
    {
        return Some(inherited);
    }
    None
}

fn inherit_guarantees(
    original: &[Expr],
    supplied: &[Expr],
    rename: &BTreeMap<&str, &str>,
    parameters: &BTreeMap<&str, &str>,
    function: &Function,
) -> Option<Vec<Expr>> {
    let mut inherited = normalize_clauses(original, rename, true)?;
    if supplied.is_empty() {
        return Some(inherited);
    }
    let origin = normalize_clauses(original, rename, false)?;
    let refinement = normalize_clauses(supplied, parameters, false)?;
    if !implies(&refinement, &origin, &ContractScope::new(function, true)) {
        return None;
    }
    // Publish the inherited guarantees first, in their original order.
    // Semantic analysis and the verifier also check each extra guarantee at
    // every normal return, with no extra assumptions about the implementation.
    for (spanned, normalized) in supplied.iter().zip(refinement) {
        if !origin.contains(&normalized) {
            inherited.push(spanned.clone());
        }
    }
    Some(inherited)
}

struct ContractScope<'a> {
    types: BTreeMap<&'a str, &'a Type>,
}

impl<'a> ContractScope<'a> {
    fn new(function: &'a Function, postcondition: bool) -> Self {
        let mut types = function
            .params
            .iter()
            .map(|p| (p.name.as_str(), &p.ty))
            .collect::<BTreeMap<_, _>>();
        if postcondition && let Some(result) = &function.ret {
            types.insert("result", result);
        }
        Self { types }
    }

    fn named_type(&self, name: &str) -> Option<&str> {
        let T::Named(path) = &self.types.get(name)?.kind else {
            return None;
        };
        let [name] = path.as_slice() else { return None };
        Some(canonical_name(name))
    }

    fn integer_domain(&self, name: &str) -> Option<Interval> {
        let (sign, bits) = self.named_type(name)?.split_at_checked(1)?;
        let bits = bits.parse::<u32>().ok()?;
        if !matches!(bits, 8 | 16 | 32 | 64) {
            return None;
        }
        match sign {
            "i" => {
                let bound = 1_i128 << (bits - 1);
                Some(Interval {
                    min: -bound,
                    max: bound - 1,
                })
            }
            "u" => Some(Interval {
                min: 0,
                max: (1_i128 << bits) - 1,
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct Interval {
    min: i128,
    max: i128,
}

impl Interval {
    fn intersect(&mut self, other: Self) {
        self.min = self.min.max(other.min);
        self.max = self.max.min(other.max);
    }

    fn implies(self, target: Self) -> bool {
        self.min > self.max || (self.min >= target.min && self.max <= target.max)
    }
}

fn implies(source: &[Expr], target: &[Expr], scope: &ContractScope<'_>) -> bool {
    if source.starts_with(target) {
        return true;
    }
    let mut assumptions = Vec::new();
    let mut goals = Vec::new();
    for expr in source {
        conjuncts(expr, &mut assumptions);
    }
    for expr in target {
        conjuncts(expr, &mut goals);
    }

    let mut bounds: BTreeMap<&str, Interval> = BTreeMap::new();
    for assumption in &assumptions {
        if let Some((name, interval)) = integer_atom(assumption, scope) {
            bounds
                .entry(name)
                .and_modify(|previous| previous.intersect(interval))
                .or_insert(interval);
        }
    }
    goals.iter().all(|goal| {
        matches!(goal.kind, E::Bool(true))
            || assumptions.contains(goal)
            || integer_atom(goal, scope).is_some_and(|(name, interval)| {
                bounds
                    .get(name)
                    .copied()
                    .or_else(|| scope.integer_domain(name))
                    .is_some_and(|known| known.implies(interval))
            })
    })
}

fn conjuncts<'a>(expr: &'a Expr, into: &mut Vec<&'a Expr>) {
    if let E::Binary(BinOp::And, left, right) = &expr.kind {
        conjuncts(left, into);
        conjuncts(right, into);
    } else {
        into.push(expr);
    }
}

fn total_boolean(expr: &Expr, scope: &ContractScope<'_>) -> bool {
    match &expr.kind {
        E::Bool(_) => true,
        E::Path(_) => path_name(expr).and_then(|name| scope.named_type(name)) == Some("bool"),
        E::Unary(UnOp::Not, operand) => total_boolean(operand, scope),
        E::Binary(BinOp::And | BinOp::Or | BinOp::Eq | BinOp::Ne, left, right)
            if total_boolean(left, scope) && total_boolean(right, scope) =>
        {
            true
        }
        _ => integer_atom(expr, scope).is_some(),
    }
}

fn integer_atom<'a>(expr: &'a Expr, scope: &ContractScope<'_>) -> Option<(&'a str, Interval)> {
    let E::Binary(op, left, right) = &expr.kind else {
        return None;
    };
    let (name, literal, op) =
        if let (Some(name), Some(literal)) = (path_name(left), integer_literal(right)) {
            (name, literal, *op)
        } else {
            let reverse = match op {
                BinOp::Eq => BinOp::Eq,
                BinOp::Lt => BinOp::Gt,
                BinOp::Le => BinOp::Ge,
                BinOp::Gt => BinOp::Lt,
                BinOp::Ge => BinOp::Le,
                _ => return None,
            };
            (path_name(right)?, integer_literal(left)?, reverse)
        };
    let mut domain = scope.integer_domain(name)?;
    // Reject out-of-domain literals here even if their mathematical
    // comparison would be implied. Typed Hue would reject such a literal.
    if !(domain.min..=domain.max).contains(&literal) {
        return None;
    }
    let limit = match op {
        BinOp::Eq => Interval {
            min: literal,
            max: literal,
        },
        BinOp::Lt => Interval {
            min: domain.min,
            max: literal - 1,
        },
        BinOp::Le => Interval {
            min: domain.min,
            max: literal,
        },
        BinOp::Gt => Interval {
            min: literal + 1,
            max: domain.max,
        },
        BinOp::Ge => Interval {
            min: literal,
            max: domain.max,
        },
        _ => return None,
    };
    domain.intersect(limit);
    Some((name, domain))
}

fn path_name(expr: &Expr) -> Option<&str> {
    let E::Path(path) = &expr.kind else {
        return None;
    };
    let [name] = path.as_slice() else { return None };
    Some(name)
}

fn integer_literal(expr: &Expr) -> Option<i128> {
    match &expr.kind {
        E::Int(value) => i128::try_from(*value).ok(),
        E::Unary(UnOp::Neg, magnitude) => {
            let E::Int(value) = magnitude.kind else {
                return None;
            };
            // A negative zero literal still requires a signed context. The
            // canonical scalar overlap accepted by this tactic uses positive
            // magnitude for negated literals.
            (value != 0)
                .then(|| i128::try_from(value).ok()?.checked_neg())
                .flatten()
        }
        _ => None,
    }
}

fn normalize_contract(
    expression: &Expr,
    parameters: &BTreeMap<&str, &str>,
    keep_span: bool,
) -> Option<Expr> {
    normalize_scoped(expression, parameters, keep_span, &[])
}

fn normalize_scoped(
    expression: &Expr,
    parameters: &BTreeMap<&str, &str>,
    keep_span: bool,
    binders: &[(&str, String)],
) -> Option<Expr> {
    let recurse = |expr| normalize_scoped(expr, parameters, keep_span, binders).map(Box::new);
    let kind = match &expression.kind {
        E::Path(path) => {
            let [name] = path.as_slice() else { return None };
            let renamed = binders
                .iter()
                .rev()
                .find(|(original, _)| *original == name)
                .map(|(_, normalized)| normalized.as_str())
                .or_else(|| parameters.get(name.as_str()).copied())?;
            E::Path(vec![renamed.into()])
        }
        E::Int(_) | E::Bool(_) | E::None | E::Char(_) => expression.kind.clone(),
        E::Unary(op @ (UnOp::Not | UnOp::Neg), value) => E::Unary(*op, recurse(value)?),
        E::Binary(
            op @ (BinOp::Eq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::And
            | BinOp::Or
            | BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Rem),
            a,
            b,
        ) => E::Binary(*op, recurse(a)?, recurse(b)?),
        E::Method(receiver, name, arguments)
            if matches!(name.as_str(), "len" | "inner") && arguments.is_empty() =>
        {
            E::Method(recurse(receiver)?, name.clone(), Vec::new())
        }
        E::Index(receiver, index) => E::Index(recurse(receiver)?, recurse(index)?),
        E::Quantified {
            binder,
            start,
            end,
            predicate,
        } => {
            let mut scope = binders.to_vec();
            // A non-source name prevents accidental capture when a trait
            // parameter is renamed to the spelling of a quantified binder.
            let fresh = format!("<proof binder {}>", scope.len());
            scope.push((binder, fresh.clone()));
            E::Quantified {
                binder: fresh,
                start: recurse(start)?,
                end: recurse(end)?,
                predicate: Box::new(normalize_scoped(predicate, parameters, keep_span, &scope)?),
            }
        }
        _ => return None,
    };
    Some(Expr {
        kind,
        span: if keep_span {
            expression.span
        } else {
            Span::default()
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::{self, ItemKind};

    fn refine(source: &str) -> (Vec<Function>, Vec<Diagnostic>) {
        let (module, mut diagnostics) = syntax::parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let mut items = module.items.into_iter();
        let declaration = items.next().unwrap();
        let implementation = items.next().unwrap();
        let ItemKind::Trait(trait_decl) = declaration.kind else {
            panic!("expected trait declaration");
        };
        let ItemKind::Impl(implementation_decl) = implementation.kind else {
            panic!("expected trait implementation");
        };
        validate_declaration(&trait_decl, declaration.span, &mut diagnostics);
        let methods = instantiate(
            &trait_decl,
            declaration.span,
            &implementation_decl,
            &[],
            implementation.span,
            &mut diagnostics,
        );
        (
            methods
                .into_iter()
                .map(|(_, method, _, _)| method)
                .collect(),
            diagnostics,
        )
    }

    #[test]
    fn inherited_checks_survive_variance_and_all_narrower_guarantees_are_kept() {
        let (methods, diagnostics) = refine(
            r"
            trait Positive {
                [#requires: { n > 5 && n < 20 }]
                [#ensures: { result >= 0 }]
                fn get(n: i32) -> i32;
            }
            impl Positive for i32 {
                [#requires: { 0 <= value }]
                [#ensures: { result > 4 && result < 20 }]
                fn get(value: i32) -> i32 { value }
            }
        ",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let method = &methods[0];
        let E::Binary(BinOp::And, left, _) = &method.requires[0].kind else {
            panic!("expected inherited requirement");
        };
        let E::Binary(BinOp::Gt, operand, _) = &left.kind else {
            panic!("expected inherited bound");
        };
        assert_eq!(path_name(operand), Some("value"));
        assert_eq!(method.ensures.len(), 2);
        assert!(matches!(method.ensures[0].kind, E::Binary(BinOp::Ge, ..)));
        assert!(matches!(method.ensures[1].kind, E::Binary(BinOp::And, ..)));
    }

    #[test]
    fn stronger_requirements_and_weaker_guarantees_are_rejected_separately() {
        for (requires, ensures, missing) in [
            ("n > 5", "result > 0", "requirements"),
            ("n >= 5", "result >= 0", "guarantees"),
        ] {
            let source = format!(
                r"
                trait Positive {{
                    [#requires: {{ n >= 5 }}]
                    [#ensures: {{ result > 0 }}]
                    fn get(n: i32) -> i32;
                }}
                impl Positive for i32 {{
                    [#requires: {{ {requires} }}]
                    [#ensures: {{ {ensures} }}]
                    fn get(n: i32) -> i32 {{ n }}
                }}
            "
            );
            let (methods, diagnostics) = refine(&source);
            assert!(methods.is_empty());
            assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
            assert_eq!(diagnostics[0].status.as_deref(), Some("UNPROVEN"));
            assert_eq!(diagnostics[0].required.len(), 1);
            assert!(diagnostics[0].required[0].contains(missing));
        }
    }

    #[test]
    fn erased_refinements_require_defined_and_well_typed_predicates() {
        for (signature, inherited, requirement) in [
            ("i: u8", "[#requires: { i > 0 }]", "i >= -0"),
            ("i: u8", "[#requires: { i > 0 }]", "i < 256"),
            (
                "items: &[i32], i: usize",
                "[#requires: { i < items.len() }] [#requires: { items[i] > 0 }]",
                "items[i] > 0",
            ),
        ] {
            let source = format!(
                r"
                trait Positive {{
                    {inherited}
                    fn get({signature}) -> i32;
                }}
                impl Positive for i32 {{
                    [#requires: {{ {requirement} }}]
                    fn get({signature}) -> i32 {{ 1 }}
                }}
            "
            );
            let (methods, diagnostics) = refine(&source);
            assert!(methods.is_empty(), "{requirement}");
            assert_eq!(diagnostics[0].code, "HUE-R010");
            assert!(diagnostics[0].related.len() >= 3);
        }
    }

    #[test]
    fn inherited_quantifiers_rename_binders_without_capturing_parameters() {
        let (methods, diagnostics) = refine(
            r"
            trait Predicate {
                [#ensures: { for j in 0..limit { j < limit } }]
                fn check(limit: usize);
            }
            impl Predicate for i32 {
                [#ensures: { for index in 0..j { index < j } }]
                fn check(j: usize) {}
            }
        ",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(methods[0].ensures.len(), 1);
        let E::Quantified {
            binder,
            end,
            predicate,
            ..
        } = &methods[0].ensures[0].kind
        else {
            panic!("expected inherited quantifier");
        };
        let E::Binary(BinOp::Lt, left, right) = &predicate.kind else {
            panic!("expected quantified predicate");
        };
        assert_eq!(path_name(end), Some("j"));
        assert_eq!(path_name(right), Some("j"));
        assert_ne!(binder, "j");
        assert_eq!(path_name(left), Some(binder.as_str()));
    }
}
