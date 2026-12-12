use super::{AssignOp, BinOp, I, K, LoopScope, Lower, T, Type, ast, ex};

impl Lower<'_> {
    pub(super) fn for_range(
        &mut self,
        name: &str,
        start: &ast::Expr,
        end: &ast::Expr,
        invariants: &[ast::Expr],
        body: &ast::Block,
    ) {
        self.enter();
        let first = self.value(start, Some(&Type::USIZE));
        let start_index = self
            .iteration_cost
            .as_ref()
            .and_then(|_| super::resources::static_endpoint(&first));
        let counter = self.reserve("<range-index>", Type::USIZE, true, start.span, true);
        self.emit(I::Live(counter, Some(first)), start.span);
        let last = self.value(end, Some(&Type::USIZE));
        self.record_iterations(start.span, || {
            let start_index = start_index?;
            let end_index = super::resources::static_endpoint(&last)?;
            Some(end_index.saturating_sub(start_index))
        });
        let limit = self.reserve("<range-limit>", Type::USIZE, false, end.span, true);
        self.emit(I::Live(limit, Some(last)), end.span);

        let head = self.block();
        let entry = self.block();
        let step = self.block();
        let done = self.block();
        let exit = self.block();
        self.end(T::Goto(head));
        self.current = Some(head);

        // Give every header visit a fresh local accessible to the invariant and
        // body. A reference to it expires before the next iteration.
        let outer_depth = self.scopes.len();
        self.enter();
        let binder = self.locals.len();
        self.bind(
            name,
            Type::USIZE,
            false,
            Some(self.local(counter, start.span)),
            start.span,
        );
        for invariant in invariants {
            let condition = self.predicate(invariant);
            self.emit(I::Assert(condition), invariant.span);
        }
        let condition = ex(
            K::Binary(
                BinOp::Lt,
                Box::new(self.local(counter, start.span)),
                Box::new(self.local(limit, end.span)),
            ),
            Type::Bool,
            start.span,
        );
        self.end(T::Branch {
            condition,
            yes: entry,
            no: done,
        });

        self.loops.push(LoopScope {
            next: step,
            exit,
            depth: outer_depth,
            has_break: false,
        });
        self.current = Some(entry);
        self.body(body);
        self.leave(body.span);
        self.end(T::Goto(step));
        self.loops.pop();

        self.current = Some(step);
        self.emit(
            I::Store {
                place: self.local(counter, start.span),
                value: ex(K::Int(1), Type::USIZE, start.span),
                op: AssignOp::Add,
            },
            start.span,
        );
        self.end(T::Goto(head));

        self.current = Some(done);
        self.emit(I::End(binder), body.span);
        self.end(T::Goto(exit));
        self.current = Some(exit);
        self.leave(body.span);
    }
}
