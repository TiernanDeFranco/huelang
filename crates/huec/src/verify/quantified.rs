use super::{Checked, Checker, Contents, Number, State, Symbol, Value, assume_less};
use crate::{diag::Span, ir::Expr};

const MAX_INSTANCES: usize = 256;

impl Checker<'_> {
    pub(super) fn quantified(
        &mut self,
        state: &State,
        binder: usize,
        start: &Expr,
        end: &Expr,
        predicate: &Expr,
        span: Span,
    ) -> Checked<Value> {
        let outermost = self.quantified_steps == 0;
        if outermost {
            self.quantified_steps = 1;
        }
        let previous = std::mem::replace(&mut self.proving_assertion, true);
        let result = self.check_quantified(state, binder, start, end, predicate, span);
        self.proving_assertion = previous;
        if outermost {
            self.quantified_steps = 0;
        }
        result
    }

    fn check_quantified(
        &mut self,
        state: &State,
        binder: usize,
        start: &Expr,
        end: &Expr,
        predicate: &Expr,
        span: Span,
    ) -> Checked<Value> {
        let mut entry = state.clone();
        let Value::Int(start) = self.eval(&mut entry, start)? else {
            unreachable!("quantifier starts with usize");
        };
        let Value::Int(end) = self.eval(&mut entry, end)? else {
            unreachable!("quantifier ends with usize");
        };

        if entry.less_or_equal(&end, &start) {
            return Ok(Value::Bool(Some(true)));
        }
        let (Some(lo), Some(hi)) = (start.singleton(), end.singleton()) else {
            if self.quantified_steps > MAX_INSTANCES {
                self.instance_limit(&entry, span, "nested symbolic range");
                return Err(());
            }
            self.quantified_steps += 1;
            return self.symbolic_quantifier(entry, binder, &start, &end, predicate, span);
        };

        let mut all_proven = true;
        for index in lo..hi {
            if self.quantified_steps > MAX_INSTANCES {
                self.instance_limit(&entry, span, &format!("range {lo}..{hi}"));
                return Err(());
            }
            self.quantified_steps += 1;
            let mut instance = entry.clone();
            let root = instance.allocate(span, Contents::Live(Value::Int(Number::exact(index))));
            instance.proof_locals.push((binder, root));
            match self.eval(&mut instance, predicate)? {
                Value::Bool(Some(false)) => {
                    self.quantified_counterexample = Some((span, index));
                    return Ok(Value::Bool(Some(false)));
                }
                Value::Bool(None) => all_proven = false,
                Value::Bool(Some(true)) => {}
                _ => unreachable!("quantifier has a Boolean predicate"),
            }
        }
        Ok(Value::Bool(all_proven.then_some(true)))
    }

    fn symbolic_quantifier(
        &mut self,
        mut member: State,
        binder: usize,
        start: &Number,
        end: &Number,
        predicate: &Expr,
        span: Span,
    ) -> Checked<Value> {
        let nonempty = member.strictly_less(start, end);
        // The fresh index ranges over every possible member. Assumptions
        // here only describe membership and never refine the enclosing state.
        let identity = member.allocate(span, Contents::Live(Value::Unit));
        let index = Number {
            min: start.min,
            max: end.max - 1,
            symbol: Some(Symbol::Snapshot(identity)),
        };
        let root = member.allocate(span, Contents::Live(Value::Int(index.clone())));
        member.proof_locals.push((binder, root));
        if !assume_less(&mut member, start, &index, 0) || !assume_less(&mut member, &index, end, 1)
        {
            return Ok(Value::Bool(Some(true)));
        }
        // A concrete index has not been identified, even when the range
        // contains some member on every concrete execution.
        member.feasible = false;
        match self.eval(&mut member, predicate)? {
            Value::Bool(Some(true)) => return Ok(Value::Bool(Some(true))),
            Value::Bool(Some(false)) if nonempty => return Ok(Value::Bool(Some(false))),
            Value::Bool(_) => {}
            _ => unreachable!("quantifier has a Boolean predicate"),
        }
        self.fail(
            &member,
            "HUE-M092",
            span,
            "Quantified predicate cannot be proven for an arbitrary member",
            false,
            format!(
                "start range {}..={}, end range {}..={}",
                start.min, start.max, end.min, end.max
            ),
            "the predicate for every index at or above the start and below the end",
            "The predicate remains unresolved under the known index bounds and storage facts.",
            "State the needed element guarantee, strengthen the range bounds or use exact finite bounds for a point-by-point proof.",
            vec![],
        );
        Err(())
    }

    fn instance_limit(&mut self, state: &State, span: Span, range: &str) {
        self.fail(
            state,
            "HUE-M093",
            span,
            "Quantified proof exceeded the instance budget",
            false,
            format!("{range} with {MAX_INSTANCES} instances checked"),
            "a proof for every member of the range",
            "Nested quantifiers share the finite proof budget.",
            "Narrow the range or split the obligation into smaller checked ranges.",
            vec![],
        );
    }
}

#[cfg(test)]
mod tests {
    use crate::{Check, Session, Settings};
    use std::{
        fs,
        sync::atomic::{AtomicUsize, Ordering},
    };

    fn check(text: &str) -> Check {
        static SERIAL: AtomicUsize = AtomicUsize::new(0);
        let file = std::env::temp_dir().join(format!(
            "hue-quantified-{}-{}.hue",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&file, text).unwrap();
        let result = Session::default().check(&file, Settings::default());
        fs::remove_file(file).unwrap();
        result
    }

    #[test]
    fn checks_exact_ranges_with_scoped_binders_and_empty_ranges() {
        let check = check(
            r#"
            [#ensures: { for i in 0..2 { result >= i } }]
            fn small(n: usize) -> usize {
                let items = [1, 2, 3];
                [#assert: { for i in 0..items.len() { items[i] > 0 } }]
                [#assert: { for i in 1..4 { for i in 0..i { i < 3 } } }]
                [#assert: { for i in n..n { items[i] > 4 } }]
                [#assert: { !(for i in 0..1 { false }) }]
                1
            }
            "#,
        );
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    }

    #[test]
    fn rejects_a_false_instance() {
        let check = check("fn f() { [#assert: { for i in 0..3 { i < 2 } }] }");
        assert_eq!(check.diagnostics[0].code, "HUE-M009");
        assert_eq!(check.diagnostics[0].status.as_deref(), Some("VIOLATION"));
        assert!(
            check.diagnostics[0]
                .known
                .iter()
                .any(|entry| entry.contains("2"))
        );
    }

    #[test]
    fn accepts_proven_symbolic_members_and_limits_nested_instances() {
        let accepted = check("fn f(n: usize) { #assert for index in 0..n { index < n }; }");
        assert!(
            accepted.diagnostics.is_empty(),
            "{:#?}",
            accepted.diagnostics
        );
        let unknown = check("fn f(n: usize) { #assert for index in 0..n { index < 4 }; }");
        assert_eq!(unknown.diagnostics[0].code, "HUE-M092");
        assert_eq!(unknown.diagnostics[0].status.as_deref(), Some("UNPROVEN"));
        let limited = check("fn f() { [#assert: { for i in 0..16 { for j in 0..16 { true } } }] }");
        assert_eq!(limited.diagnostics[0].code, "HUE-M093");
        assert!(limited.diagnostics[0].message.contains("budget"));
    }

    #[test]
    fn checks_quantified_preconditions_at_calls() {
        let function = r#"
            [#requires: { for i in 0..items.len() { items[i] > 0 } }]
            fn positive(items: &[i32; 2]) -> i32 { items[0] }
        "#;
        let accepted = check(&format!(
            "{function} fn main() -> i32 {{ let items = [1, 2]; positive(&items) }}"
        ));
        assert!(
            accepted.diagnostics.is_empty(),
            "{:#?}",
            accepted.diagnostics
        );
        let rejected = check(&format!(
            "{function} fn main() -> i32 {{ let items = [1, -2]; positive(&items) }}"
        ));
        assert_eq!(rejected.diagnostics[0].code, "HUE-M009");
        assert_eq!(rejected.diagnostics[0].status.as_deref(), Some("VIOLATION"));
    }

    #[test]
    fn explains_the_unsupported_disjoint_storage_predicate() {
        let check = check("fn f() { [#assert: { true && disjoint(0, 1) }] }");
        let diagnostic = &check.diagnostics[0];
        assert_eq!(diagnostic.code, "HUE-T012");
        assert!(diagnostic.message.contains("provenance"));
        assert!(diagnostic.message.contains("ranges"));
    }

    #[test]
    fn rejects_quantifiers_outside_proof_contexts() {
        let check = check("fn f() { let invalid = for i in 0..3 { true }; }");
        assert_eq!(check.diagnostics[0].code, "HUE-T012");
    }
}
