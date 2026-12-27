//! Type facts apply at verified value boundaries. No field load assumes a fact.
//! Dirty records never cross a CFG edge or an observing instruction.
use super::*;
use crate::ir::{InvariantOperand as Operand, Record, RecordInvariant};

fn affects(record: &Record, index: usize) -> bool {
    record.invariants.iter().any(|clause| {
        [&clause.left, &clause.right]
            .into_iter()
            .any(|term| matches!(term, Operand::Field(path) if path.first() == Some(&index)))
    })
}

pub(super) fn protected_projection(mut target: &Expr) -> bool {
    while let ExprKind::Field(base, index) = &target.kind {
        if matches!(&base.ty, Type::Record(r) if affects(r, *index)) {
            return true;
        }
        target = base;
    }
    false
}

pub(super) struct Pending {
    place: Place,
    record: Arc<Record>,
    span: Span,
}

/// A nested write may affect both the inner and outer record. Store the
/// evaluated address, never re-evaluate an index after evaluating the RHS.
pub(super) fn record_write(
    pending: &mut Vec<Pending>,
    address: &Place,
    mut target: &Expr,
    span: Span,
) {
    let mut depth = address.selectors.len();
    while let ExprKind::Field(base, index) = &target.kind {
        depth -= 1;
        if let Type::Record(record) = &base.ty
            && affects(record, *index)
        {
            let mut place = address.clone();
            place.selectors.truncate(depth);
            if let Some(old) = pending.iter_mut().find(|item| item.place == place) {
                old.span = span;
            } else {
                pending.push(Pending {
                    place,
                    record: record.clone(),
                    span,
                });
            }
        }
        target = base;
    }
}

// While a record may be open, permit only direct stores of integer locals or
// literals. In particular, even an effect-free helper or a copy can observe it.
fn repair(instruction: &Instr) -> bool {
    let InstrKind::Store {
        place,
        value,
        op: AssignOp::Set,
    } = &instruction.kind
    else {
        return false;
    };
    if !matches!(value.ty, Type::Int(_))
        || !matches!(value.kind, ExprKind::Int(_) | ExprKind::Local(_))
    {
        return false;
    }
    let ExprKind::Field(base, _) = &place.kind else {
        return false;
    };
    let mut root = base.as_ref();
    while let ExprKind::Field(inner, _) = &root.kind {
        root = inner;
    }
    matches!(root.kind, ExprKind::Local(_))
        || matches!(&root.kind, ExprKind::Deref(ptr) if matches!(ptr.kind, ExprKind::Local(_)))
}

impl Checker<'_> {
    pub(super) fn instruction(&mut self, state: &mut State, instruction: &Instr) -> Checked<()> {
        self.instructions(state, std::slice::from_ref(instruction))
    }

    pub(super) fn instructions(
        &mut self,
        state: &mut State,
        instructions: &[Instr],
    ) -> Checked<()> {
        let mut pending: Vec<Pending> = Vec::new();
        let mut previous_append = false;
        let mut remaining = instructions;
        while let Some((instruction, rest)) = remaining.split_first() {
            remaining = rest;
            if !pending.is_empty()
                && !repair(instruction)
                && !(previous_append
                    && pending.len() == 1
                    && rest.first().is_some_and(|next| {
                        inline_prefix::continuation(state, &pending[0].place, instruction, next)
                    }))
            {
                self.restore(state, &mut pending)?;
            }
            previous_append = false;
            // Staged calls own a separate scalar frame. Their local IDs
            // never index the runtime checker's table.
            if self.stage.is_none()
                && let InstrKind::Live(id, None) = instruction.kind
                && let Type::Record(record) = &self.locals[id].ty
                && record.in_place()
            {
                let consumed = self.start_prefix(state, id, record, rest, instruction.span)?;
                remaining = &rest[consumed..];
                continue;
            }
            if let Some((next, tail)) = rest.split_first()
                && self.append_prefix(state, instruction, next, &mut pending)?
            {
                previous_append = true;
                remaining = tail;
                continue;
            }
            self.instruction_inner(state, instruction, &mut pending)?;
        }
        if !pending.is_empty() {
            self.restore(state, &mut pending)?;
        }
        Ok(())
    }

    fn restore(&mut self, state: &State, pending: &mut Vec<Pending>) -> Checked<()> {
        for item in pending.drain(..) {
            let Some(Value::Record(fields)) = peek_place(state, &item.place) else {
                self.unsupported(state, item.span,
                    "Restoring a type invariant requires an exact, live record. Replace the whole element with a verified value.");
                return Err(());
            };
            self.check_invariants(state, &item.record, fields, item.span)?;
        }
        Ok(())
    }

    pub(super) fn check_record_transfer(
        &mut self,
        state: &State,
        ty: &Type,
        value: &Value,
        at: Span,
    ) -> Checked<()> {
        let (record, value) = match (ty, value) {
            (Type::Option(inner), Value::Some(payload)) => {
                return self.check_record_transfer(state, inner, payload, at);
            }
            (Type::Record(r), value) if carries(r) => (r, value),
            (Type::Ptr { inner, .. }, Value::Pointer(ptr)) => {
                let Type::Record(r) = inner.as_ref() else {
                    return Ok(());
                };
                if !carries(r) {
                    return Ok(());
                }
                // Keep lifetime and initialization errors distinct from a missing
                // scalar proof. An abstract array selection has no exact fields.
                self.live_storage(state, &ptr.place, at, Some(ptr.created))?;
                if r.in_place()
                    && !match r.prefix {
                        Some(p) => inline_prefix::matches_backing(state, &ptr.place, p),
                        None => {
                            ptr.place.selectors.is_empty()
                                && ptr.place.window.is_none()
                                && state.roots[ptr.place.root].initialization
                                    == prefix::Initialization::Nested
                        }
                    }
                {
                    self.unsupported(
                        state,
                        at,
                        "An inline buffer must refer to its initialized storage root.",
                    );
                    return Err(());
                }
                let Some(referred) = peek_place(state, &ptr.place) else {
                    self.unsupported(
                        state,
                        at,
                        "Proving a borrowed record invariant requires an exact storage projection.",
                    );
                    return Err(());
                };
                (r, referred)
            }
            _ => return Ok(()),
        };
        let Value::Record(fields) = value else {
            self.unsupported(
                state,
                at,
                "A type invariant needs initialized record fields.",
            );
            return Err(());
        };
        for (field, value) in record.fields.iter().zip(fields) {
            if matches!(field.ty, Type::Record(_)) {
                self.check_record_transfer(state, &field.ty, value, at)?;
            }
        }
        self.check_invariants(state, record, fields, at)
    }

    pub(super) fn check_invariants(
        &mut self,
        state: &State,
        record: &Record,
        fields: &[Value],
        at: Span,
    ) -> Checked<()> {
        for clause in &record.invariants {
            let Some((a, b)) = numbers(state, fields, clause) else {
                self.unsupported(
                    state,
                    at,
                    "Missing initialized scalar field for a type invariant.",
                );
                return Err(());
            };
            let known = compare_numbers(state, clause.op, &a, &b).expect("typed comparison");
            if known != Some(true) {
                let left = label(record, &clause.left);
                let right = label(record, &clause.right);
                let op = match clause.op {
                    BinOp::Le => "<=",
                    BinOp::Lt => "<",
                    BinOp::Eq => "==",
                    BinOp::Gt => ">",
                    BinOp::Ge => ">=",
                    _ => unreachable!(),
                };
                let required = format!("{left} {op} {right}");
                self.fail(state, "HUE-M024", at,
                    &format!("Type invariant for '{}' is not established: {required}", record.name),
                    known == Some(false),
                    format!("{}, {}", describe_number(&left, &a), describe_number(&right, &b)),
                    &required, "A constructed or mutated record must satisfy its declared relationships before observation.",
                    "Guard the values, establish a caller requirement, or restore related fields together before the next observation.",
                    vec![Related {span:clause.span, message: format!("Invariant declared on '{}'",record.name)}]);
                return Err(());
            }
        }
        if !record.invariants.is_empty() {
            self.prove("HUE-M024", at);
        }
        Ok(())
    }
}

fn label(mut record: &Record, operand: &Operand) -> String {
    match operand {
        Operand::Literal(n) => n.to_string(),
        Operand::Field(path) => {
            let mut names = Vec::new();
            for &index in path {
                let field = &record.fields[index];
                names.push(field.name.as_str());
                if let Type::Record(child) = &field.ty {
                    record = child;
                }
            }
            names.join(".")
        }
    }
}

fn numbers(state: &State, fields: &[Value], clause: &RecordInvariant) -> Option<(Number, Number)> {
    let get = |operand: &Operand| match operand {
        Operand::Literal(n) => Some(Number::exact(*n)),
        Operand::Field(path) => {
            let mut values = fields;
            for &index in path {
                match values.get(index)? {
                    Value::Int(value) => return Some(state.narrowed(value).clone()),
                    Value::Record(nested) => values = nested,
                    _ => return None,
                }
            }
            None
        }
    };
    Some((get(&clause.left)?, get(&clause.right)?))
}

pub(super) fn carries(record: &Record) -> bool {
    !record.invariants.is_empty()
        || record.enum_payloads.is_none()
            && record
                .fields
                .iter()
                .any(|field| matches!(&field.ty, Type::Record(r) if carries(r)))
}

fn import(state: &mut State, record: &Record, fields: &[Value]) {
    if record.enum_payloads.is_some() {
        return;
    }
    for (field, value) in record.fields.iter().zip(fields) {
        if let (Type::Record(nested), Value::Record(items)) = (&field.ty, value) {
            import(state, nested, items);
        }
    }
    // Propagate fixed capacities back through field relationships regardless
    // of declaration order. The bound only limits precision, never acceptance.
    for _ in 0..record.invariants.len().min(8) {
        let mut changed = false;
        for clause in &record.invariants {
            if let Some((left, right)) = numbers(state, fields, clause) {
                assume_order(state, clause.op, &left, &right, true);
                changed |= state.narrowed(&left) != &left || state.narrowed(&right) != &right;
            }
        }
        if !changed {
            break;
        }
    }
}

pub(super) fn entry(state: &mut State, id: usize, ty: &Type) {
    let Some(root) = state.locals[id] else { return };
    let place = Place::root(root);
    match ty {
        Type::Ptr { inner, .. } => {
            if let Some(Value::Pointer(ptr)) = peek_place(state, &place) {
                after_write(state, &ptr.place.clone(), inner);
            }
        }
        Type::Record(_) => after_write(state, &place, ty),
        _ => {}
    }
}

pub(super) fn after_write(state: &mut State, place: &Place, ty: &Type) {
    if let Type::Record(record) = ty
        && carries(record)
        && let Some(Value::Record(fields)) = peek_place(state, place)
    {
        import(state, record, &fields.clone());
    }
}

pub(super) fn result(state: &mut State, ty: &Type, value: &mut Value, span: Span) {
    if let Type::Option(inner) = ty
        && let Value::Some(payload) = value
    {
        result(state, inner, payload, span);
        return;
    }
    if let Type::Record(record) = ty
        && carries(record)
    {
        state.track_number(span, value);
        if let Value::Record(fields) = value {
            import(state, record, fields);
        }
    }
}
