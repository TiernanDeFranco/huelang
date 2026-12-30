//! Specialize typed, immutable scalar expressions after checking the entire
//! source. Never speculate about loads, interpolation, or mutable state.
use naga::{
    Block, Expression as Expr, Function, Handle, Literal, Module, Range, Span, Statement as St,
    proc::{ConstantEvaluator, ExpressionKindTracker, Layouter},
};

type Value = Handle<Expr>;
type Facts = Vec<Option<Value>>;

pub(super) fn specialize(module: &mut Module) {
    // Use the same WGSL evaluator as the front end. Handles in Facts always
    // refer to this scratch arena, never to a caller's or callee's expressions.
    let mut scratch = Module::default();
    let mut kinds = ExpressionKindTracker::new();
    let mut layout = Layouter::default();
    let mut folder = Folder {
        source: module,
        evaluator: ConstantEvaluator::for_wgsl_module(&mut scratch, &mut kinds, &mut layout, false),
        remaining: 65536,
    };
    let plans: Vec<_> = module
        .functions
        .iter()
        .map(|(_, f)| f)
        .chain(module.entry_points.iter().map(|ep| &ep.function))
        .map(|f| folder.plan(f))
        .collect();
    let functions = module
        .functions
        .iter_mut()
        .map(|(_, f)| f)
        .chain(module.entry_points.iter_mut().map(|ep| &mut ep.function));
    for (f, plan) in functions.zip(plans) {
        // Debug names otherwise keep discarded let bindings alive in compact.
        f.named_expressions.clear();
        if let Some(values) = plan {
            rewrite(&mut f.body, &values);
            for (handle, expr) in f.expressions.iter_mut() {
                if let Some(value) = values[handle.index()] {
                    *expr = Expr::Literal(value);
                }
            }
        }
    }
}

struct Folder<'a> {
    source: &'a Module,
    evaluator: ConstantEvaluator<'a>,
    remaining: usize,
}

impl Folder<'_> {
    fn plan(&mut self, f: &Function) -> Option<Vec<Option<Literal>>> {
        let facts = self.analyze(f, &[], 0)?;
        Some(facts.into_iter().map(|fact| self.literal(fact?)).collect())
    }

    fn literal(&self, value: Value) -> Option<Literal> {
        match self.evaluator.to_ctx().global_expressions[value] {
            Expr::Literal(v @ (Literal::Bool(_) | Literal::I32(_) | Literal::U32(_))) => Some(v),
            Expr::Literal(Literal::F32(v)) if v == 0.0 || v.is_normal() => Some(Literal::F32(v)),
            _ => None,
        }
    }

    fn evaluate(&mut self, expr: Expr) -> Option<Value> {
        // An operation outside the constant evaluator's domain stays on the GPU.
        let value = self
            .evaluator
            .try_eval_and_append(expr, Span::UNDEFINED)
            .ok()?;
        self.literal(value)?;
        Some(value)
    }

    fn analyze(&mut self, f: &Function, args: &[Value], depth: usize) -> Option<Facts> {
        // Charge before allocating. A small DAG of nested calls can otherwise
        // grow exponentially when specializing from many different call sites.
        if depth > 32 {
            return None;
        }
        self.remaining = self.remaining.checked_sub(f.expressions.len() + 1)?;
        let mut facts = vec![None; f.expressions.len()];
        for (handle, expr) in f.expressions.iter() {
            facts[handle.index()] = match *expr {
                Expr::FunctionArgument(i) => args.get(i as usize).copied(),
                Expr::Literal(v) => self.evaluate(Expr::Literal(v)),
                Expr::Constant(c) => {
                    match self.source.global_expressions[self.source.constants[c].init] {
                        Expr::Literal(v) => self.evaluate(Expr::Literal(v)),
                        _ => None,
                    }
                }
                _ => None,
            };
        }
        self.scan(f, &f.body, &mut facts, depth)?;
        Some(facts)
    }

    fn call(
        &mut self,
        f: &Function,
        arguments: &[Value],
        facts: &[Option<Value>],
        depth: usize,
    ) -> Option<Value> {
        let St::Return {
            value: Some(result),
        } = f.body.last()?
        else {
            return None;
        };
        let args = arguments
            .iter()
            .map(|a| facts[a.index()])
            .collect::<Option<Vec<_>>>()?;
        self.analyze(f, &args, depth + 1)?[result.index()]
    }

    fn scan(&mut self, f: &Function, block: &Block, facts: &mut Facts, depth: usize) -> Option<()> {
        for stmt in block {
            match stmt {
                St::Emit(range) => {
                    for h in range.clone() {
                        let expr = match f.expressions[h] {
                            Expr::Unary { op, expr } => {
                                facts[expr.index()].map(|expr| Expr::Unary { op, expr })
                            }
                            Expr::Binary { op, left, right } => facts[left.index()]
                                .zip(facts[right.index()])
                                .map(|(left, right)| Expr::Binary { op, left, right }),
                            _ => None,
                        };
                        facts[h.index()] = expr.and_then(|expr| self.evaluate(expr));
                    }
                }
                St::Call {
                    function,
                    arguments,
                    result: Some(h),
                } => {
                    let value =
                        self.call(&self.source.functions[*function], arguments, facts, depth);
                    if depth != 0 && value.is_none() {
                        return None;
                    }
                    facts[h.index()] = value;
                }
                St::Return { value: Some(_) } => {}
                // A specialized callee must consist entirely of straight-line
                // expressions and proven pure calls. Never discard a store,
                // discard statement, barrier, divergent loop or unknown call.
                _ if depth != 0 => return None,
                St::Block(b) => self.scan(f, b, facts, 0)?,
                St::If { accept, reject, .. } => {
                    self.scan(f, accept, facts, 0)?;
                    self.scan(f, reject, facts, 0)?;
                }
                St::Switch { cases, .. } => {
                    for case in cases {
                        self.scan(f, &case.body, facts, 0)?;
                    }
                }
                St::Loop {
                    body, continuing, ..
                } => {
                    self.scan(f, body, facts, 0)?;
                    self.scan(f, continuing, facts, 0)?;
                }
                _ => {}
            }
        }
        Some(())
    }
}

fn rewrite(block: &mut Block, values: &[Option<Literal>]) {
    for (mut stmt, span) in std::mem::take(block).span_into_iter() {
        match &mut stmt {
            St::Emit(range) => {
                // Literals are available at function entry. Naga prohibits
                // explicitly emitting them among the remaining live values.
                let mut run = None;
                for h in range.clone() {
                    if values[h.index()].is_some() {
                        if let Some((first, last)) = run.take() {
                            block.push(St::Emit(Range::new_from_bounds(first, last)), span);
                        }
                    } else {
                        run.get_or_insert((h, h)).1 = h;
                    }
                }
                if let Some((first, last)) = run {
                    block.push(St::Emit(Range::new_from_bounds(first, last)), span);
                }
                continue;
            }
            St::Call {
                result: Some(h), ..
            } if values[h.index()].is_some() => continue,
            St::If {
                condition,
                accept,
                reject,
            } => {
                if let Some(Literal::Bool(take)) = values[condition.index()] {
                    let chosen = if take { accept } else { reject };
                    rewrite(chosen, values);
                    block.append(chosen);
                    if matches!(
                        block.last(),
                        Some(St::Return { .. } | St::Kill | St::Break | St::Continue)
                    ) {
                        break;
                    }
                    continue;
                }
                rewrite(accept, values);
                rewrite(reject, values);
            }
            St::Block(b) => rewrite(b, values),
            St::Switch { cases, .. } => {
                for case in cases {
                    rewrite(&mut case.body, values);
                }
            }
            St::Loop {
                body, continuing, ..
            } => {
                rewrite(body, values);
                rewrite(continuing, values);
            }
            _ => {}
        }
        block.push(stmt, span);
    }
}
