//! Provenance at trait-erasure boundaries. A descriptor carries no owner and
//! dispatch does not create a lifetime or extend the referent's storage.

use super::{
    Checked, Checker, Contents, Number, Place, Pointer, State, Value, describe_number,
    rehome_call_value, unknown,
};
use crate::{
    diag::{Related, Span},
    ir::{Expr, ExprKind as E, Signature, TraitObject, TraitObjectMethod, Type},
    syntax::{AllocationEffect, BinOp},
};
use std::{num::NonZeroUsize, sync::Arc};

const MAX_LOCAL_ALTERNATIVES: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TraitOrigins {
    One(Pointer),
    Choices(Arc<[Pointer]>),
}

impl TraitOrigins {
    pub(super) fn pointers(&self) -> &[Pointer] {
        match self {
            Self::One(pointer) => std::slice::from_ref(pointer),
            Self::Choices(pointers) => pointers,
        }
    }

    pub(super) fn pointers_mut(&mut self) -> &mut [Pointer] {
        match self {
            Self::One(pointer) => std::slice::from_mut(pointer),
            Self::Choices(pointers) => Arc::make_mut(pointers),
        }
    }
}

pub(super) fn is_descriptor_array(ty: &Type) -> bool {
    matches!(ty, Type::Inline(element, _) | Type::Slice(element) if matches!(**element, Type::TraitRef(_)))
}

pub(super) fn uses_descriptor_parameter(ty: &Type) -> bool {
    matches!(ty, Type::TraitRef(_))
        || matches!(ty, Type::Ptr { inner, mutable: false } if is_descriptor_array(inner))
}

/// The caller has proved that an erased argument's referent stays live for the
/// entire invocation. Entry pointer identities model that call scope only.
pub(super) fn parameter(state: &mut State, index: usize, span: Span) -> Value {
    let root = state.allocate(span, Contents::Live(Value::Unit));
    mark_parameter(state, root, index);
    parameter_pointer(root, span)
}

pub(super) fn mark_parameter(state: &mut State, root: usize, index: usize) {
    state.roots[root].may_alias_external = true;
    state.roots[root].entry_parameter = NonZeroUsize::new(index + 1);
}

fn parameter_pointer(root: usize, span: Span) -> Value {
    Value::TraitRef(TraitOrigins::One(Pointer {
        instance: None,
        place: Place::root(root),
        mutable: false,
        created: span,
    }))
}

pub(super) fn fixed_array(ty: &Type) -> Option<Value> {
    if let Type::Inline(element, length) = ty
        && matches!(**element, Type::TraitRef(_))
    {
        return Some(Value::AbstractArray(Number::exact(*length as i128)));
    }
    None
}

fn ready(signature: &Signature, receiver: &Type, method: &TraitObjectMethod) -> bool {
    signature.dispatch_ready
        && signature.allocation == AllocationEffect::Free
        && signature.type_params == 0
        // Trait resolution preserves the full inherited contract on every
        // witness. Inferred requirements would add a caller obligation that
        // an erased call cannot see, so they are forbidden here.
        && !signature.inferred_requirement
        && signature.requires.len() == method.requires.len()
        && signature.ret == method.ret
        && signature
            .params
            .first()
            .is_some_and(|param| param.ty == *receiver)
        && signature.params[1..]
            .iter()
            .map(|param| &param.ty)
            .eq(&method.params)
        && signature.call_permissions.as_ref().is_some_and(|effects| {
            !effects.deallocates
                && !effects.reads.unknown
                && effects.reads.reads.iter().all(|path| path.parameter == 0)
        })
        && signature
            .call_write_footprint
            .as_ref()
            .is_some_and(|effects| effects.is_empty())
}

impl Checker<'_> {
    pub(super) fn pack_trait_ref(
        &mut self,
        state: &mut State,
        expr: &Expr,
        reference: &Expr,
        methods: &[usize],
    ) -> Checked<Value> {
        if self.proving_assertion {
            self.unsupported(state, expr.span, "Trait descriptors are runtime values.");
            return Err(());
        }
        let Type::TraitRef(interface) = &expr.ty else {
            unreachable!("typed existential packing")
        };
        let Type::Ptr {
            inner,
            mutable: false,
        } = &reference.ty
        else {
            unreachable!("packing requires a checked read-only receiver")
        };
        let pointer = self.pointer_value(state, reference, reference.span, false)?;
        self.live_storage(state, &pointer.place, expr.span, Some(pointer.created))?;
        self.inspect_place(state, &pointer.place, inner, expr.span)?;
        self.check_trait_witnesses(state, expr.span, &reference.ty, interface, methods)?;
        Ok(Value::TraitRef(TraitOrigins::One(pointer)))
    }

    pub(super) fn check_trait_witnesses(
        &mut self,
        state: &State,
        at: Span,
        reference_ty: &Type,
        interface: &TraitObject,
        methods: &[usize],
    ) -> Checked<()> {
        assert_eq!(methods.len(), interface.methods.len());
        for (&id, method) in methods.iter().zip(&interface.methods) {
            let signature = &self.signatures[id];
            self.reached_calls.insert((at.file, at.start, at.end, id));
            if !ready(signature, reference_ty, method) {
                self.fail(
                    state, "HUE-M023", at, "Trait value needs a verified read-only implementation", false,
                    format!("selected implementation of `{}::{}`", interface.name, method.name),
                    "a completed safe implementation with the inherited requirements, no allocation, and no external writes or unbounded reads",
                    "An erased call can rely only on its trait interface. This implementation introduces a requirement or effect the interface does not cover.",
                    "Select an independently verified read-only implementation or use a statically resolved call with the implementation's full contract.",
                    vec![Related { span: signature.declaration, message: "Captured method implementation declared here".into() }],
                );
                return Err(());
            }
        }
        Ok(())
    }

    pub(super) fn call_trait_ref(
        &mut self,
        state: &mut State,
        expr: &Expr,
        receiver: &Expr,
        slot: usize,
        args: &[Expr],
    ) -> Checked<Value> {
        if self.proving_assertion {
            self.unsupported(
                state,
                expr.span,
                "Dynamic dispatch is unavailable in proofs.",
            );
            return Err(());
        }
        let Value::TraitRef(origins) = self.eval(state, receiver)? else {
            unreachable!("typed existential call")
        };
        let Type::TraitRef(interface) = &receiver.ty else {
            unreachable!("typed existential receiver")
        };
        let method = &interface.methods[slot];
        let has_contract = !method.requires.is_empty() || !method.ensures.is_empty();
        let mut values = Vec::with_capacity(if has_contract { args.len() } else { 0 });
        // A scalar argument may itself evaluate a call which destroys an
        // aliasing owner or mutates an earlier source. Keep the value of each
        // evaluation, and check the receiver after the last argument.
        for arg in args {
            let value = self.eval(state, arg)?;
            if has_contract {
                values.push(value);
            }
        }
        if state.active_native_loan().is_some() {
            self.unsupported(state, expr.span, "A scoped native loan must end before dynamic dispatch.");
            return Err(());
        }
        self.check_trait_reads(state, &origins, expr.span)?;
        let result = unknown(&expr.ty).expect("verified scalar or unit method result");
        if !has_contract {
            return Ok(result);
        }
        self.check_trait_contract(state, expr.span, method, args, values, result)
    }

    fn check_trait_contract(
        &mut self,
        state: &mut State,
        span: Span,
        method: &TraitObjectMethod,
        args: &[Expr],
        values: Vec<Value>,
        fallback: Value,
    ) -> Checked<Value> {
        let result_slot = args.len() + 1;
        let mut call = state.clone();
        call.locals = vec![None; result_slot + 1];
        for (index, (value, arg)) in values.into_iter().zip(args).enumerate() {
            call.bind(index + 1, arg.span, Contents::Live(value));
        }
        for requirement in &method.requires {
            let Value::Bool(known) = self.eval_proof(&mut call, requirement)? else {
                unreachable!("typed scalar contract")
            };
            if known != Some(true) {
                let facts = method
                    .argument_names
                    .iter()
                    .enumerate()
                    .map(|(index, name)| {
                        let root = call.locals[index + 1].expect("bound argument");
                        match &call.roots[root].contents {
                            Contents::Live(Value::Int(number)) => {
                                describe_number(name, call.narrowed(number))
                            }
                            Contents::Live(Value::Bool(Some(value))) => format!("{name} = {value}"),
                            Contents::Live(Value::Char(Some(value))) => {
                                format!("{name} = {value:?}")
                            }
                            _ => format!("{name} is unknown"),
                        }
                    })
                    .collect::<Vec<_>>();
                self.fail(
                    state, "HUE-M009", span,
                    if known == Some(false) { "Erased call violates the trait precondition" }
                    else { "Erased call requires an unestablished trait precondition" },
                    known == Some(false),
                    if facts.is_empty() { "this method has no explicit arguments".into() }
                    else { facts.join(", ") },
                    &condition_name(requirement, &method.argument_names),
                    if known == Some(false) { "The condition is false for the evaluated arguments." }
                    else { "The caller's facts do not imply the condition for the evaluated arguments." },
                    if known == Some(false) {
                        "Correct the supplied arguments, or handle these inputs before invoking the method."
                    } else {
                        "Guard the call with the required condition, or state the matching requirement on the caller if its callers can establish it."
                    },
                    vec![Related { span: requirement.span, message: "Trait method requirement declared here".into() }],
                );
                return Err(());
            }
            self.prove("HUE-M009", span);
            self.assume(&mut call, requirement, true);
        }
        if method.ensures.is_empty() {
            return Ok(fallback);
        }

        call.bind(result_slot, span, Contents::Live(fallback.clone()));
        if !method
            .ensures
            .iter()
            .all(|condition| self.assume(&mut call, condition, true))
        {
            return Ok(fallback);
        }
        let root = call.locals[result_slot].expect("bound result");
        let Contents::Live(result) = &call.roots[root].contents else {
            unreachable!("live scalar result")
        };
        let (value, bounds) = rehome_call_value(state, &call, result.clone(), span);
        state.add_bounds(bounds);
        Ok(value)
    }

    fn check_trait_reads(
        &mut self,
        state: &State,
        origins: &TraitOrigins,
        span: Span,
    ) -> Checked<()> {
        for pointer in origins.pointers() {
            let storage = &state.roots[pointer.place.root];
            if let TraitOrigins::Choices(candidates) = origins
                && let Contents::Invalid(invalidated, event) = storage.contents
            {
                let all_invalid = candidates
                    .iter()
                    .all(|p| matches!(state.roots[p.place.root].contents, Contents::Invalid(..)));
                self.fail(
                    state, "HUE-M003", span, "Trait receiver may refer to invalidated storage", all_invalid,
                    event.into(), "live storage for every possible receiver",
                    "The nonconstant selection can name a descriptor whose storage no longer exists.",
                    "Limit the index range to live receivers or recreate the descriptor collection before dispatch.",
                    vec![
                        Related { span: storage.created, message: "Possible receiver storage originated here".into() },
                        Related { span: pointer.created, message: "Borrowed receiver created here".into() },
                        Related { span: invalidated, message: event.into() },
                    ],
                );
                return Err(());
            }
            self.live_storage(state, &pointer.place, span, Some(pointer.created))?;
            self.record_read(state, &pointer.place, span, None)?;
        }
        Ok(())
    }

    /// A nonconstant local index may pick any one of these origins. Preserve
    /// the set on the resulting descriptor rather than forgetting liveness.
    pub(super) fn inspect_trait_selection(
        &mut self,
        state: &State,
        place: &Place,
        array: &Value,
        index: Option<&Number>,
        span: Span,
    ) -> Checked<Value> {
        match array {
            Value::AbstractArray(_) if state.roots[place.root].entry_parameter.is_some() => {
                return Ok(parameter_pointer(place.root, span));
            }
            Value::Array(elements) => {
                let elements = if let Some(index) = index {
                    let index = state.narrowed(index);
                    let len = elements.len() as i128;
                    let lo = index.min.clamp(0, len) as usize;
                    let hi = (index.max + 1).clamp(lo as i128, len) as usize;
                    &elements[lo..hi]
                } else {
                    elements
                };
                let mut candidates = Vec::new();
                for value in elements {
                    let Value::TraitRef(origins) = value else {
                        self.unsupported(
                            state,
                            span,
                            "The selected element is missing its receiver origins.",
                        );
                        return Err(());
                    };
                    for pointer in origins.pointers() {
                        if !candidates.contains(pointer) {
                            if candidates.len() == MAX_LOCAL_ALTERNATIVES {
                                self.unsupported(state, span, "A nonconstant trait index has more than 64 possible borrowed receiver origins. Split the collection or prove an exact index.");
                                return Err(());
                            }
                            candidates.push(pointer.clone());
                        }
                    }
                }
                if candidates.len() == 1 {
                    return Ok(Value::TraitRef(TraitOrigins::One(
                        candidates.pop().unwrap(),
                    )));
                }
                if !candidates.is_empty() {
                    return Ok(Value::TraitRef(TraitOrigins::Choices(candidates.into())));
                }
            }
            _ => {}
        }
        self.unsupported(
            state,
            span,
            "The selected trait descriptor has no tracked receiver origins.",
        );
        Err(())
    }

    /// The boundary checks every possibly passed descriptor, even if the
    /// implementation only dispatches on one. Its abstract entry cannot
    /// recover the caller's individual origins.
    pub(super) fn check_trait_argument(
        &mut self,
        state: &State,
        argument: &Value,
        ty: &Type,
        span: Span,
    ) -> Checked<()> {
        match (argument, ty) {
            (Value::TraitRef(origins), Type::TraitRef(_)) => {
                self.check_trait_reads(state, origins, span)
            }
            (
                Value::Pointer(pointer),
                Type::Ptr {
                    inner,
                    mutable: false,
                },
            ) if is_descriptor_array(inner) => {
                self.live_storage(state, &pointer.place, span, Some(pointer.created))?;
                if let Some(contents) = super::peek_place(state, &pointer.place) {
                    self.check_trait_array(state, contents, &pointer.place, span)
                } else {
                    self.unsupported(
                        state,
                        span,
                        "The descriptor collection's backing cannot be identified at this call.",
                    );
                    Err(())
                }
            }
            _ => {
                self.unsupported(state, span, "Trait descriptors cross calls only directly or in a read-only descriptor collection.");
                Err(())
            }
        }
    }

    fn check_trait_array(
        &mut self,
        state: &State,
        array: &Value,
        place: &Place,
        span: Span,
    ) -> Checked<()> {
        match array {
            Value::Array(values) => {
                let values = if let Some(window) = &place.window {
                    let start = state.narrowed(&window.start);
                    let length = state.narrowed(&window.len);
                    let end = start.max + length.max;
                    let len = values.len() as i128;
                    let lo = start.min.clamp(0, len) as usize;
                    let hi = end.clamp(lo as i128, len) as usize;
                    &values[lo..hi]
                } else {
                    values
                };
                for value in values {
                    let Value::TraitRef(origins) = value else {
                        self.unsupported(state, span, "The descriptor collection contains a value without tracked provenance.");
                        return Err(());
                    };
                    self.check_trait_reads(state, origins, span)?;
                }
                Ok(())
            }
            Value::AbstractArray(_) if state.roots[place.root].entry_parameter.is_some() => {
                self.record_read(state, place, span, None)
            }
            _ => {
                self.unsupported(state, span, "The call cannot establish the validity of the descriptor collection's referents.");
                Err(())
            }
        }
    }
}

fn condition_name(expr: &Expr, arguments: &[String]) -> String {
    match &expr.kind {
        E::Local(id) => arguments[id - 1].clone(),
        E::Bool(value) => value.to_string(),
        E::Int(value) => value.to_string(),
        E::Char(value) => format!("{value:?}"),
        E::Neg(operand) => format!("-{}", condition_name(operand, arguments)),
        E::Not(operand) => format!("!{}", condition_name(operand, arguments)),
        E::Binary(op, left, right) => {
            let operator = match op {
                BinOp::And => "&&",
                BinOp::Or => "||",
                BinOp::Eq => "==",
                BinOp::Ne => "!=",
                BinOp::Lt => "<",
                BinOp::Le => "<=",
                BinOp::Gt => ">",
                BinOp::Ge => ">=",
                _ => unreachable!("typed scalar condition"),
            };
            format!(
                "({} {operator} {})",
                condition_name(left, arguments),
                condition_name(right, arguments)
            )
        }
        _ => unreachable!("typed scalar condition"),
    }
}
