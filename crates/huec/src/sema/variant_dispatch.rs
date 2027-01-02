use super::variant_methods::{ReceiverAdaptation, inherent_target};
use super::*;

struct Case {
    tag: usize,
    method: usize,
    variant: Type,
    borrowed: bool,
    call: CallShape,
}

#[derive(PartialEq, Eq)]
struct CallShape {
    params: Vec<Type>,
    result: Type,
    allocation: AllocationEffect,
}

fn shared(ty: Type) -> Type {
    Type::Ptr {
        mutable: false,
        inner: Box::new(ty),
    }
}

impl Lower<'_> {
    pub(super) fn try_variant_dispatch(
        &mut self,
        value: &Expr,
        name: &str,
        args: &[ast::Expr],
        marker: AllocationEffect,
        span: Span,
        allow_cfg: bool,
    ) -> Option<Expr> {
        let (enum_ty, parent_borrow) = match &value.ty {
            Type::Ptr { mutable, inner } => (inner.as_ref(), Some(*mutable)),
            ty => (ty, None),
        };
        let Type::Record(record) = enum_ty else {
            return None;
        };
        let variants = record.enum_payloads.as_ref()?;
        let parent = self.project.enums.keys().copied().find(|&id| {
            matches!(&self.record_types[id], Type::Record(candidate)
                if candidate.name == record.name && candidate.module == record.module)
        })?;
        let mut cases = Vec::new();
        let mut first_error = None;
        let module = self.proof_scope_module();
        for (tag, &variant) in self.project.enum_records[&parent].iter().enumerate() {
            if !record.allows_enum_tag(tag){continue;}
            let entry = &self.project.records[variant];
            if !self.project.visible(module, entry.module, entry.visibility) {
                continue;
            }
            let variant = self.nominal_type(variant, &record.type_args);
            match self.variant_method_case(tag, variant, parent_borrow.is_some(), name, args, span)
            {
                Ok(Some(case)) => cases.push(case),
                Ok(None) => {}
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        let Some(first) = cases.first() else {
            return first_error.map(|error| {
                self.errors.push(error);
                error_expr(span)
            });
        };
        if record.enum_subset().is_some() && enum_ty.needs_drop()
            && (parent_borrow.is_some() || cases.iter().any(|case|case.borrowed)){
            self.error("HUE-T005","Owning enum subsets support consuming by-value variant methods only; narrow to an exact variant before borrowing",span);
            return Some(error_expr(span));
        }
        if parent_borrow == Some(true) {
            self.error(
                "HUE-T005",
                "variant dispatch needs a value or a shared enum reference; bind an exact variant to call a mutable method",
                span,
            );
            return Some(error_expr(span));
        }
        if self.proof_depth != 0 {
            self.error(
                "HUE-T012",
                "a proof expression cannot execute a runtime method; use a pure specification",
                span,
            );
            return Some(error_expr(span));
        }
        if let Some(other) = cases.iter().find(|case| case.call != first.call) {
            let mut diagnostic = Diagnostic::error(
                "HUE-T007",
                format!("variant methods '{name}' have incompatible signatures"),
                span,
            );
            for case in [first, other] {
                diagnostic.related.push(Related {
                    span: self.signatures[case.method].declaration,
                    message: format!("method on {}", case.variant),
                });
            }
            diagnostic
                .help
                .push("Narrow the enum to an exact variant before calling this method.".into());
            self.errors.push(diagnostic);
            return Some(error_expr(span));
        }
        let needs_local = cases.len() != 1 || first.borrowed;
        if needs_local && !allow_cfg {
            self.error(
                "HUE-T007",
                "bind this variant method call in its own statement before using its result in an expression",
                span,
            );
            return Some(error_expr(span));
        }
        self.used_variant_dispatch = true;
        let value = match parent_borrow {
            Some(_) => ex(
                K::Deref(Box::new(value.clone())),
                enum_ty.clone(),
                value.span,
            ),
            None => value.clone(),
        };
        if !needs_local {
            let narrowed = self.coerce(value, &first.variant);
            return Some(self.direct_call_with_first(
                first.method,
                Some(narrowed),
                args,
                marker,
                span,
            ));
        }

        let result = self.reserve(
            "<variant method result>",
            first.call.result.clone(),
            false,
            span,
            true,
        );
        self.enter();
        if cases.len() == 1 {
            let call = self.call_variant(first, value, args, marker, span);
            self.emit(I::Live(result, Some(call)), span);
            self.leave(span);
            return Some(self.local(result, span));
        }

        let reachable = self.current.is_some();
        let subject = self.reserve(
            "<variant method receiver>",
            enum_ty.clone(),
            false,
            value.span,
            true,
        );
        self.emit(I::Live(subject, Some(value)), span);
        let join = self.block();
        let total = cases.len() == (0..variants.len()).filter(|&tag|record.allows_enum_tag(tag)).count();
        let destinations: Vec<_> = cases.iter().map(|_| self.block()).collect();
        for (index, case) in cases.iter().enumerate() {
            let yes = destinations[index];
            if total && index == cases.len() - 1 {
                self.end(T::Goto(yes));
                continue;
            }
            let no = self.block();
            let condition = adts::tag_test(self.local(subject, span), case.tag, span);
            self.end(T::Branch { condition, yes, no });
            self.current = Some(no);
        }
        if !total {
            self.emit(I::AssertMethodCoverage(name.to_owned()), span);
            self.end(T::Unreachable);
        }
        for (case, block) in cases.iter().zip(destinations) {
            self.current = Some(block);
            self.enter();
            let call = self.call_variant(case, self.local(subject, span), args, marker, span);
            self.emit(I::Live(result, Some(call)), span);
            self.leave(span);
            self.end(T::Goto(join));
        }
        self.current = reachable.then_some(join);
        self.leave(span);
        Some(self.local(result, span))
    }

    fn variant_method_case(
        &self,
        tag: usize,
        variant: Type,
        parent_borrowed: bool,
        name: &str,
        args: &[ast::Expr],
        span: Span,
    ) -> Result<Option<Case>, Diagnostic> {
        let module = self.proof_scope_module();
        let (method, borrowed) =
            match inherent_target(self.project, self.signatures, module, self.id, &variant, name)
                .map_err(|message| Diagnostic::error("HUE-T002", message, span))?
            {
                Some(candidate) => match candidate.adaptation {
                    ReceiverAdaptation::Same => (candidate.id, false),
                    ReceiverAdaptation::Borrow(false) => (candidate.id, true),
                    _ => {
                        return Err(Diagnostic::error(
                            "HUE-T005",
                            format!(
                                "method '{name}' needs a mutable reference to an exact variant"
                            ),
                            span,
                        ));
                    }
                },
                None => {
                    let shared = shared(variant.clone());
                    let choices = if parent_borrowed {
                        [(&shared, true), (&variant, false)]
                    } else {
                        [(&variant, false), (&shared, true)]
                    };
                    let mut found = None;
                    for (receiver, borrowed) in choices {
                        if let Some(id) =
                            dot_call_target(self.project, self.signatures, self.id, receiver, name)
                                .map_err(|error| self.project.trait_error(error, span))?
                        {
                            found = Some((id, borrowed));
                            break;
                        }
                    }
                    let Some(candidate) = found else {
                        return Ok(None);
                    };
                    candidate
                }
            };
        let signature = &self.signatures[method];
        if signature.params.len() != args.len() + 1 {
            return Err(Diagnostic::error(
                "HUE-T008",
                format!(
                    "method '{name}' expects {} argument(s), found {}",
                    signature.params.len().saturating_sub(1),
                    args.len(),
                ),
                span,
            ));
        }
        let receiver = if borrowed {
            shared(variant.clone())
        } else {
            variant.clone()
        };
        let mut types = vec![None; signature.type_params];
        generics::infer_parameter(&signature.params[0].ty, &receiver, &mut types);
        for (parameter, argument) in signature.params[1..].iter().zip(args) {
            if let Some(ty) = self.hint(argument) {
                generics::infer_parameter(&parameter.ty, &ty, &mut types);
            }
        }
        let Some(types) = types.into_iter().collect::<Option<Vec<_>>>() else {
            return Err(Diagnostic::error(
                "HUE-T007",
                format!("cannot infer type arguments for variant method '{name}'"),
                span,
            ));
        };
        let concrete = generics::instantiate(signature, &types);
        let call = CallShape {
            params: concrete.params[1..]
                .iter()
                .map(|parameter| parameter.ty.clone())
                .collect(),
            result: concrete.ret,
            allocation: concrete.allocation,
        };
        Ok(Some(Case {
            tag,
            method,
            variant,
            borrowed,
            call,
        }))
    }

    fn call_variant(
        &mut self,
        case: &Case,
        value: Expr,
        args: &[ast::Expr],
        marker: AllocationEffect,
        span: Span,
    ) -> Expr {
        let variant = self.coerce(value, &case.variant);
        let first = if case.borrowed {
            let temporary = self.reserve(
                "<variant method payload>",
                case.variant.clone(),
                false,
                span,
                true,
            );
            self.emit(I::Live(temporary, Some(variant)), span);
            self.adapt_inherent_receiver(
                self.local(temporary, span),
                ReceiverAdaptation::Borrow(false),
                false,
            )
        } else {
            variant
        };
        self.direct_call_with_first(case.method, Some(first), args, marker, span)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::{Check, Session, Settings};

    use super::*;

    fn check(source: &str) -> Check {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/valid/checked_lookup.hue");
        Session::check_entry_text(&path, Settings::default(), &BTreeMap::new(), source.into())
    }

    #[test]
    fn disjoint_variant_methods_reuse_guards_and_requirements() {
        let source = "
            enum Event<T> { Input(T), Quit, Other(T) }
            impl<T> Event<T>::Input { fn read(&self) -> T { self.0 } }
            impl<T> Event<T>::Other { fn read(self) -> T { self.0 } }
            fn known(value: Event<i32>) -> i32
                req: [value is Event::Input || value is Event::Other] { value.read() }
            fn borrowed(value: &Event<i32>) -> i32 {
                if !((*value) is Event::Quit) { return value.read(); }
                0
            }
            fn main() -> i32 {
                let input: Event<i32> = Event::Input(3);
                let left = known(input);
                let right = borrowed(&input);
                if left == 3 && right == 3 { 0 } else { 1 }
            }
        ";
        let checked = check(source);
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        assert!(crate::native::optimized_ir(&checked).is_ok());
    }

    #[test]
    fn uncovered_variants_and_overwritten_guards_fail_verification() {
        for function in [
            "fn rejected(value: Event) -> i32 { value.read() }",
            "
            fn rejected(mut value: Event) -> i32 {
                if !(value is Event::Quit) {
                    let alias = &mut value;
                    *alias = Event::Quit;
                    return value.read();
                }
                0
            }
            ",
        ] {
            let checked = check(&format!(
                "
                enum Event {{ Input(i32), Quit, Other(i32) }}
                impl Event::Input {{ fn read(self) -> i32 {{ self.0 }} }}
                impl Event::Other {{ fn read(self) -> i32 {{ self.0 }} }}
                {function}
                "
            ));
            assert!(
                checked
                    .diagnostics
                    .iter()
                    .any(|error| error.code == "HUE-M100"),
                "{:#?}",
                checked.diagnostics,
            );
        }
    }

    #[test]
    fn generic_result_extracts_the_proven_ok_variant() {
        let checked = check(
            "
            use std::result::Result;
            fn checked(input: Result<i32, bool>) -> i32 {
                if input is Result::Ok { return input.inner(); }
                0
            }
            fn rejected(input: Result<i32, bool>) -> i32 { input.inner() }
            ",
        );
        assert_eq!(checked.diagnostics.len(), 1, "{:#?}", checked.diagnostics);
        assert_eq!(checked.diagnostics[0].code, "HUE-M099");
    }

    #[test]
    fn resolves_scoped_trait_methods_and_reports_ambiguous_candidates() {
        let source = "
            enum Event { Input(i32), Quit, Other(i32) }
            trait Read { fn read(&self) -> i32; }
            impl Read for Event::Input { fn read(&self) -> i32 { self.0 } }
            impl Read for Event::Other { fn read(&self) -> i32 { self.0 } }
            fn read(input: &Event) -> i32 {
                if !((*input) is Event::Quit) { return input.read(); }
                0
            }
        ";
        let checked = check(source);
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);

        let checked = check(&format!(
            "{source}
            trait Alternate {{ fn read(&self) -> i32; }}
            impl Alternate for Event::Input {{ fn read(&self) -> i32 {{ self.0 }} }}
            fn ambiguous(input: &Event::Input) -> i32 {{ input.read() }}"
        ));
        assert!(
            checked.diagnostics.iter().any(|error| error
                .message
                .contains("matches more than one implementation")),
            "{:#?}",
            checked.diagnostics,
        );
    }
}
