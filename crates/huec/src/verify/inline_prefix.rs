//! In-place records with one initialized prefix per buffer. A buffer can
//! live at the root or in a direct child field. The backing array's abstract
//! extent remains its physical capacity. A checked view has its own extent.
use super::*;
use crate::ir::{ExprKind as E, InlinePrefix, InstrKind as I, Record};

pub(super) fn in_place(ty: &Type) -> bool {
    matches!(ty, Type::Record(record) if record.in_place())
}

pub(super) fn initialization(record: &Record) -> prefix::Initialization {
    match record.prefix {
        Some(p) => prefix::Initialization::Inline(p.data),
        None => prefix::Initialization::Nested,
    }
}

pub(super) fn matches_backing(state: &State, owner: &Place, p: InlinePrefix) -> bool {
    if owner.window.is_some() {
        return false;
    }
    match (
        state.roots[owner.root].initialization,
        owner.selectors.as_slice(),
    ) {
        (prefix::Initialization::Inline(data), []) => data == p.data,
        (prefix::Initialization::Nested, [child]) => child.exact().is_some(),
        _ => false,
    }
}

pub(super) fn record(ty: &Type) -> Option<InlinePrefix> {
    if let Type::Record(r) = ty {
        r.prefix
    } else {
        None
    }
}

pub(super) fn data(expr: &Expr) -> Option<InlinePrefix> {
    let E::Field(base, id) = &expr.kind else {
        return None;
    };
    record(&base.ty).filter(|p| p.data == *id)
}

// Inline-prefix roots have no by-value ABI or implicit whole-object copy.
// A function receiving a typed borrow must re-establish the frontier before
// every observation. Foreign code and erased aggregate paths cannot do that.
pub(super) fn valid_positions(function: &Function) -> bool {
    let sig = &function.signature;
    let permitted = |ty: &Type| {
        matches!(ty, Type::Ptr{inner,..} if in_place(inner)
            && sig.foreign.is_none() && sig.ffi.is_none())
            || !ty.contains_inline_prefix()
    };
    !sig.ret.contains_inline_prefix()
        && sig.params.iter().all(|param| permitted(&param.ty))
        && function
            .locals
            .iter()
            .skip(sig.params.len())
            .all(|local| in_place(&local.ty) || permitted(&local.ty))
}

fn metadata(expr: &Expr) -> Option<InlinePrefix> {
    let E::Field(base, id) = &expr.kind else {
        return None;
    };
    record(&base.ty).filter(|p| p.len == *id)
}

fn direct(base: &Expr) -> bool {
    let base = match &base.kind {
        E::Field(parent, _) => parent.as_ref(),
        _ => base,
    };
    matches!(base.kind, E::Local(_))
        || matches!(&base.kind, E::Deref(ptr) if matches!(ptr.kind, E::Local(_)))
}

fn field(owner: &Place, id: usize) -> Place {
    let mut place = owner.clone();
    place.selectors.push(Selector::at(id));
    place
}

// A second append may repair a temporarily inconsistent parent. Only
// the next child's own frontier can be read while the parent is open.
// Do not evaluate a call, an alias expression or a payload field here.
pub(super) fn continuation(state: &State, parent: &Place, first: &Instr, second: &Instr) -> bool {
    let I::Store {
        place: slot,
        value,
        op: AssignOp::Set,
    } = &first.kind
    else {
        return false;
    };
    let I::Store {
        place: length,
        value: one,
        op: AssignOp::Add,
    } = &second.kind
    else {
        return false;
    };
    let E::Index(base, index) = &slot.kind else {
        return false;
    };
    let E::Field(owner, _) = &base.kind else {
        return false;
    };
    let Some(p) = data(base) else { return false };
    let selector = |expr: &Expr| {
        let E::Field(root, child) = &expr.kind else {
            return None;
        };
        match &root.kind {
            E::Local(id) => Some((*id, false, *child)),
            E::Deref(reference) => {
                let E::Local(id) = reference.kind else {
                    return None;
                };
                Some((id, true, *child))
            }
            _ => None,
        }
    };
    let Some((id, deref, child)) = selector(owner) else {
        return false;
    };
    let same_length = |expr: &Expr| {
        matches!(&expr.kind, E::Field(buffer, field)
        if *field == p.len && selector(buffer) == Some((id, deref, child)))
    };
    if !same_length(length)
        || !matches!(one.kind, E::Int(1))
        || !(same_length(index) || matches!(index.kind, E::Local(_) | E::Int(_)))
        || !matches!(
            value.kind,
            E::Local(_) | E::Int(_) | E::Bool(_) | E::Char(_)
        )
    {
        return false;
    }
    let Some(root) = local_root(state, id) else {
        return false;
    };
    if deref {
        matches!(&state.roots[root].contents, Contents::Live(Value::Pointer(ptr)) if &ptr.place == parent)
    } else {
        Place::root(root) == *parent
    }
}

impl Checker<'_> {
    fn prefix_error(&mut self, state: &State, span: Span, p: InlinePrefix, reason: &str) {
        self.fail(state, "HUE-M002", span, "Inline storage needs a proven initialized prefix",
            false, format!("physical capacity = {}", p.capacity),
            "a live record with initialized slots in 0..len", reason,
            "Initialize metadata with zero length. To grow, store data[len] immediately before len += 1.",
            vec![Related {span:p.span, message:"Initialized prefix declared here".into()}]);
    }

    // Only direct assignments to all integer metadata fields can introduce
    // this state. Nothing can observe the object before construction ends.
    pub(super) fn start_prefix(
        &mut self,
        state: &mut State,
        id: usize,
        record: &Record,
        rest: &[Instr],
        span: Span,
    ) -> Checked<usize> {
        let mut fields = vec![Value::Unit; record.fields.len()];
        let mut buffers = Vec::new();
        let mut count = 0;
        let empty = |layout: &Record, p: InlinePrefix| {
            let mut values = vec![Value::Unit; layout.fields.len()];
            values[p.data] = Value::AbstractArray(Number::exact(p.capacity as i128));
            values
        };
        if let Some(p) = record.prefix {
            fields = empty(record, p);
            count = fields.len() - 1;
            buffers.push((None, record, p));
        } else {
            for (i, field) in record.fields.iter().enumerate() {
                if let Type::Record(child) = &field.ty
                    && let Some(p) = child.prefix
                {
                    fields[i] = Value::Record(empty(child, p));
                    count += child.fields.len() - 1;
                    buffers.push((Some(i), child.as_ref(), p));
                } else {
                    count += 1;
                }
            }
        }
        let mut initialized = 0;
        for instruction in rest.iter().take(count) {
            let I::Store {
                place,
                value,
                op: AssignOp::Set,
            } = &instruction.kind
            else {
                break;
            };
            let E::Field(owner, index) = &place.kind else {
                break;
            };
            let slot = match &owner.kind {
                E::Local(i) if *i == id => &mut fields[*index],
                E::Field(base, child) if matches!(base.kind, E::Local(i) if i == id) => {
                    let Value::Record(values) = &mut fields[*child] else {
                        break;
                    };
                    &mut values[*index]
                }
                _ => break,
            };
            if !matches!(slot, Value::Unit) || !matches!(value.kind, E::Int(_) | E::Local(_)) {
                break;
            }
            *slot = self.eval(state, value)?;
            initialized += 1;
        }
        if initialized != count {
            self.prefix_error(
                state,
                span,
                buffers[0].2,
                "A fresh buffer needs adjacent, distinct assignments to every metadata field.",
            );
            return Err(());
        }
        for (child, layout, p) in buffers {
            let values = if let Some(i) = child {
                let Value::Record(values) = &fields[i] else {
                    unreachable!()
                };
                values
            } else {
                &fields
            };
            let Value::Int(length) = &values[p.len] else {
                unreachable!("prefix length is a typed integer");
            };
            let length = state.narrowed(length);
            if length.singleton() != Some(0) {
                let name = &layout.fields[p.len].name;
                self.fail(
                    state,
                    "HUE-M002",
                    span,
                    &format!(
                        "New '{}' storage needs an empty initialized prefix",
                        layout.name
                    ),
                    length.min > 0,
                    describe_number(name, length),
                    &format!("{name} == 0"),
                    "No element has been initialized at construction.",
                    "Start at zero and append complete elements.",
                    vec![Related {
                        span: p.span,
                        message: "Initialized prefix declared here".into(),
                    }],
                );
                return Err(());
            }
            if child.is_some() {
                self.check_invariants(state, layout, values, span)?;
            }
        }
        self.check_invariants(state, record, &fields, span)?;
        state.bind(id, span, Contents::Live(Value::Record(fields)));
        let root = local_root(state, id).unwrap();
        state.roots[root].initialization = initialization(record);
        state.roots[root].track_elements = true;
        self.prove("HUE-M002", span);
        Ok(count)
    }

    // Validate the actual backing before using its length. This extent is
    // a snapshot, so truncation does not invalidate already initialized bytes.
    pub(super) fn inline_view(
        &mut self,
        state: &mut State,
        base: &Expr,
        writing: bool,
        p: InlinePrefix,
    ) -> Checked<(Place, Number)> {
        let E::Field(owner, _) = &base.kind else {
            unreachable!()
        };
        let place = self.place(state, owner, writing)?;
        self.live_storage(state, &place, base.span, None)?;
        if !matches_backing(state, &place, p) {
            self.prefix_error(
                state,
                base.span,
                p,
                "This projection has no verified in-place backing.",
            );
            return Err(());
        }
        let Some(Value::Int(len)) = peek_place(state, &field(&place, p.len)) else {
            self.prefix_error(
                state,
                base.span,
                p,
                "Missing length on the selected backing.",
            );
            return Err(());
        };
        let len = state.narrowed(len).clone();
        let mut array = field(&place, p.data);
        array.window = Some(Box::new(SliceWindow {
            start: Number::exact(0),
            len: len.clone(),
        }));
        Ok((array, len))
    }

    pub(super) fn check_length_store(
        &mut self,
        state: &State,
        place: &Place,
        target: &Expr,
        result: &Value,
    ) -> Checked<()> {
        if let Some(p) = metadata(target) {
            let (Some(Value::Int(old)), Value::Int(next)) = (peek_place(state, place), result)
            else {
                self.prefix_error(
                    state,
                    target.span,
                    p,
                    "Missing length on the selected backing.",
                );
                return Err(());
            };
            let (old, next) = (state.narrowed(old), state.narrowed(next));
            if !state.less_or_equal(next, old) {
                self.fail(state, "HUE-M002", target.span, "Length change could expose uninitialized elements",
                    state.strictly_less(old, next),
                    format!("{}, {}", describe_number("old length", old), describe_number("new length", next)),
                    "new length <= old length", "Changing the length alone cannot initialize additional elements.",
                    "Write data[len] immediately before len += 1, or truncate to an existing prefix.",
                    vec![Related {span:p.span, message:"Initialized prefix declared here".into()}]);
                return Err(());
            }
            self.prove("HUE-M002", target.span);
        }
        Ok(())
    }

    // A single straight-line pair writes one whole Copy element and publishes
    // it. Recognition grants no permission to ordinary stores or borrows.
    pub(super) fn append_prefix(
        &mut self,
        state: &mut State,
        first: &Instr,
        second: &Instr,
        pending: &mut Vec<invariants::Pending>,
    ) -> Checked<bool> {
        let I::Store {
            place: slot,
            value,
            op: AssignOp::Set,
        } = &first.kind
        else {
            return Ok(false);
        };
        let E::Index(base, index) = &slot.kind else {
            return Ok(false);
        };
        let Some(p) = data(base) else {
            return Ok(false);
        };
        let I::Store {
            place: length,
            value: one,
            op: AssignOp::Add,
        } = &second.kind
        else {
            return Ok(false);
        };
        if metadata(length).is_none() || !matches!(one.kind, E::Int(1)) {
            return Ok(false);
        }
        let (E::Field(storage, _), E::Field(counter, _)) = (&base.kind, &length.kind) else {
            unreachable!()
        };
        if !direct(storage)
            || !direct(counter)
            || ![index.as_ref(), value]
                .iter()
                .all(|e| is_read_only(e) && expression_has_no_calls(e))
        {
            self.prefix_error(
                state,
                first.span,
                p,
                "Bind effectful inputs before the append pair.",
            );
            return Err(());
        }
        let (array, len) = self.inline_view(state, base, true, p)?;
        let Value::Int(i) = self.eval(state, index)? else {
            unreachable!()
        };
        let next = self.place(state, length, true)?;
        let mut owner = array.clone();
        owner.window = None;
        owner.selectors.pop();
        if next != field(&owner, p.len)
            || !state.less_or_equal(&i, &len)
            || !state.less_or_equal(&len, &i)
        {
            self.prefix_error(
                state,
                first.span,
                p,
                "The write and increment must select the same record and the exact next slot.",
            );
            return Err(());
        }
        if !state.strictly_less(&i, &Number::exact(p.capacity as i128)) {
            self.fail(
                state,
                "HUE-M001",
                slot.span,
                "Append requires space in the inline array",
                i.min >= p.capacity as i128,
                describe_number("index", &i),
                &format!("index < {}", p.capacity),
                "The next slot must be within the physical capacity.",
                "Check the remaining capacity before writing the next slot.",
                vec![Related {
                    span: p.span,
                    message: "Initialized prefix declared here".into(),
                }],
            );
            return Err(());
        }
        self.prove("HUE-M001", slot.span);
        let element = self.eval(state, value)?;
        let mut dest = field(&owner, p.data);
        dest.selectors.push(Selector::from_number(&i));
        self.store_element(state, dest, slot, element, first.span, Some(&i))?;
        self.record_read(state, &next, length.span, None)?;
        let delta = self.eval(state, one)?;
        // Equal lengths in different child buffers are distinct snapshots.
        // Retain the checked increments even without a scalar postcondition.
        if !owner.selectors.is_empty() {
            state.arithmetic_terms.get_or_insert_with(Vec::new);
        }
        let result = self.binary(
            state,
            BinOp::Add,
            Value::Int(len),
            delta,
            &Type::USIZE,
            second.span,
            Some((length, one)),
        )?;
        self.store(state, next, length, result, second.span)?;
        let Type::Record(r) = &storage.ty else {
            unreachable!()
        };
        let Some(Value::Record(fields)) = peek_place(state, &owner) else {
            unreachable!()
        };
        self.check_invariants(state, r, fields, second.span)?;
        invariants::record_write(pending, &owner, storage, second.span);
        self.prove("HUE-M002", second.span);
        Ok(true)
    }
}
