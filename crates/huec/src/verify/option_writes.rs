//! A failed optional update can preserve observed elements. Prove this
//! from the checked control flow, without re-evaluating a caller argument.
use super::*;

pub(super) struct Paths {
    pub(super) block: usize,
    writes: Vec<bool>,
    may_refuse: Vec<bool>,
}

impl Paths {
    pub(super) fn new(function: &Function) -> Option<Box<Self>> {
        (matches!(function.signature.ret, Type::Option(_))
            && function.signature.params.iter().any(|p| {
                matches!(&p.ty,
                Type::Ptr { mutable: true, inner } if inner.contains_inline_prefix())
            }))
        .then(|| {
            Box::new(Self {
                block: 0,
                writes: vec![false; function.blocks.len()],
                may_refuse: vec![false; function.blocks.len()],
            })
        })
    }

    pub(super) fn record_write(&mut self) {
        self.writes[self.block] = true;
    }

    pub(super) fn record_possible_absence(&mut self) {
        self.may_refuse[self.block] = true;
    }

    // Follow both successors even when one was infeasible for the write.
    // A shared return block therefore loses precision, never an effect.
    pub(super) fn only_on_some(mut self, function: &Function) -> bool {
        let mut pending: Vec<_> = self
            .writes
            .iter()
            .enumerate()
            .filter_map(|(id, &written)| written.then_some(id))
            .collect();
        if pending.is_empty() {
            return false;
        }
        while let Some(id) = pending.pop() {
            if self.may_refuse[id] {
                return false;
            }
            let mut visit = |next| {
                if !std::mem::replace(&mut self.writes[next], true) {
                    pending.push(next);
                }
            };
            match function.blocks[id].end {
                Terminator::Goto(next) => visit(next),
                Terminator::Branch { yes, no, .. } => {
                    visit(yes);
                    visit(no);
                }
                Terminator::Return(_) | Terminator::Unreachable | Terminator::RequirementFailed => {
                }
            }
        }
        true
    }
}

pub(super) fn capture(state: &State, place: &Place) -> Vec<SliceRead> {
    let root = &state.roots[place.root];
    if !place.selectors.is_empty()
        || place.window.is_some()
        || !root.track_elements
        || !matches!(
            root.initialization,
            prefix::Initialization::Inline(_) | prefix::Initialization::Nested
        )
    {
        return Vec::new();
    }
    state
        .reads
        .iter()
        .filter(|sample| sample.array == place.root && sample.pending_outcome.is_none())
        .cloned()
        .collect()
}

// Keep conditional samples with the ordinary reads so every later write,
// including through aliases and calls, applies the same invalidation rules.
// Neither initialization nor a bound can be established by a saved sample.
pub(super) fn defer(state: &mut State, result: &mut Value, samples: Vec<SliceRead>, span: Span) {
    if samples.is_empty() {
        return;
    }
    let token = match result {
        Value::None => None,
        Value::Maybe(Some(payload)) => {
            let id = state.allocate(span, Contents::Live(Value::Unit));
            payload.absent_token = Some(id);
            Some(id)
        }
        _ => return,
    };
    for mut sample in samples {
        if state.reads.len() >= 64 {
            break;
        }
        if !state.reads.contains(&sample) {
            sample.pending_outcome = token.map(|id| Box::new(lookup::Guard::Absent(id)));
            state.reads.push(sample);
        }
    }
}

impl State {
    pub(super) fn activate_absence(&mut self, token: usize) {
        for sample in &mut self.reads {
            if matches!(sample.pending_outcome.as_deref(), Some(lookup::Guard::Absent(id)) if *id == token)
            {
                sample.pending_outcome = None;
            }
        }
    }
}
