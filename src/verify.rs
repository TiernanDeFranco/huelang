use crate::diag::{Diagnostic, Related, Span};
use crate::ir::{Expr, ExprKind, Function, Instr, InstrKind, Int, Signature, Terminator, Type};
use crate::syntax::{AssignOp, BinOp};
use std::collections::{BTreeSet, VecDeque};

mod ctfe;
mod quantified;

pub(crate) use ctfe::{StageCache, fold_staged};

const MAX_BLOCK_STATES: usize = 256;
const MAX_FUNCTION_STATES: usize = 4096;

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub diagnostics: Vec<Diagnostic>,
    pub waived: Vec<Diagnostic>,
    pub proven: usize,
    pub proven_sites: Vec<Proven>,
    pub states: usize,
    pub reached_calls: Vec<ReachedCall>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ReachedCall {
    pub callee: usize,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Proven {
    pub code: &'static str,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Symbol {
    Parameter(usize),
    Length(usize),
    Snapshot(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Number {
    min: i128,
    max: i128,
    symbol: Option<Symbol>,
}

impl Number {
    fn exact(value: i128) -> Self {
        Self {
            min: value,
            max: value,
            symbol: None,
        }
    }

    fn full(int: &Int) -> Self {
        let (min, max) = limits(int);
        Self {
            min,
            max,
            symbol: None,
        }
    }

    fn singleton(&self) -> Option<i128> {
        (self.min == self.max).then_some(self.min)
    }
}

fn limits(int: &Int) -> (i128, i128) {
    if int.signed {
        let magnitude = 1_i128 << (int.bits - 1);
        (-magnitude, magnitude - 1)
    } else {
        (0, (1_i128 << int.bits) - 1)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Int(Number),
    Bool(Option<bool>),
    Char(Option<char>),
    Text(Option<usize>),
    Unit,
    None,
    Some(Box<Value>),
    Maybe(Option<Box<PresentPayload>>),
    Array(Vec<Value>),
    AbstractArray(Number),
    Owned(usize),
    Pointer(Pointer),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PresentPayload {
    value: Value,
    bounds: Vec<Relation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Pointer {
    place: Place,
    mutable: bool,
    created: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    root: usize,
    selectors: Vec<Option<usize>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Contents {
    Live(Value),
    Uninitialized(Span),
    Invalid(Span, &'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Storage {
    created: Span,
    contents: Contents,
    heap: bool,
    last_write: Option<Span>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Relation {
    left: Symbol,
    right: Symbol,
    strict: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ReadIndex {
    Exact(i128),
    Symbol(Symbol),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SliceRead {
    array: usize,
    index: ReadIndex,
    value: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    locals: Vec<Option<usize>>,
    proof_locals: Vec<(usize, usize)>,
    roots: Vec<Storage>,
    upper_bounds: Vec<Relation>,
    ranges: Vec<(Symbol, Number)>,
    feasible: bool,
    reads: Vec<SliceRead>,
}

impl State {
    fn new(local_count: usize) -> Self {
        Self {
            locals: vec![None; local_count],
            proof_locals: Vec::new(),
            roots: Vec::new(),
            upper_bounds: Vec::new(),
            ranges: Vec::new(),
            feasible: true,
            reads: Vec::new(),
        }
    }

    fn allocate(&mut self, created: Span, contents: Contents) -> usize {
        let id = self.roots.len();
        self.roots.push(Storage {
            created,
            contents,
            heap: false,
            last_write: None,
        });
        id
    }

    fn heap(&mut self, span: Span, value: Value) -> usize {
        let root = self.allocate(span, Contents::Live(value));
        self.roots[root].heap = true;
        root
    }

    fn bind(&mut self, local: usize, span: Span, mut contents: Contents) {
        if let Contents::Live(value) = &mut contents {
            self.track_number(span, value);
        }
        self.locals[local] = Some(self.allocate(span, contents));
    }

    fn track_number(&mut self, span: Span, value: &mut Value) {
        if let Value::Some(inner) = value {
            self.track_number(span, inner);
        }
        if let Value::Int(number) = value
            && number.symbol.is_none()
            && number.singleton().is_none()
        {
            let identity = self.allocate(span, Contents::Live(Value::Unit));
            number.symbol = Some(Symbol::Snapshot(identity));
        }
    }

    fn narrow(&mut self, number: &Number, min: i128, max: i128) -> bool {
        let min = number.min.max(min);
        let max = number.max.min(max);
        if min > max {
            return false;
        }
        if let Some(symbol) = &number.symbol {
            let narrowed = Number {
                min,
                max,
                symbol: Some(symbol.clone()),
            };
            if let Some((_, old)) = self.ranges.iter_mut().find(|(key, _)| key == symbol) {
                *old = narrowed;
            } else {
                self.ranges.push((symbol.clone(), narrowed));
            }
        }
        true
    }

    fn with_range(&self, value: Value) -> Value {
        if let Value::Int(number) = &value
            && let Some(symbol) = &number.symbol
            && let Some((_, narrowed)) = self.ranges.iter().find(|(key, _)| key == symbol)
        {
            return Value::Int(narrowed.clone());
        }
        value
    }

    fn strictly_less(&self, left: &Number, right: &Number) -> bool {
        left.max < right.min || self.ordered_symbols(left, right, true)
    }

    fn less_or_equal(&self, left: &Number, right: &Number) -> bool {
        left.max <= right.min
            || left.symbol.is_some() && left.symbol == right.symbol
            || self.ordered_symbols(left, right, false)
    }

    fn ordered_symbols(&self, left: &Number, right: &Number, strict: bool) -> bool {
        self.upper_bounds.iter().any(|bound| {
            (!strict || bound.strict)
                && left.symbol.as_ref() == Some(&bound.left)
                && right.symbol.as_ref() == Some(&bound.right)
        })
    }
    fn add_bounds(&mut self, bounds: impl IntoIterator<Item = Relation>) {
        for bound in bounds {
            if !self.upper_bounds.contains(&bound) {
                self.upper_bounds.push(bound);
            }
        }
    }

    fn compact(&mut self) {
        let mut keep = vec![false; self.roots.len()];
        let mut pending: Vec<_> = self.locals.iter().flatten().copied().collect();
        pending.extend(self.roots.iter().enumerate().filter_map(|(id, storage)| {
            (storage.heap && matches!(storage.contents, Contents::Live(_))).then_some(id)
        }));
        for sample in &self.reads {
            pending.extend([sample.array, sample.value]);
            if let ReadIndex::Symbol(Symbol::Length(root) | Symbol::Snapshot(root)) = sample.index {
                pending.push(root);
            }
        }
        while let Some(root) = pending.pop() {
            if std::mem::replace(&mut keep[root], true) {
                continue;
            }
            if let Contents::Live(value) = &self.roots[root].contents {
                referenced_roots(value, &mut pending);
            }
        }
        let mut remap = vec![None; self.roots.len()];
        let mut next = 0;
        for (index, keep) in keep.iter().enumerate() {
            if *keep {
                remap[index] = Some(next);
                next += 1;
            }
        }
        for local in self.locals.iter_mut().flatten() {
            *local = remap[*local].unwrap();
        }
        for sample in &mut self.reads {
            sample.array = remap[sample.array].unwrap();
            sample.value = remap[sample.value].unwrap();
            if let ReadIndex::Symbol(symbol) = &mut sample.index {
                assert!(remap_symbol(symbol, &remap));
            }
        }
        self.ranges.retain_mut(|(symbol, number)| {
            if !remap_symbol(symbol, &remap) {
                return false;
            }
            number.symbol = Some(symbol.clone());
            true
        });
        self.upper_bounds.retain_mut(|relation| {
            remap_symbol(&mut relation.left, &remap) && remap_symbol(&mut relation.right, &remap)
        });
        self.roots = self
            .roots
            .drain(..)
            .enumerate()
            .filter_map(|(index, mut storage)| {
                if !keep[index] {
                    return None;
                }
                if let Contents::Live(value) = &mut storage.contents {
                    remap_value(value, &remap);
                }
                Some(storage)
            })
            .collect();
    }
}

fn referenced_roots(value: &Value, output: &mut Vec<usize>) {
    match value {
        Value::Owned(id) => output.push(*id),
        Value::Pointer(pointer) => output.push(pointer.place.root),
        Value::Some(value) => referenced_roots(value, output),
        Value::Maybe(Some(payload)) => referenced_roots(&payload.value, output),
        Value::Array(values) => values
            .iter()
            .for_each(|value| referenced_roots(value, output)),
        Value::Int(number) | Value::AbstractArray(number) => {
            if let Some(Symbol::Length(id) | Symbol::Snapshot(id)) = number.symbol {
                output.push(id);
            }
        }
        _ => {}
    }
}

fn remap_symbol(symbol: &mut Symbol, remap: &[Option<usize>]) -> bool {
    if let Symbol::Length(id) | Symbol::Snapshot(id) = symbol {
        let Some(mapped) = remap[*id] else {
            return false;
        };
        *id = mapped;
    }
    true
}

fn remap_value(value: &mut Value, remap: &[Option<usize>]) {
    match value {
        Value::Owned(id) => *id = remap[*id].unwrap(),
        Value::Pointer(pointer) => pointer.place.root = remap[pointer.place.root].unwrap(),
        Value::Some(value) => remap_value(value, remap),
        Value::Maybe(Some(payload)) => {
            remap_value(&mut payload.value, remap);
            payload.bounds.retain_mut(|relation| {
                remap_symbol(&mut relation.left, remap) && remap_symbol(&mut relation.right, remap)
            });
        }

        Value::Array(values) => values
            .iter_mut()
            .for_each(|value| remap_value(value, remap)),
        Value::Int(number) | Value::AbstractArray(number) => {
            if let Some(symbol) = &mut number.symbol {
                assert!(remap_symbol(symbol, remap));
            }
        }
        _ => {}
    }
}

fn unknown(ty: &Type) -> Option<Value> {
    match ty {
        Type::Int(int) => Some(Value::Int(Number::full(int))),
        Type::Bool => Some(Value::Bool(None)),
        Type::Char => Some(Value::Char(None)),
        Type::Str => Some(Value::Text(None)),
        Type::Unit => Some(Value::Unit),
        Type::Inline(inner, length) if unknown(inner).is_some() => {
            Some(Value::AbstractArray(Number::exact(*length as i128)))
        }
        Type::Option(inner) if unknown(inner).is_some() => Some(Value::Maybe(None)),
        _ => None,
    }
}
pub fn verify(function: &Function, signatures: &[Signature]) -> Report {
    verify_with_settings(function, signatures, false)
}

pub fn verify_with_settings(
    function: &Function,
    signatures: &[Signature],
    assume_allocation_success: bool,
) -> Report {
    verify_with_callees(function, signatures, assume_allocation_success, &[])
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) enum HeapPolicy {
    #[default]
    Hosted,
    Missing,
    Custom(Span),
}

pub(crate) fn verify_with_callees(
    function: &Function,
    signatures: &[Signature],
    assume_allocation_success: bool,
    verified_callees: &[bool],
) -> Report {
    verify_in_project(
        function,
        signatures,
        assume_allocation_success,
        verified_callees,
        HeapPolicy::Hosted,
    )
}

pub(crate) fn verify_in_project(
    function: &Function,
    signatures: &[Signature],
    assume_allocation_success: bool,
    verified_callees: &[bool],
    heap: HeapPolicy,
) -> Report {
    let mut checker = Checker {
        signatures,
        verified_callees,
        assume_allocation_success,
        heap,
        unsafe_spans: &function.unsafe_spans,
        locals: &function.locals,
        report: Report::default(),
        emitted: BTreeSet::new(),
        established: BTreeSet::new(),
        reached_calls: BTreeSet::new(),
        proving_assertion: false,
        quantified_steps: 0,
        quantified_counterexample: None,
        stage: None,
    };
    checker.function(function);
    checker.report.proven = checker.established.len();
    checker.report.proven_sites = checker
        .established
        .into_iter()
        .map(|(code, file, start, end)| Proven {
            code,
            span: Span::new(file, start, end),
        })
        .collect();
    checker.report.reached_calls = checker
        .reached_calls
        .into_iter()
        .map(|(file, start, end, callee)| ReachedCall {
            callee,
            span: Span::new(file, start, end),
        })
        .collect();
    checker.report
}

struct Checker<'a> {
    signatures: &'a [Signature],
    verified_callees: &'a [bool],
    assume_allocation_success: bool,
    heap: HeapPolicy,
    unsafe_spans: &'a [Span],
    locals: &'a [crate::ir::Local],
    report: Report,
    emitted: BTreeSet<(&'static str, usize, usize, usize, &'static str)>,
    established: BTreeSet<(&'static str, usize, usize, usize)>,
    reached_calls: BTreeSet<(usize, usize, usize, usize)>,
    proving_assertion: bool,
    quantified_steps: usize,
    quantified_counterexample: Option<(Span, i128)>,
    stage: Option<ctfe::Run<'a>>,
}

type Checked<T> = Result<T, ()>;

impl Checker<'_> {
    fn prove(&mut self, code: &'static str, span: Span) {
        let site = (code, span.file, span.start, span.end);
        if !self
            .emitted
            .contains(&(site.0, site.1, site.2, site.3, "UNPROVEN"))
            && !self
                .emitted
                .contains(&(site.0, site.1, site.2, site.3, "VIOLATION"))
            && !self
                .emitted
                .contains(&(site.0, site.1, site.2, site.3, "waived"))
        {
            self.established.insert(site);
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "each proof diagnostic describes its full obligation"
    )]
    fn fail(
        &mut self,
        state: &State,
        code: &'static str,
        span: Span,
        message: &str,
        invalid: bool,
        known: String,
        required: &str,
        reason: &str,
        help: &str,
        related: Vec<Related>,
    ) {
        self.obligation(
            state, code, span, message, invalid, known, required, reason, help, related, false,
        );
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "each proof diagnostic describes its full obligation"
    )]
    fn obligation(
        &mut self,
        state: &State,
        code: &'static str,
        span: Span,
        message: &str,
        invalid: bool,
        known: String,
        required: &str,
        reason: &str,
        help: &str,
        related: Vec<Related>,
        can_waive: bool,
    ) -> bool {
        let status = if invalid && state.feasible {
            "VIOLATION"
        } else {
            "UNPROVEN"
        };
        let waived = can_waive
            && !self.proving_assertion
            && !invalid
            && self.unsafe_spans.iter().any(|region| {
                region.file == span.file && region.start <= span.start && span.end <= region.end
            });
        let key_status = if waived { "waived" } else { status };
        self.established
            .remove(&(code, span.file, span.start, span.end));
        if !self
            .emitted
            .insert((code, span.file, span.start, span.end, key_status))
        {
            return waived;
        }
        let mut diagnostic = Diagnostic::error(code, message, span);
        diagnostic.status = Some(status.into());
        if !known.is_empty() {
            diagnostic.known.push(known);
        }
        diagnostic.required.push(required.into());
        diagnostic.reason.push(reason.into());
        if invalid && !state.feasible {
            diagnostic.reason.push("The invalid state is reachable in the abstract execution. Its concrete path has not been established.".into());
        }
        diagnostic.help.extend(help.lines().map(str::to_owned));
        diagnostic.related = related;
        if waived {
            self.report.waived.push(diagnostic);
        } else {
            self.report.diagnostics.push(diagnostic);
        }
        waived
    }

    fn allocation(&mut self, state: &State, span: Span) {
        match self.heap {
            HeapPolicy::Hosted => {}
            HeapPolicy::Missing => {
                self.fail(state, "HUE-M013", span, "Reachable allocation requires an allocator", false,
                    "the project targets a freestanding environment".into(),
                    "an allocator selected by the root project", "Freestanding targets supply no default allocator.",
                    "Use inline storage, select a hosted target, or configure an allocator once verified adapters are available.", vec![]);
                return;
            }
            HeapPolicy::Custom(at) => {
                self.fail(state, "HUE-M014", span, "Selected allocator has no verified frontend adapter", false,
                    "the root project names a custom allocator".into(),
                    "an allocator implementation with checked allocation and deallocation effects",
                    "Custom allocator adapters are planned. An allocation-success assumption cannot establish their memory effects.",
                    "Use inline storage or the hosted default allocator in this frontend.",
                    vec![Related { span: at, message: "Allocator selected here".into() }]);
                return;
            }
        }
        if self.assume_allocation_success {
            self.prove("HUE-M010", span);
            return;
        }
        self.fail(
            state, "HUE-M010", span, "Heap allocation success cannot be proven", false,
            "the operation requires a new heap allocation".into(),
            "successful allocation or an explicit failure path",
            "The frontend has no runtime allocator or fallible allocation form.",
            "Use an inline array or check this frontend project with --assume-allocation-success to declare the allocation precondition explicitly.",
            vec![],
        );
    }

    fn unsupported(&mut self, state: &State, span: Span, reason: &str) {
        self.fail(
            state,
            "HUE-M090",
            span,
            "Operation is outside the verified subset",
            false,
            String::new(),
            "a supported operation with known memory effects",
            reason,
            "Use scalar or inline Copy values, or keep the operation local to verified storage.",
            vec![],
        );
    }

    fn function(&mut self, function: &Function) {
        let mut initial = State::new(function.locals.len());
        for (id, parameter) in function.signature.params.iter().enumerate() {
            let value = match &parameter.ty {
                Type::Ptr {
                    mutable: false,
                    inner,
                } => {
                    let target = initial.roots.len();
                    let contents = match inner.as_ref() {
                        Type::Slice(element) if unknown(element).is_some() => {
                            Value::AbstractArray(Number {
                                min: 0,
                                max: u64::MAX as i128,
                                symbol: Some(Symbol::Length(target)),
                            })
                        }
                        ty => match unknown(ty) {
                            Some(value) => value,
                            None => {
                                self.unsupported(&initial, parameter.span,
                                    "Read-only pointer parameters must refer to initialized Copy data.");
                                return;
                            }
                        },
                    };
                    initial.allocate(parameter.span, Contents::Live(contents));
                    Value::Pointer(Pointer {
                        place: Place {
                            root: target,
                            selectors: Vec::new(),
                        },
                        mutable: false,
                        created: parameter.span,
                    })
                }
                ty => {
                    match unknown(ty) {
                        Some(Value::Int(mut number)) => {
                            number.symbol = Some(Symbol::Parameter(id));
                            Value::Int(number)
                        }
                        Some(value) => value,
                        None => {
                            self.unsupported(&initial, parameter.span,
                            "Passing owning values or writable pointers requires verified effects.");
                            return;
                        }
                    }
                }
            };
            initial.bind(id, parameter.span, Contents::Live(value));
        }
        for requirement in &function.signature.requires {
            if !is_read_only(requirement) || !expression_has_no_calls(requirement) {
                self.unsupported(
                    &initial,
                    requirement.span,
                    "Preconditions must be free of effects and function calls.",
                );
                return;
            }
            let Ok(value) = self.eval(&mut initial, requirement) else {
                return;
            };
            match value {
                Value::Bool(Some(false)) => return,
                Value::Bool(Some(true)) => {}
                Value::Bool(None) => initial.feasible = false,
                _ => unreachable!("contract expression is typed as bool"),
            }
            if !self.assume(&mut initial, requirement, true) {
                return;
            }
        }
        if !function.signature.ensures.is_empty() {
            let count = function.signature.params.len();
            let snapshots = initial.locals[..count]
                .iter()
                .map(|root| initial.roots[root.unwrap()].clone())
                .collect::<Vec<_>>();
            for snapshot in snapshots {
                let root = initial.allocate(snapshot.created, snapshot.contents);
                initial.locals.push(Some(root));
            }
        }
        if let [block] = function.blocks.as_slice()
            && let Terminator::Return(result) = &block.end
        {
            self.report.states = 1;
            if block
                .instructions
                .iter()
                .all(|instruction| self.instruction(&mut initial, instruction).is_ok())
                && let Ok(value) = self.eval(&mut initial, result)
            {
                self.return_value(&mut initial, function, result, value);
            }
            return;
        }
        let mut queue = VecDeque::from([(0, initial)]);
        let mut visited = vec![Vec::<State>::new(); function.blocks.len()];
        while let Some((id, mut state)) = queue.pop_front() {
            state.compact();
            if visited[id].contains(&state) {
                continue;
            }
            if visited[id].len() == MAX_BLOCK_STATES || self.report.states == MAX_FUNCTION_STATES {
                self.fail(
                    &state,
                    "HUE-M091",
                    function.signature.span,
                    "Control-flow verification budget exhausted",
                    false,
                    format!(
                        "{} distinct abstract block states checked",
                        self.report.states
                    ),
                    "verification of every reachable block state",
                    "A loop or branching region exceeded the deterministic state budget.",
                    "Bound the loop with a small range or simplify its state before the back edge.",
                    vec![],
                );
                return;
            }
            visited[id].push(state.clone());
            self.report.states += 1;
            let block = &function.blocks[id];
            if block
                .instructions
                .iter()
                .any(|instruction| self.instruction(&mut state, instruction).is_err())
            {
                continue;
            }
            match &block.end {
                Terminator::Goto(next) => queue.push_back((*next, state)),
                Terminator::Branch { condition, yes, no } => {
                    if let Ok(Value::Bool(known)) = self.eval(&mut state, condition) {
                        let can_reuse = is_read_only(condition);
                        for (truth, next) in [(true, *yes), (false, *no)] {
                            if known.is_some_and(|value| value != truth) {
                                continue;
                            }
                            let mut next_state = state.clone();
                            if known.is_none() {
                                next_state.feasible = false;
                            }
                            if !can_reuse || self.assume(&mut next_state, condition, truth) {
                                queue.push_back((next, next_state));
                            }
                        }
                    }
                }
                Terminator::Return(result) => {
                    if let Ok(value) = self.eval(&mut state, result) {
                        self.return_value(&mut state, function, result, value);
                    }
                }
                Terminator::Unreachable => {
                    self.unsupported(
                        &state,
                        function.signature.span,
                        "Control flow arrives at a block without a valid exit.",
                    );
                }
            }
        }
    }
}
impl Checker<'_> {
    fn local_place(&mut self, state: &State, id: usize, span: Span) -> Checked<Place> {
        if let Some(root) = local_root(state, id) {
            return Ok(Place {
                root,
                selectors: Vec::new(),
            });
        }
        self.fail(
            state,
            "HUE-M004",
            span,
            "Local storage is outside its lifetime",
            true,
            String::new(),
            "a live binding",
            "The binding has left its lexical scope.",
            "Move this operation into the scope of the binding.",
            vec![],
        );
        Err(())
    }

    fn live_storage<'a>(
        &mut self,
        state: &'a State,
        place: &Place,
        span: Span,
        created: Option<Span>,
    ) -> Checked<&'a Value> {
        let storage = &state.roots[place.root];
        let (code, message, at, event) = match &storage.contents {
            Contents::Live(value) => {
                if created.is_some() {
                    self.prove("HUE-M003", span);
                }
                return Ok(value);
            }
            Contents::Uninitialized(at) => (
                "HUE-M002",
                "Read requires an initialized value",
                *at,
                "Binding declared without an initializer",
            ),
            Contents::Invalid(at, event) => {
                ("HUE-M003", "Access to invalidated storage", *at, *event)
            }
        };
        let mut related = Vec::new();
        if storage.created != at {
            related.push(Related {
                span: storage.created,
                message: "Storage originated here".into(),
            });
        }
        if let Some(created) = created {
            related.push(Related {
                span: created,
                message: "Pointer created here".into(),
            });
        }
        related.push(Related {
            span: at,
            message: event.into(),
        });
        self.fail(
            state,
            code,
            span,
            message,
            true,
            event.into(),
            "live, initialized storage on the current path",
            if created.is_some() {
                "This pointer still targets the original storage."
            } else {
                "There is no initialized value at this storage location."
            },
            if created.is_some() {
                "Move the access before invalidation or create a fresh pointer from live storage."
            } else {
                "Initialize the binding or move the access before the invalidating operation."
            },
            related,
        );
        Err(())
    }

    fn inspect_place(
        &mut self,
        state: &State,
        place: &Place,
        ty: &Type,
        span: Span,
    ) -> Checked<Value> {
        let mut value = self.live_storage(state, place, span, None)?;
        for selector in &place.selectors {
            if let (Some(index), Value::Array(elements)) = (selector, value)
                && let Some(element) = elements.get(*index)
            {
                value = element;
                continue;
            }
            if let Some(value) = unknown(ty) {
                return Ok(value);
            }
            self.unsupported(
                state,
                span,
                "The selected storage cannot be represented without an exact index.",
            );
            return Err(());
        }
        Ok(state.with_range(value.clone()))
    }

    fn place(&mut self, state: &mut State, expr: &Expr, writing: bool) -> Checked<Place> {
        match &expr.kind {
            ExprKind::Local(id) => self.local_place(state, *id, expr.span),
            ExprKind::Deref(base) => self.deref_place(state, base, expr.span, writing),
            ExprKind::Index(base, index) => self
                .index_place(state, expr, base, index, writing, false)?
                .map(|(place, _)| place)
                .ok_or(()),
            _ => {
                self.unsupported(
                    state,
                    expr.span,
                    "This operation requires a stored place with a tracked lifetime.",
                );
                Err(())
            }
        }
    }

    fn index_place(
        &mut self,
        state: &mut State,
        expr: &Expr,
        base: &Expr,
        index: &Expr,
        writing: bool,
        allow_waiver: bool,
    ) -> Checked<Option<(Place, Number)>> {
        let (mut place, len) = self.array_place(state, base, writing)?;
        let Value::Int(index_value) = self.eval(state, index)? else {
            unreachable!()
        };
        if index_value.min < 0 || !state.strictly_less(&index_value, &len) {
            let lower = expression_name(index, self.locals);
            let array = expression_name(base, self.locals);
            let required = format!("0 <= {lower} and {lower} < {array}.len()");
            let known = format!(
                "{}; {}",
                describe_number(&lower, &index_value),
                describe_number(&format!("{array}.len()"), &len),
            );
            let invalid = index_value.max < 0 || state.less_or_equal(&len, &index_value);
            let mut history: Vec<_> = [
                write_history(
                    state,
                    base,
                    "The array binding or view was last written here",
                ),
                write_history(
                    state,
                    index,
                    "The value used to compute this index was last written here",
                ),
            ]
            .into_iter()
            .flatten()
            .collect();
            let mut help = if index_value.max < 0 {
                "Choose a nonnegative in-bounds index or handle this case as absent.".into()
            } else if let Some(predicate) =
                index_guard(&index.ty, &lower, &array, &index_value, &len, state)
            {
                format!(
                    "Guard with `if {predicate}` and handle the failing case. For a lookup API, returning Option<{}> can represent absence.\nIf the guard uses only caller inputs, add `[#requires: {{ {predicate} }}]` to make the caller prove it.",
                    expr.ty
                )
            } else {
                format!(
                    "Use usize for `{lower}` at its source, updating its function signature and callers if it is an input.\nWith a usize index, guard with `if {lower} < {array}.len()` and handle absence, or require that bound from the caller."
                )
            };
            if !invalid && let Some(span) = self.index_call_origin(state, index) {
                help.push_str("\nIf the call supplies the index, add an `[#ensures: { ... }]` contract to the called function that proves its returned index is in bounds for the array argument.");
                history.push(Related {
                    span,
                    message: "Call contributing to the index value".into(),
                });
            }
            let waived = self.obligation(
                        state, "HUE-M001", expr.span, "Array access cannot be proven in bounds",
                        invalid, known, &required,
                        if invalid { "The known index range lies outside the array." }
                        else { "No dominating condition or contract establishes every required bound for this array and index." },
                        &help,
                        history,
                        allow_waiver,
                    );
            return if waived { Ok(None) } else { Err(()) };
        }
        self.prove("HUE-M001", expr.span);
        place.selectors.push(
            index_value
                .singleton()
                .and_then(|index| usize::try_from(index).ok()),
        );
        Ok(Some((place, index_value)))
    }

    fn index_call_origin(&self, state: &State, index: &Expr) -> Option<Span> {
        if matches!(index.kind, ExprKind::Call(..)) {
            return Some(index.span);
        }
        let storage = &state.roots[observed_root(state, index)?];
        let origin = storage.last_write.unwrap_or(storage.created);
        self.reached_calls
            .iter()
            .find_map(|&(file, start, end, _)| {
                (file == origin.file && origin.start <= start && end <= origin.end)
                    .then(|| Span::new(file, start, end))
            })
    }

    fn deref_place(
        &mut self,
        state: &mut State,
        base: &Expr,
        span: Span,
        writing: bool,
    ) -> Checked<Place> {
        let pointer = if matches!(base.ty, Type::Owner(_)) {
            let owner_place = self.place(state, base, writing)?;
            let Value::Owned(root) =
                self.inspect_place(state, &owner_place, &base.ty, base.span)?
            else {
                unreachable!()
            };
            Pointer {
                place: Place {
                    root,
                    selectors: Vec::new(),
                },
                mutable: true,
                created: base.span,
            }
        } else {
            let Value::Pointer(pointer) = self.eval(state, base)? else {
                unreachable!()
            };
            pointer
        };
        if writing && !pointer.mutable {
            self.fail(
                state,
                "HUE-M005",
                span,
                "Write through a read-only pointer",
                true,
                "the pointer grants read access".into(),
                "a writable pointer",
                "This pointer was established with read-only permission.",
                "Create a writable pointer with &mut from a writable place.",
                vec![Related {
                    span: pointer.created,
                    message: "Pointer created here".into(),
                }],
            );
            return Err(());
        }
        self.live_storage(state, &pointer.place, span, Some(pointer.created))?;
        Ok(pointer.place)
    }

    fn array_place(
        &mut self,
        state: &mut State,
        expr: &Expr,
        writing: bool,
    ) -> Checked<(Place, Number)> {
        let mut place = match expr.ty {
            Type::Ptr { .. } => self.deref_place(state, expr, expr.span, writing)?,
            _ => self.place(state, expr, writing)?,
        };
        self.live_storage(state, &place, expr.span, None)?;
        let mut value = peek_place(state, &place);
        if let Some(Value::Owned(root)) = value {
            place = Place {
                root: *root,
                selectors: Vec::new(),
            };
            value = Some(self.live_storage(state, &place, expr.span, None)?);
        }
        let len = match value {
            Some(Value::Array(items)) => Number::exact(items.len() as i128),
            Some(Value::AbstractArray(len)) => len.clone(),
            None if let Some(Value::AbstractArray(len)) = unknown(&expr.ty) => len,
            _ => {
                self.unsupported(
                    state,
                    expr.span,
                    "Array identity and length are unavailable.",
                );
                return Err(());
            }
        };
        let Value::Int(len) = state.with_range(Value::Int(len)) else {
            unreachable!()
        };
        Ok((place, len))
    }

    fn take(&mut self, state: &mut State, place: &Place, ty: &Type, span: Span) -> Checked<Value> {
        let value = self.inspect_place(state, place, ty, span)?;
        if !ty.is_copy() {
            if !place.selectors.is_empty() {
                self.unsupported(
                    state,
                    span,
                    "Moving an owning array element requires partial-initialization tracking.",
                );
                return Err(());
            }
            state.roots[place.root].contents = Contents::Invalid(span, "Value moved here");
        }
        Ok(value)
    }

    fn drop_value(&mut self, state: &mut State, value: Value, span: Span) {
        match value {
            Value::Owned(root) => {
                let prior = std::mem::replace(
                    &mut state.roots[root].contents,
                    Contents::Invalid(span, "Allocation destroyed here"),
                );
                if let Contents::Live(value) = prior {
                    self.drop_value(state, value, span);
                }
            }
            Value::Array(elements) => {
                for value in elements.into_iter().rev() {
                    self.drop_value(state, value, span);
                }
            }
            Value::Some(value) => self.drop_value(state, *value, span),
            _ => {}
        }
    }

    fn store(
        &mut self,
        state: &mut State,
        place: Place,
        target: &Expr,
        mut value: Value,
        span: Span,
    ) -> Checked<()> {
        state.track_number(span, &mut value);
        let root = place.root;
        if place.selectors.is_empty() {
            match &state.roots[root].contents {
                Contents::Invalid(_, _) => {
                    if let ExprKind::Local(id) = target.kind {
                        state.bind(id, target.span, Contents::Live(value));
                        state.roots[state.locals[id].unwrap()].last_write = Some(span);
                        return Ok(());
                    }
                    self.live_storage(state, &place, span, None)?;
                    unreachable!();
                }
                Contents::Uninitialized(_) => {
                    if !matches!(target.kind, ExprKind::Local(_)) {
                        self.live_storage(state, &place, span, None)?;
                        unreachable!();
                    }
                }
                Contents::Live(_) => {}
            }
            state.roots[root].last_write = Some(span);
            let prior = std::mem::replace(&mut state.roots[root].contents, Contents::Live(value));
            if let Contents::Live(old) = prior {
                self.drop_value(state, old, span);
            }
            return Ok(());
        }
        self.live_storage(state, &place, span, None)?;
        if place.selectors.iter().any(Option::is_none) && !target.ty.is_copy() {
            self.unsupported(
                state,
                span,
                "Replacing an owning element requires an exact selected element.",
            );
            return Err(());
        }
        let Contents::Live(parent) = &mut state.roots[root].contents else {
            unreachable!()
        };
        let mut replaced = Vec::new();
        if !write_projected(parent, &place.selectors, &target.ty, value, &mut replaced) {
            self.unsupported(
                state,
                span,
                "This write needs a precise representation of projected storage.",
            );
            return Err(());
        }
        state.roots[root].last_write = Some(span);
        for old in replaced {
            self.drop_value(state, old, span);
        }
        Ok(())
    }

    fn instruction(&mut self, state: &mut State, instruction: &Instr) -> Checked<()> {
        let span = instruction.span;
        match &instruction.kind {
            InstrKind::Live(id, initial) => {
                let contents = match initial {
                    Some(expr) => Contents::Live(self.eval(state, expr)?),
                    None => Contents::Uninitialized(span),
                };
                state.bind(*id, span, contents);
            }
            InstrKind::Eval(expr) => {
                let value = self.eval(state, expr)?;
                self.drop_value(state, value, span);
            }
            InstrKind::Store {
                place: target,
                value,
                op,
            } => {
                let place = self.place(state, target, true)?;
                let prior = match op {
                    AssignOp::Set => None,
                    _ => Some(self.inspect_place(state, &place, &target.ty, target.span)?),
                };
                let mut result = self.eval(state, value)?;
                if let Some(prior) = prior {
                    result = self.binary(
                        state,
                        assignment_operator(*op),
                        prior,
                        result,
                        &target.ty,
                        span,
                    )?;
                }
                self.store(state, place, target, result, span)?;
            }
            InstrKind::Destroy(expr) => {
                let ExprKind::Local(_) = expr.kind else {
                    self.unsupported(
                        state,
                        expr.span,
                        "Explicit destruction currently requires a named local owner.",
                    );
                    return Err(());
                };
                let place = self.place(state, expr, false)?;
                self.live_storage(state, &place, expr.span, None)?;
                let prior = std::mem::replace(
                    &mut state.roots[place.root].contents,
                    Contents::Invalid(span, "Value explicitly destroyed here"),
                );
                let Contents::Live(value) = prior else {
                    unreachable!()
                };
                self.drop_value(state, value, span);
                self.prove("HUE-M008", span);
            }
            InstrKind::End(id) => {
                if let Some(root) = state.locals[*id].take()
                    && matches!(
                        state.roots[root].contents,
                        Contents::Live(_) | Contents::Uninitialized(_)
                    )
                {
                    let prior = std::mem::replace(
                        &mut state.roots[root].contents,
                        Contents::Invalid(span, "Binding left its lexical scope here"),
                    );
                    if let Contents::Live(value) = prior {
                        if contains_owner(&value) {
                            self.prove("HUE-M008", span);
                        }
                        self.drop_value(state, value, span);
                    }
                }
            }
            InstrKind::Assert(condition) | InstrKind::AssertProof(condition) => {
                let message = if matches!(instruction.kind, InstrKind::AssertProof(_)) {
                    "Compile-time assertion cannot be proven"
                } else {
                    "Loop invariant cannot be proven"
                };
                if !self.assert_condition(state, condition, message) {
                    return Err(());
                }
            }
        }
        Ok(())
    }
}

fn write_projected(
    parent: &mut Value,
    selectors: &[Option<usize>],
    ty: &Type,
    value: Value,
    replaced: &mut Vec<Value>,
) -> bool {
    let Some((selector, rest)) = selectors.split_first() else {
        replaced.push(std::mem::replace(parent, value));
        return true;
    };
    let Value::Array(items) = parent else {
        return matches!(parent, Value::AbstractArray(_)) && ty.is_copy() && unknown(ty).is_some();
    };
    if let Some(index) = *selector {
        return items
            .get_mut(index)
            .is_some_and(|item| write_projected(item, rest, ty, value, replaced));
    }
    let Some(value) = unknown(ty) else {
        return false;
    };
    items
        .iter_mut()
        .all(|item| write_projected(item, rest, ty, value.clone(), replaced))
}

fn index_guard(
    ty: &Type,
    index: &str,
    array: &str,
    number: &Number,
    len: &Number,
    state: &State,
) -> Option<String> {
    let Type::Int(int) = ty else { return None };
    if *ty == Type::USIZE {
        return Some(format!("{index} < {array}.len()"));
    }
    if state.strictly_less(number, len) {
        // The upper bound holds independent of the missing nonnegative guard.
        return Some(format!("0 <= {index}"));
    }
    let width = len.singleton().filter(|length| *length <= limits(int).1)?;
    if number.min < 0 {
        Some(format!("0 <= {index} && {index} < {width}"))
    } else {
        Some(format!("{index} < {width}"))
    }
}

fn describe_number(name: &str, number: &Number) -> String {
    if let Some(value) = number.singleton() {
        format!("{name} = {value}")
    } else {
        format!("{} <= {name} <= {}", number.min, number.max)
    }
}

fn expression_name(expr: &Expr, locals: &[crate::ir::Local]) -> String {
    match &expr.kind {
        ExprKind::Int(value) => value.to_string(),
        ExprKind::Local(id) => locals
            .get(*id)
            .map_or_else(|| "binding".into(), |local| local.name.clone()),
        ExprKind::Deref(inner) => format!("*{}", expression_name(inner, locals)),
        ExprKind::Neg(inner) => format!("-{}", expression_name(inner, locals)),
        ExprKind::Inner(inner) => format!("{}.inner()", expression_name(inner, locals)),
        ExprKind::Len(inner) => format!("{}.len()", expression_name(inner, locals)),
        _ => "expression".into(),
    }
}
impl Checker<'_> {
    fn eval(&mut self, state: &mut State, expr: &Expr) -> Checked<Value> {
        let at = expr.span;
        if self.stage.is_some() {
            self.check_staged_expression(state, expr)?;
        }
        match &expr.kind {
            ExprKind::Int(value) => {
                let Type::Int(int) = &expr.ty else {
                    unreachable!()
                };
                if *value > limits(int).1 as u128 {
                    self.fail(
                        state,
                        "HUE-M007",
                        at,
                        "Integer literal is out of range",
                        true,
                        value.to_string(),
                        "a value representable in the selected integer type",
                        "The literal exceeds the integer type's maximum.",
                        "Use a larger integer type or a smaller literal.",
                        vec![],
                    );
                    return Err(());
                }
                Ok(Value::Int(Number::exact(*value as i128)))
            }
            ExprKind::Bool(value) => Ok(Value::Bool(Some(*value))),
            ExprKind::Char(value) => Ok(Value::Char(Some(*value))),
            ExprKind::Text(value) => {
                let root = state.allocate(at, Contents::Live(Value::Text(Some(value.len()))));
                Ok(Value::Pointer(Pointer {
                    place: Place {
                        root,
                        selectors: Vec::new(),
                    },
                    mutable: false,
                    created: at,
                }))
            }
            ExprKind::Comptime(value) => {
                if self.stage.is_none() {
                    self.stage_error(
                        "HUE-C002",
                        "compile-time expression was not staged before verification",
                        at,
                    );
                    return Err(());
                }
                self.eval(&mut State::new(0), value)
            }
            ExprKind::ComptimeBlock(function) => {
                self.execute_staged_function(function, Vec::new(), at)
            }
            ExprKind::None => Ok(Value::None),
            ExprKind::Some(value) => Ok(Value::Some(Box::new(self.eval(state, value)?))),
            ExprKind::Unit => Ok(Value::Unit),
            ExprKind::Index(base, index)
                if matches!(expr.ty, Type::Int(_) | Type::Bool | Type::Unit) =>
            {
                match self.index_place(state, expr, base, index, false, true)? {
                    Some((place, index)) => {
                        let mut value = self.take(state, &place, &expr.ty, at)?;
                        if let Value::Int(number) = &mut value
                            && place.selectors.len() == 1
                            && matches!(&state.roots[place.root].contents, Contents::Live(Value::AbstractArray(Number { symbol: Some(Symbol::Length(root)), .. })) if *root == place.root)
                            && !state.roots[place.root].heap
                        {
                            let key = index
                                .singleton()
                                .map(ReadIndex::Exact)
                                .or_else(|| index.symbol.map(ReadIndex::Symbol));
                            if let Some(key) = key {
                                let sample = state.reads.iter().find(|sample| {
                                    sample.array == place.root && sample.index == key
                                });
                                let id = if let Some(sample) = sample {
                                    sample.value
                                } else {
                                    let id = state.allocate(at, Contents::Live(Value::Unit));
                                    state.reads.push(SliceRead {
                                        array: place.root,
                                        index: key,
                                        value: id,
                                    });
                                    id
                                };
                                number.symbol = Some(Symbol::Snapshot(id));
                            }
                        }
                        Ok(state.with_range(value))
                    }
                    None => Ok(unknown(&expr.ty).unwrap()),
                }
            }
            ExprKind::Local(_) | ExprKind::Deref(_) | ExprKind::Index(_, _) => {
                if !expr.ty.is_copy() && !matches!(expr.kind, ExprKind::Local(_)) {
                    self.unsupported(state, at, "Moving owners out of projected storage requires explicit ownership tracking for that projection.");
                    return Err(());
                }
                let place = self.place(state, expr, false)?;
                self.take(state, &place, &expr.ty, at)
            }
            ExprKind::Array(elements) | ExprKind::HeapArray(elements) => {
                let elements = elements
                    .iter()
                    .map(|item| self.eval(state, item))
                    .collect::<Checked<Vec<_>>>()?;
                let value = Value::Array(elements);
                if matches!(expr.kind, ExprKind::HeapArray(_)) {
                    self.allocation(state, at);
                    return Ok(Value::Owned(state.heap(at, value)));
                }
                Ok(value)
            }
            ExprKind::Alloc(inner) => {
                let mut value = self.eval(state, inner)?;
                if matches!(&expr.ty, Type::Owner(inner) if **inner == Type::Str) {
                    let Value::Pointer(pointer) = value else {
                        unreachable!()
                    };
                    value = self
                        .live_storage(state, &pointer.place, at, Some(pointer.created))?
                        .clone();
                }
                self.allocation(state, at);
                Ok(Value::Owned(state.heap(at, value)))
            }
            ExprKind::Borrow { mutable, place } => {
                let place_ty = &place.ty;
                let mut place = self.place(state, place, *mutable)?;
                if !mutable && matches!(place_ty, Type::Owner(inner) if **inner == Type::Str) {
                    let Value::Owned(root) = self.inspect_place(state, &place, place_ty, at)?
                    else {
                        unreachable!()
                    };
                    place = Place {
                        root,
                        selectors: Vec::new(),
                    };
                }
                self.live_storage(state, &place, at, None)?;
                self.prove("HUE-M003", at);
                Ok(Value::Pointer(Pointer {
                    place,
                    mutable: *mutable,
                    created: at,
                }))
            }
            ExprKind::Neg(inner) => {
                if let ExprKind::Int(value) = inner.kind
                    && let Type::Int(int) = &expr.ty
                {
                    let (min, _) = limits(int);
                    if min < 0 && value == (-min) as u128 {
                        return Ok(Value::Int(Number::exact(min)));
                    }
                }
                let inner = self.eval(state, inner)?;
                self.binary(
                    state,
                    BinOp::Sub,
                    Value::Int(Number::exact(0)),
                    inner,
                    &expr.ty,
                    at,
                )
            }
            ExprKind::Not(inner) => {
                let Value::Bool(value) = self.eval(state, inner)? else {
                    unreachable!()
                };
                Ok(Value::Bool(value.map(|value| !value)))
            }
            ExprKind::Binary(op, left, right) => {
                let left_value = self.eval(state, left)?;
                match (op, left_value) {
                    (BinOp::And, Value::Bool(known)) | (BinOp::Or, Value::Bool(known)) => {
                        let needed = *op == BinOp::And;
                        if let Some(value) = known {
                            if value == needed {
                                return self.eval(state, right);
                            }
                            return Ok(Value::Bool(Some(value)));
                        }
                        let mut conditional = state.clone();
                        conditional.feasible = false;
                        if is_read_only(left) && !self.assume(&mut conditional, left, needed) {
                            return Ok(Value::Bool(Some(!needed)));
                        }
                        let Value::Bool(value) = self.eval(&mut conditional, right)? else {
                            unreachable!()
                        };
                        if !is_read_only(right) {
                            self.unsupported(state, at, "The lazy Boolean operand changes state on only one control-flow edge.");
                            return Err(());
                        }
                        Ok(Value::Bool(value.filter(|value| *value != needed)))
                    }
                    (BinOp::Coalesce, Value::Some(value)) => Ok(*value),
                    (BinOp::Coalesce, Value::None) => self.eval(state, right),
                    (BinOp::Coalesce, Value::Maybe(_)) => {
                        if !is_read_only(right) {
                            self.unsupported(state, at, "An unresolved optional fallback must preserve ownership and storage.");
                            return Err(());
                        }
                        let mut conditional = state.clone();
                        conditional.feasible = false;
                        if self.assume_absence(&mut conditional, left, true) {
                            self.eval(&mut conditional, right)?;
                        }
                        unknown(&expr.ty).ok_or_else(|| {
                            self.unsupported(
                                state,
                                at,
                                "The optional payload has no common abstract value.",
                            );
                        })
                    }
                    (op, left_value) => {
                        let right_value = self.eval(state, right)?;
                        self.binary(state, *op, left_value, right_value, &expr.ty, at)
                    }
                }
            }
            ExprKind::Len(array) => {
                if matches!(&array.ty, Type::Ptr { inner, .. } | Type::Owner(inner) if **inner == Type::Str)
                {
                    let place = self.deref_place(state, array, at, false)?;
                    let Value::Text(length) = self.live_storage(state, &place, at, None)? else {
                        unreachable!()
                    };
                    return Ok(Value::Int(length.map_or(
                        Number::full(&Int {
                            signed: false,
                            bits: 64,
                        }),
                        |n| Number::exact(n as i128),
                    )));
                }
                let (_, len) = self.array_place(state, array, false)?;
                Ok(Value::Int(len))
            }
            ExprKind::Inner(option) => {
                let value = self.eval(state, option)?;
                if let Value::Some(value) = value {
                    self.prove("HUE-M006", at);
                    return Ok(state.with_range(*value));
                }
                let absent = matches!(value, Value::None);
                let waived = self.obligation(
                    state,
                    "HUE-M006",
                    at,
                    "Optional extraction requires a present value",
                    absent,
                    if absent {
                        "the option is None".into()
                    } else {
                        "presence is unknown".into()
                    },
                    "a dominating proof that the option is present",
                    "The option may be absent on this execution path.",
                    "Guard extraction with if option != None or use ?? to supply a fallback.",
                    write_history(state, option, "This optional value was last written here")
                        .into_iter()
                        .collect(),
                    matches!(value, Value::Maybe(_)) && unknown(&expr.ty).is_some(),
                );
                if waived {
                    Ok(unknown(&expr.ty).unwrap())
                } else {
                    Err(())
                }
            }
            ExprKind::Call(id, args) => {
                if self.stage.is_some() {
                    self.call_staged(state, *id, args, at)
                } else {
                    self.call(state, *id, args, at)
                }
            }
            ExprKind::Push(array, element) => self.push(state, array, element, at),
            ExprKind::Slice(inner) => {
                let Value::Pointer(mut pointer) = self.eval(state, inner)? else {
                    unreachable!()
                };
                let Type::Ptr { mutable, .. } = &expr.ty else {
                    unreachable!()
                };
                pointer.mutable = pointer.mutable && *mutable;
                let value = self.inspect_place(state, &pointer.place, &inner.ty, at)?;
                match value {
                    Value::Owned(root) => {
                        pointer.place = Place {
                            root,
                            selectors: Vec::new(),
                        };
                        let target =
                            self.live_storage(state, &pointer.place, at, Some(pointer.created))?;
                        if !matches!(target, Value::Array(_) | Value::AbstractArray(_)) {
                            self.unsupported(
                                state,
                                at,
                                "Slice conversion requires array backing storage.",
                            );
                            return Err(());
                        }
                    }
                    Value::Array(_) | Value::AbstractArray(_) => {}
                    _ => {
                        self.unsupported(
                            state,
                            at,
                            "Slice conversion requires initialized array storage.",
                        );
                        return Err(());
                    }
                }
                Ok(Value::Pointer(pointer))
            }
            ExprKind::Quantified {
                binder,
                start,
                end,
                predicate,
            } => self.quantified(state, *binder, start, end, predicate, at),
            ExprKind::Error => {
                self.unsupported(state, at, "Typed IR contains an unresolved expression.");
                Err(())
            }
        }
    }

    fn binary(
        &mut self,
        state: &mut State,
        op: BinOp,
        left: Value,
        right: Value,
        ty: &Type,
        span: Span,
    ) -> Checked<Value> {
        if let (Value::Int(left), Value::Int(right)) = (&left, &right) {
            if let Some(result) = compare_numbers(state, op, left, right) {
                return Ok(Value::Bool(result));
            }
            let Type::Int(int) = ty else { unreachable!() };
            return self
                .arithmetic(state, op, left, right, int, span)
                .map(Value::Int);
        }
        if matches!(op, BinOp::Eq | BinOp::Ne) {
            let equal = match (&left, &right) {
                (Value::Bool(Some(left)), Value::Bool(Some(right))) => Some(left == right),
                (Value::Char(Some(left)), Value::Char(Some(right))) => Some(left == right),
                (Value::None, Value::None) | (Value::Unit, Value::Unit) => Some(true),
                (Value::Some(_), Value::None) | (Value::None, Value::Some(_)) => Some(false),
                _ => None,
            };
            return Ok(Value::Bool(
                equal.map(|equal| if op == BinOp::Eq { equal } else { !equal }),
            ));
        }
        self.unsupported(
            state,
            span,
            "The binary operation has no supported abstract semantics.",
        );
        Err(())
    }

    fn arithmetic(
        &mut self,
        state: &mut State,
        op: BinOp,
        left: &Number,
        right: &Number,
        int: &Int,
        span: Span,
    ) -> Checked<Number> {
        let (minimum, maximum) = limits(int);
        if matches!(op, BinOp::Div | BinOp::Rem) && right.min <= 0 && right.max >= 0 {
            let waived = self.obligation(
                state,
                "HUE-M007",
                span,
                "Divisor cannot be proven nonzero",
                right.singleton() == Some(0),
                describe_number("divisor", right),
                "divisor != 0",
                "The divisor range still includes zero.",
                "Guard the division with a nonzero check and handle the zero case explicitly.",
                vec![],
                true,
            );
            if !waived {
                return Err(());
            }
        }
        if matches!(op, BinOp::Div | BinOp::Rem)
            && int.signed
            && left.min <= minimum
            && right.min <= -1
            && right.max >= -1
        {
            let waived = self.obligation(
                state,
                "HUE-M007",
                span,
                "Signed division may overflow",
                left.singleton() == Some(minimum) && right.singleton() == Some(-1),
                format!(
                    "{}; {}",
                    describe_number("left operand", left),
                    describe_number("divisor", right)
                ),
                "operands other than the minimum signed integer and -1",
                "The minimum negative integer has no positive counterpart in this type.",
                "Guard the minimum value or use a wider signed type.",
                vec![],
                true,
            );
            if !waived {
                return Err(());
            }
        }

        if matches!(op, BinOp::Div | BinOp::Rem)
            && (right.min <= 0 && right.max >= 0
                || int.signed && left.min <= minimum && right.min <= -1 && right.max >= -1)
        {
            return Ok(Number::full(int));
        }

        let range = match op {
            BinOp::Add => Some((left.min + right.min, left.max + right.max)),
            BinOp::Sub => Some((left.min - right.max, left.max - right.min)),
            BinOp::Mul => cross_range(left, right, i128::checked_mul),
            BinOp::Div => cross_range(left, right, i128::checked_div),
            BinOp::Rem => {
                if let (Some(left), Some(right)) = (left.singleton(), right.singleton()) {
                    let remainder = left % right;
                    Some((remainder, remainder))
                } else {
                    let magnitude = (right.min.abs().max(right.max.abs()) - 1).max(0);
                    Some((
                        left.min.min(0).max(-magnitude),
                        left.max.max(0).min(magnitude),
                    ))
                }
            }
            _ => unreachable!(),
        };

        if let Some((min, max)) = range
            && minimum <= min
            && max <= maximum
        {
            self.prove("HUE-M007", span);
            let mut result = Number {
                min,
                max,
                symbol: None,
            };
            // The representation applies only after proving arithmetic safe,
            // so the mathematical ordering cannot be invalidated by wrapping.
            let ordered_operand = match op {
                BinOp::Sub if right.min > 0 => left.symbol.as_ref().map(|symbol| (symbol, true)),
                BinOp::Add if right.min > 0 && left.symbol.is_some() => {
                    left.symbol.as_ref().map(|symbol| (symbol, false))
                }
                BinOp::Add if left.min > 0 => right.symbol.as_ref().map(|symbol| (symbol, false)),
                _ => None,
            };
            if let Some((operand, result_first)) = ordered_operand
                && result.singleton().is_none()
            {
                let identity = state.allocate(span, Contents::Live(Value::Unit));
                let symbol = Symbol::Snapshot(identity);
                let (left, right) = if result_first {
                    (symbol.clone(), operand.clone())
                } else {
                    (operand.clone(), symbol.clone())
                };
                state.upper_bounds.push(Relation {
                    left,
                    right,
                    strict: true,
                });
                result.symbol = Some(symbol);
            }
            return Ok(result);
        }
        let definitely_overflows = range.is_some_and(|(min, max)| min > maximum || max < minimum)
            || (range.is_none() && left.singleton().is_some() && right.singleton().is_some());
        let waived = self.obligation(
            state,
            "HUE-M007",
            span,
            "Integer result cannot be proven representable",
            definitely_overflows,
            format!(
                "{}; {}",
                describe_number("left operand", left),
                describe_number("right operand", right)
            ),
            &format!("{minimum} <= result <= {maximum}"),
            "The inferred operand ranges allow a result outside the integer type.",
            "Narrow the operand ranges with guards or requires, or select a wider type.",
            vec![],
            true,
        );
        if waived {
            Ok(Number::full(int))
        } else {
            Err(())
        }
    }

    fn assert_condition(&mut self, state: &mut State, condition: &Expr, message: &str) -> bool {
        if !is_read_only(condition) || !expression_has_no_calls(condition) {
            self.unsupported(
                state,
                condition.span,
                "Assertions must preserve ownership and storage.",
            );
            return false;
        }
        let previous = std::mem::replace(&mut self.proving_assertion, true);
        let prior_counterexample = self.quantified_counterexample.take();
        let value = self.eval(state, condition);
        let counterexample =
            std::mem::replace(&mut self.quantified_counterexample, prior_counterexample);
        self.proving_assertion = previous;
        match value {
            Ok(Value::Bool(Some(true))) => {
                self.prove("HUE-M009", condition.span);
                self.assume(state, condition, true)
            }
            Ok(Value::Bool(known)) => {
                let known_facts = match (known, counterexample) {
                    (Some(false), Some((span, index))) if span == condition.span => {
                        format!("the condition is false at quantified index {index}")
                    }
                    (Some(false), _) => "the condition is false".into(),
                    _ => "the condition is unresolved".into(),
                };
                self.fail(
                    state, "HUE-M009", condition.span, message, known == Some(false),
                    known_facts,
                    "the declared condition must hold on this path",
                    "The current facts do not imply the asserted condition.",
                    "Strengthen preceding guards or revise the declared contract to match the verified behavior.",
                    vec![],
                );
                false
            }
            Err(()) => false,
            _ => unreachable!(),
        }
    }
}

fn cross_range(
    left: &Number,
    right: &Number,
    operation: fn(i128, i128) -> Option<i128>,
) -> Option<(i128, i128)> {
    let values = [
        operation(left.min, right.min)?,
        operation(left.min, right.max)?,
        operation(left.max, right.min)?,
        operation(left.max, right.max)?,
    ];
    Some((*values.iter().min().unwrap(), *values.iter().max().unwrap()))
}

fn compare_numbers(
    state: &State,
    op: BinOp,
    left: &Number,
    right: &Number,
) -> Option<Option<bool>> {
    let same = left.symbol.is_some() && left.symbol == right.symbol;
    let less = state.strictly_less(left, right);
    let greater = state.strictly_less(right, left);
    let equal = same || left.singleton().is_some() && left.singleton() == right.singleton();
    let distinct = less || greater;
    Some(match op {
        BinOp::Lt if state.less_or_equal(right, left) => Some(false),
        BinOp::Lt if less => Some(true),
        BinOp::Le if greater => Some(false),
        BinOp::Le if state.less_or_equal(left, right) => Some(true),
        BinOp::Gt if state.less_or_equal(left, right) => Some(false),
        BinOp::Gt if greater => Some(true),
        BinOp::Ge if less => Some(false),
        BinOp::Ge if state.less_or_equal(right, left) => Some(true),
        BinOp::Eq if equal => Some(true),
        BinOp::Eq if distinct => Some(false),
        BinOp::Ne if equal => Some(false),
        BinOp::Ne if distinct => Some(true),
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne => None,
        _ => return None,
    })
}

fn assignment_operator(op: AssignOp) -> BinOp {
    match op {
        AssignOp::Set => unreachable!(),
        AssignOp::Add => BinOp::Add,
        AssignOp::Sub => BinOp::Sub,
        AssignOp::Mul => BinOp::Mul,
        AssignOp::Div => BinOp::Div,
        AssignOp::Rem => BinOp::Rem,
    }
}

fn is_read_only(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Int(_)
        | ExprKind::Bool(_)
        | ExprKind::Char(_)
        | ExprKind::Text(_)
        | ExprKind::Unit
        | ExprKind::None => true,
        ExprKind::Len(array) => is_read_only_place(array),
        ExprKind::Local(_) => expr.ty.is_copy(),
        ExprKind::Borrow { place, .. } => is_read_only_place(place),
        ExprKind::Some(value)
        | ExprKind::Comptime(value)
        | ExprKind::Neg(value)
        | ExprKind::Not(value)
        | ExprKind::Inner(value)
        | ExprKind::Slice(value)
        | ExprKind::Deref(value) => expr.ty.is_copy() && is_read_only(value),
        ExprKind::Array(items) | ExprKind::Call(_, items) => items.iter().all(is_read_only),
        ExprKind::Index(base, index) => {
            expr.ty.is_copy() && is_read_only_place(base) && is_read_only(index)
        }
        ExprKind::Binary(_, left, right) => is_read_only(left) && is_read_only(right),
        ExprKind::Quantified {
            start,
            end,
            predicate,
            ..
        } => is_read_only(start) && is_read_only(end) && is_read_only(predicate),
        _ => false,
    }
}

fn is_read_only_place(place: &Expr) -> bool {
    match &place.kind {
        ExprKind::Local(_) => true,
        ExprKind::Deref(value) => is_read_only(value) || matches!(value.kind, ExprKind::Local(_)),
        ExprKind::Index(base, index) => is_read_only_place(base) && is_read_only(index),
        _ => false,
    }
}
impl Checker<'_> {
    fn assume(&mut self, state: &mut State, condition: &Expr, truth: bool) -> bool {
        match &condition.kind {
            ExprKind::Bool(value) => *value == truth,
            ExprKind::Local(_) | ExprKind::Inner(_) if condition.ty == Type::Bool => {
                let Some(Value::Bool(value)) = peek_value_mut(state, condition) else {
                    return true;
                };
                if let Some(value) = value {
                    return *value == truth;
                }
                *value = Some(truth);
                true
            }
            ExprKind::Not(inner) => self.assume(state, inner, !truth),
            ExprKind::Binary(BinOp::And, left, right) if truth => {
                self.assume(state, left, true) && self.assume(state, right, true)
            }
            ExprKind::Binary(BinOp::Or, left, right) if !truth => {
                self.assume(state, left, false) && self.assume(state, right, false)
            }
            ExprKind::Binary(BinOp::Or, left, right)
            | ExprKind::Binary(BinOp::And, left, right) => {
                // With the easy pair cases handled above, the other operand
                // must agree whenever a known operand cannot witness this result.
                if let Some(known) = peek_bool(state, left) {
                    if known == truth {
                        return true;
                    }
                    self.assume(state, right, truth)
                } else if let Some(known) = peek_bool(state, right) {
                    if known == truth {
                        return true;
                    }
                    self.assume(state, left, truth)
                } else {
                    true
                }
            }
            ExprKind::Binary(BinOp::Eq | BinOp::Ne, left, right)
                if matches!(left.kind, ExprKind::None) || matches!(right.kind, ExprKind::None) =>
            {
                let (ExprKind::Binary(op, _, _), option) = (
                    &condition.kind,
                    if matches!(left.kind, ExprKind::None) {
                        right
                    } else {
                        left
                    },
                ) else {
                    unreachable!()
                };
                self.assume_absence(state, option, truth == (*op == BinOp::Eq))
            }
            ExprKind::Binary(op @ (BinOp::Eq | BinOp::Ne), left, right)
                if left.ty == Type::Bool =>
            {
                let equal = truth == (*op == BinOp::Eq);
                if let Some(value) = peek_bool(state, left) {
                    self.assume(state, right, value == equal)
                } else if let Some(value) = peek_bool(state, right) {
                    self.assume(state, left, value == equal)
                } else {
                    true
                }
            }
            ExprKind::Binary(op, left, right) => {
                let Some(left) = peek_number(state, left) else {
                    return true;
                };
                let Some(right) = peek_number(state, right) else {
                    return true;
                };
                assume_order(state, *op, &left, &right, truth)
            }
            _ => true,
        }
    }

    fn assume_absence(&mut self, state: &mut State, option: &Expr, absent: bool) -> bool {
        let (ExprKind::Local(id), Type::Option(inner)) = (&option.kind, &option.ty) else {
            return true;
        };
        let Some(root) = local_root(state, *id) else {
            return true;
        };
        let Contents::Live(value) = &mut state.roots[root].contents else {
            return true;
        };
        match value {
            Value::Some(_) => !absent,
            Value::None => absent,
            Value::Maybe(payload) => {
                let payload = payload.take();
                let replacement = if absent {
                    Value::None
                } else {
                    match payload.map(|payload| *payload) {
                        Some(PresentPayload { value, bounds }) => {
                            state.add_bounds(bounds);
                            Value::Some(Box::new(value))
                        }
                        None => {
                            let mut value = unknown(inner).unwrap();
                            state.track_number(option.span, &mut value);
                            Value::Some(Box::new(value))
                        }
                    }
                };
                state.roots[root].contents = Contents::Live(replacement);
                true
            }
            _ => true,
        }
    }

    fn call(&mut self, state: &mut State, id: usize, args: &[Expr], span: Span) -> Checked<Value> {
        let signature = &self.signatures[id];
        let arguments = args
            .iter()
            .map(|argument| self.eval(state, argument))
            .collect::<Checked<Vec<_>>>()?;
        for ((argument, parameter), value) in args.iter().zip(&signature.params).zip(&arguments) {
            if let Type::Ptr { mutable, inner } = &parameter.ty {
                if *mutable
                    || match inner.as_ref() {
                        Type::Slice(element) => unknown(element).is_none(),
                        ty => unknown(ty).is_none(),
                    }
                {
                    self.unsupported(
                        state,
                        argument.span,
                        "The callee can only receive read-only pointers to initialized Copy data.",
                    );
                    return Err(());
                }
                let Value::Pointer(pointer) = value else {
                    unreachable!()
                };
                self.live_storage(state, &pointer.place, argument.span, Some(pointer.created))?;
                if matches!(inner.as_ref(), Type::Slice(_)) {
                    let target = self.inspect_place(state, &pointer.place, inner, argument.span)?;
                    if !matches!(target, Value::Array(_) | Value::AbstractArray(_)) {
                        self.unsupported(
                            state,
                            argument.span,
                            "A slice argument must refer to initialized array storage.",
                        );
                        return Err(());
                    }
                }
            } else if unknown(&parameter.ty).is_none() {
                self.unsupported(
                    state,
                    argument.span,
                    "The callee's argument carries ownership or embedded provenance.",
                );
                return Err(());
            }
        }

        let mut result = unknown(&signature.ret);
        let use_postconditions = self.verified_callees.get(id) == Some(&true)
            && !signature.ensures.is_empty()
            && matches!(
                result,
                Some(Value::Int(_) | Value::Bool(_) | Value::Maybe(_))
            );
        if !signature.requires.is_empty() || use_postconditions {
            let mut call_state = state.clone();
            call_state.locals = vec![None; arguments.len()];
            for (index, argument) in arguments.into_iter().enumerate() {
                call_state.bind(index, args[index].span, Contents::Live(argument));
            }
            let mut preconditions_proven = true;
            for requirement in &signature.requires {
                if !is_read_only(requirement) {
                    self.unsupported(
                        state,
                        span,
                        "The callee requirement must preserve ownership and storage.",
                    );
                    return Err(());
                }
                if !expression_has_no_calls(requirement) {
                    self.unsupported(
                        state,
                        span,
                        "Calls in contracts require a verified termination and effects summary.",
                    );
                    return Err(());
                }
                let Value::Bool(known) = self.eval(&mut call_state, requirement)? else {
                    unreachable!()
                };
                if known != Some(true) {
                    let waived = self.obligation(
                        state, "HUE-M009", span, "Call requires an unestablished precondition",
                        known == Some(false), format!("call to {}", signature.name),
                        "prove the callee's requires clause using the supplied arguments",
                        if known == Some(false) { "The condition is false for these arguments." }
                        else { "The caller's current facts do not imply the condition." },
                        "Guard this call or add a precondition to the caller and prove it at its call sites.",
                        vec![Related { span: requirement.span, message: "Required condition declared here".into() }],
                        true,
                    );
                    if !waived {
                        return Err(());
                    }
                    preconditions_proven = false;
                    continue;
                }
                self.prove("HUE-M009", span);
            }
            if use_postconditions && preconditions_proven {
                result = result.map(|value| {
                    self.refine_call_result(state, &mut call_state, signature, value, span)
                });
            }
        }
        let Some(value) = result else {
            self.unsupported(state, span, "Returning values that carry ownership or pointers requires a verified effects summary.");
            return Err(());
        };
        self.reached_calls
            .insert((span.file, span.start, span.end, id));
        Ok(value)
    }

    fn refine_call_result(
        &mut self,
        caller: &mut State,
        call: &mut State,
        signature: &Signature,
        fallback: Value,
        span: Span,
    ) -> Value {
        let slot = call.locals.len();
        call.locals.push(None);
        call.bind(slot, span, Contents::Live(fallback.clone()));
        let result_root = call.locals[slot].unwrap();
        let apply = |checker: &mut Self, call: &mut State| {
            signature
                .ensures
                .iter()
                .all(|condition| checker.assume(call, condition, true))
        };
        if !apply(self, call) {
            // An impossible successful return does not normalize into a value.
            // Keep checking conservatively without importing any of its facts.
            return fallback;
        }
        let Contents::Live(result) = &call.roots[result_root].contents else {
            unreachable!();
        };
        if matches!(result, Value::Maybe(_))
            && let Type::Option(inner) = &signature.ret
            && let Some(mut payload) = unknown(inner)
        {
            // Narrow the present case separately. These facts remain latent
            // until a caller proves presence, even though both cases are possible.
            call.track_number(span, &mut payload);
            call.roots[result_root].contents = Contents::Live(Value::Some(Box::new(payload)));
            if !apply(self, call) {
                return fallback;
            }
            let Contents::Live(Value::Some(payload)) = &call.roots[result_root].contents else {
                return fallback;
            };
            let (value, bounds) = rehome_call_value(caller, call, *payload.clone(), span);
            return Value::Maybe(Some(Box::new(PresentPayload { value, bounds })));
        }
        let result = result.clone();
        let result = if matches!(result, Value::Some(_)) {
            // A later clause can establish presence, activating an earlier
            // disjunctive payload guarantee.
            if !apply(self, call) {
                return fallback;
            }
            let Contents::Live(result) = &call.roots[result_root].contents else {
                unreachable!();
            };
            result.clone()
        } else {
            result
        };
        let (result, bounds) = rehome_call_value(caller, call, result, span);
        caller.add_bounds(bounds);
        result
    }

    fn return_value(&mut self, state: &mut State, function: &Function, expr: &Expr, value: Value) {
        if let Some(pointer) = first_pointer(&value) {
            let storage = &state.roots[pointer.place.root];
            let mut related = vec![
                Related {
                    span: storage.created,
                    message: "Target storage originated here".into(),
                },
                Related {
                    span: pointer.created,
                    message: "Pointer created here".into(),
                },
            ];
            let invalid = if let Contents::Invalid(at, event) = storage.contents {
                related.push(Related {
                    span: at,
                    message: event.into(),
                });
                true
            } else {
                false
            };
            self.fail(
                state,
                "HUE-M004",
                expr.span,
                "Pointer cannot escape through a return value",
                invalid,
                if invalid {
                    "the target lifetime has ended before the return".into()
                } else {
                    "pointee lifetime is local to this verification scope".into()
                },
                "proof that the storage outlives every subsequent pointer access",
                "The caller has no verified storage lifetime for this pointer.",
                "Return the pointed-to Copy value or take a read-only pointer scoped to the call.",
                related,
            );
            return;
        }
        if unknown(&function.signature.ret).is_none() {
            self.unsupported(
                state,
                expr.span,
                "Return type carries ownership or embedded provenance across a call boundary.",
            );
            return;
        }
        for storage in &state.roots {
            if storage.heap && matches!(storage.contents, Contents::Live(_)) {
                self.fail(
                    state, "HUE-M008", expr.span, "Return leaves an owned allocation live",
                    true, "the allocation still has initialized owned storage".into(),
                    "destruction before a scalar or Copy return",
                    "No scope cleanup or explicit destruction released this storage before the return.",
                    "Keep the owning value in a lexical binding that is cleaned up before returning.",
                    vec![Related { span: storage.created, message: "Allocation originated here".into() }],
                );
                return;
            }
        }
        if function.signature.ensures.is_empty() {
            return;
        }
        let param_count = function.signature.params.len();
        let original = function.locals.len();
        let entry_parameters = state.locals[original..original + param_count].to_vec();
        state.locals = entry_parameters;
        state.locals.push(None);
        state.bind(param_count, expr.span, Contents::Live(value));
        for condition in &function.signature.ensures {
            if !self.assert_condition(state, condition, "Postcondition cannot be proven") {
                return;
            }
        }
    }
}

fn contains_owner(value: &Value) -> bool {
    match value {
        Value::Owned(_) => true,
        Value::Some(value) => contains_owner(value),
        Value::Array(values) => values.iter().any(contains_owner),
        _ => false,
    }
}
fn first_pointer(value: &Value) -> Option<&Pointer> {
    match value {
        Value::Pointer(pointer) => Some(pointer),
        Value::Some(value) => first_pointer(value),
        Value::Array(values) => values.iter().find_map(first_pointer),
        _ => None,
    }
}

fn local_root(state: &State, id: usize) -> Option<usize> {
    let position = if id == usize::MAX {
        state.locals.len().checked_sub(1)?
    } else {
        id
    };
    state.locals.get(position).copied().flatten().or_else(|| {
        state
            .proof_locals
            .iter()
            .rev()
            .find_map(|&(binder, root)| (id == binder).then_some(root))
    })
}

fn peek_place<'a>(state: &'a State, place: &Place) -> Option<&'a Value> {
    let Contents::Live(value_ref) = &state.roots[place.root].contents else {
        return None;
    };
    let mut value = value_ref;
    for selector in &place.selectors {
        let (Some(index), Value::Array(items)) = (selector, value) else {
            return None;
        };
        value = items.get(*index)?;
    }
    Some(value)
}

fn symbol_is_visible(symbol: &Symbol, roots: usize) -> bool {
    match symbol {
        Symbol::Parameter(_) => true,
        Symbol::Length(root) | Symbol::Snapshot(root) => *root < roots,
    }
}

fn rehome_call_value(
    caller: &mut State,
    call: &State,
    value: Value,
    span: Span,
) -> (Value, Vec<Relation>) {
    let mut result = call.with_range(value);
    let mut bounds = Vec::new();
    match &mut result {
        Value::Some(payload) => {
            let (inner, inner_bounds) = rehome_call_value(caller, call, *payload.clone(), span);
            **payload = inner;
            bounds = inner_bounds;
        }
        Value::Int(number) if number.symbol.is_some() => {
            let local_symbol = number.symbol.take().unwrap();
            let caller_roots = caller.roots.len();
            let related = call.upper_bounds.iter().filter(|relation| {
                (relation.left == local_symbol && symbol_is_visible(&relation.right, caller_roots))
                    || (relation.right == local_symbol
                        && symbol_is_visible(&relation.left, caller_roots))
            });
            for relation in related {
                // Only identities already visible to the caller can appear on
                // the other side of imported relations.
                let symbol = number.symbol.get_or_insert_with(|| {
                    let identity = caller.allocate(span, Contents::Live(Value::Unit));
                    Symbol::Snapshot(identity)
                });
                let substitute = |original: &Symbol| {
                    if *original == local_symbol {
                        symbol.clone()
                    } else {
                        original.clone()
                    }
                };
                bounds.push(Relation {
                    left: substitute(&relation.left),
                    right: substitute(&relation.right),
                    strict: relation.strict,
                });
            }
        }
        _ => {}
    }
    (result, bounds)
}

fn peek_value<'a>(state: &'a State, expr: &Expr) -> Option<&'a Value> {
    match &expr.kind {
        ExprKind::Local(id) => match &state.roots[local_root(state, *id)?].contents {
            Contents::Live(value) => Some(value),
            _ => None,
        },
        ExprKind::Inner(option) => match peek_value(state, option)? {
            Value::Some(value) => Some(value),
            _ => None,
        },
        _ => None,
    }
}

fn peek_value_mut<'a>(state: &'a mut State, expr: &Expr) -> Option<&'a mut Value> {
    match &expr.kind {
        ExprKind::Local(id) => {
            let root = local_root(state, *id)?;
            match &mut state.roots[root].contents {
                Contents::Live(value) => Some(value),
                _ => None,
            }
        }
        ExprKind::Inner(option) => match peek_value_mut(state, option)? {
            Value::Some(value) => Some(value),
            _ => None,
        },
        _ => None,
    }
}

fn observed_root(state: &State, expr: &Expr) -> Option<usize> {
    match &expr.kind {
        ExprKind::Local(id) => local_root(state, *id),
        ExprKind::Inner(value) | ExprKind::Len(value) => observed_root(state, value),
        ExprKind::Deref(pointer) => match peek_value(state, pointer)? {
            Value::Pointer(pointer) => Some(pointer.place.root),
            Value::Owned(root) => Some(*root),
            _ => None,
        },
        ExprKind::Index(array, _) => match peek_value(state, array) {
            Some(Value::Pointer(pointer)) => Some(pointer.place.root),
            Some(Value::Owned(root)) => Some(*root),
            _ => observed_root(state, array),
        },
        _ => None,
    }
}

fn write_history(state: &State, expr: &Expr, message: &str) -> Option<Related> {
    Some(Related {
        span: state.roots[observed_root(state, expr)?].last_write?,
        message: message.into(),
    })
}

fn peek_bool(state: &State, expr: &Expr) -> Option<bool> {
    match &expr.kind {
        ExprKind::Bool(value) => Some(*value),
        ExprKind::Not(inner) => peek_bool(state, inner).map(|value| !value),
        ExprKind::Binary(op @ (BinOp::Eq | BinOp::Ne), left, right)
            if matches!(left.kind, ExprKind::None) || matches!(right.kind, ExprKind::None) =>
        {
            let option = if matches!(left.kind, ExprKind::None) {
                right
            } else {
                left
            };
            let absent = match &option.kind {
                ExprKind::None => true,
                ExprKind::Some(_) => false,
                _ => match peek_value(state, option)? {
                    Value::None => true,
                    Value::Some(_) => false,
                    _ => return None,
                },
            };
            Some(absent == (*op == BinOp::Eq))
        }
        ExprKind::Binary(op, left, right) if matches!(left.ty, Type::Int(_)) => compare_numbers(
            state,
            *op,
            &peek_number(state, left)?,
            &peek_number(state, right)?,
        )?,
        _ => match peek_value(state, expr)? {
            Value::Bool(value) => *value,
            _ => None,
        },
    }
}

fn peek_number(state: &State, expr: &Expr) -> Option<Number> {
    let number = match (&expr.kind, &expr.ty) {
        (ExprKind::Int(value), Type::Int(int)) if *value <= limits(int).1 as u128 => {
            Number::exact(*value as i128)
        }
        (ExprKind::Neg(value), Type::Int(int)) => {
            let ExprKind::Int(value) = value.kind else {
                return None;
            };
            let value = i128::try_from(value).ok()?.checked_neg()?;
            if value < limits(int).0 {
                return None;
            }
            Number::exact(value)
        }
        (ExprKind::Local(_) | ExprKind::Inner(_), Type::Int(_)) => {
            let Value::Int(number) = peek_value(state, expr)? else {
                return None;
            };
            number.clone()
        }
        (ExprKind::Len(array), _) => {
            let ExprKind::Local(id) = array.kind else {
                return None;
            };
            let root = local_root(state, id)?;
            let Contents::Live(mut_ref) = &state.roots[root].contents else {
                return None;
            };
            let mut value = mut_ref;
            if let Value::Pointer(pointer) = value {
                value = peek_place(state, &pointer.place)?;
            }
            if let Value::Owned(root) = value {
                let Contents::Live(inner) = &state.roots[*root].contents else {
                    return None;
                };
                value = inner;
            }
            match value {
                Value::Array(elements) => Number::exact(elements.len() as i128),
                Value::AbstractArray(number) => number.clone(),
                _ => return None,
            }
        }
        _ => return None,
    };
    let Value::Int(number) = state.with_range(Value::Int(number)) else {
        unreachable!()
    };
    Some(number)
}

fn assume_order(state: &mut State, op: BinOp, left: &Number, right: &Number, truth: bool) -> bool {
    let op = if truth {
        op
    } else {
        match op {
            BinOp::Eq => BinOp::Ne,
            BinOp::Ne => BinOp::Eq,
            BinOp::Lt => BinOp::Ge,
            BinOp::Le => BinOp::Gt,
            BinOp::Gt => BinOp::Le,
            BinOp::Ge => BinOp::Lt,
            _ => return true,
        }
    };
    match op {
        BinOp::Lt => assume_less(state, left, right, 1),
        BinOp::Le => assume_less(state, left, right, 0),
        BinOp::Gt => assume_less(state, right, left, 1),
        BinOp::Ge => assume_less(state, right, left, 0),
        BinOp::Eq => {
            let min = left.min.max(right.min);
            let max = left.max.min(right.max);
            state.narrow(left, min, max) && state.narrow(right, min, max)
        }
        BinOp::Ne => {
            if let Some(value) = right.singleton() {
                if left.min == value {
                    return state.narrow(left, value + 1, left.max);
                }
                if left.max == value {
                    return state.narrow(left, left.min, value - 1);
                }
            }
            if let Some(value) = left.singleton() {
                if right.min == value {
                    return state.narrow(right, value + 1, right.max);
                }
                if right.max == value {
                    return state.narrow(right, right.min, value - 1);
                }
            }
            true
        }
        _ => true,
    }
}

fn assume_less(state: &mut State, left: &Number, right: &Number, strict: i128) -> bool {
    if !state.narrow(left, left.min, right.max - strict)
        || !state.narrow(right, left.min + strict, right.max)
    {
        return false;
    }
    if let (Some(left), Some(right)) = (&left.symbol, &right.symbol) {
        let bound = Relation {
            left: left.clone(),
            right: right.clone(),
            strict: strict == 1,
        };
        if !state.upper_bounds.contains(&bound) {
            state.upper_bounds.push(bound);
        }
    }
    true
}

fn expression_has_no_calls(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Call(_, _) => false,
        ExprKind::Quantified {
            start,
            end,
            predicate,
            ..
        } => {
            expression_has_no_calls(start)
                && expression_has_no_calls(end)
                && expression_has_no_calls(predicate)
        }
        ExprKind::Local(_)
        | ExprKind::Int(_)
        | ExprKind::Bool(_)
        | ExprKind::Char(_)
        | ExprKind::Text(_)
        | ExprKind::None
        | ExprKind::Unit => true,
        ExprKind::Comptime(inner)
        | ExprKind::Some(inner)
        | ExprKind::Alloc(inner)
        | ExprKind::Deref(inner)
        | ExprKind::Neg(inner)
        | ExprKind::Not(inner)
        | ExprKind::Len(inner)
        | ExprKind::Inner(inner)
        | ExprKind::Slice(inner)
        | ExprKind::Borrow { place: inner, .. } => expression_has_no_calls(inner),
        ExprKind::Binary(_, left, right)
        | ExprKind::Index(left, right)
        | ExprKind::Push(left, right) => {
            expression_has_no_calls(left) && expression_has_no_calls(right)
        }
        ExprKind::Array(items) | ExprKind::HeapArray(items) => {
            items.iter().all(expression_has_no_calls)
        }
        ExprKind::Error | ExprKind::ComptimeBlock(_) => false,
    }
}

impl Checker<'_> {
    fn push(
        &mut self,
        state: &mut State,
        array: &Expr,
        element: &Expr,
        span: Span,
    ) -> Checked<Value> {
        let ExprKind::Local(id) = array.kind else {
            self.unsupported(
                state,
                array.span,
                "Heap array growth currently requires a named mutable local owner.",
            );
            return Err(());
        };
        let binding = self.local_place(state, id, array.span)?;
        let Value::Owned(root) = self.inspect_place(state, &binding, &array.ty, array.span)? else {
            unreachable!();
        };
        let element = self.eval(state, element)?;
        let backing = Place {
            root,
            selectors: Vec::new(),
        };
        self.live_storage(state, &backing, array.span, None)?;
        self.live_storage(state, &binding, array.span, None)?;
        let old = std::mem::replace(
            &mut state.roots[root].contents,
            Contents::Invalid(span, "Array backing storage relocated here"),
        );
        let Contents::Live(Value::Array(mut values)) = old else {
            unreachable!();
        };
        values.push(element);
        let new_root = state.heap(span, Value::Array(values));
        state.roots[binding.root].contents = Contents::Live(Value::Owned(new_root));
        state.roots[binding.root].last_write = Some(span);
        self.allocation(state, span);
        Ok(Value::Unit)
    }
}

fn scalar_expression(value: Value, ty: &Type, span: Span) -> Option<Expr> {
    let kind = match value {
        Value::Int(number) => {
            let value = number.singleton()?;
            if value < 0 {
                ExprKind::Neg(Box::new(Expr {
                    kind: ExprKind::Int(value.unsigned_abs()),
                    ty: ty.clone(),
                    span,
                }))
            } else {
                ExprKind::Int(value as u128)
            }
        }
        Value::Char(Some(value)) => ExprKind::Char(value),
        Value::Bool(Some(value)) => ExprKind::Bool(value),
        Value::None => ExprKind::None,
        Value::Unit => ExprKind::Unit,
        Value::Some(value) => {
            let Type::Option(inner) = ty else { return None };
            ExprKind::Some(Box::new(scalar_expression(*value, inner, span)?))
        }
        _ => return None,
    };
    Some(Expr {
        kind,
        ty: ty.clone(),
        span,
    })
}

#[cfg(test)]
mod tests {
    use crate::{Check, Session, Settings};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn check(source: &str, assume_allocation_success: bool) -> Check {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "hue-verify-{}-{}.hue",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, source).unwrap();
        let result = Session::default().check(
            &path,
            Settings {
                assume_allocation_success,
            },
        );
        std::fs::remove_file(path).unwrap();
        result
    }

    #[test]
    fn mutable_aliases_follow_the_same_owned_integer() {
        let source = "
            [#ensures: { result == 15 }]
            fn calculate() -> i32
            {
                let mut numbers = @[1, 2, 3];
                let a = &mut numbers[0];
                let b = &mut numbers[0];
                let copy = b;
                *a = 10;
                *copy += 5;
                return *b;
            }
        ";
        let accepted = check(source, true);
        assert!(
            accepted.diagnostics.is_empty(),
            "{:#?}",
            accepted.diagnostics
        );
        let strict = check(source, false);
        assert_eq!(strict.diagnostics[0].code, "HUE-M010");
        assert_eq!(strict.diagnostics[0].status.as_deref(), Some("UNPROVEN"));
    }

    #[test]
    fn validates_all_pointer_arguments_after_later_arguments_relocate_storage() {
        let source = "
            fn read(items: &[i32], unused: ()) { items.len(); }
            fn caller() {
                let mut a = @[1];
                let s: &[i32] = &a;
                read(s, a.push(2));
            }
        ";
        let result = check(source, true);
        assert_eq!(result.diagnostics.len(), 1, "{:#?}", result.diagnostics);
        let diagnostic = &result.diagnostics[0];
        assert_eq!(diagnostic.code, "HUE-M003");
        assert_eq!(diagnostic.status.as_deref(), Some("VIOLATION"));
        assert!(
            diagnostic
                .related
                .iter()
                .any(|item| item.message.contains("relocated"))
        );
        assert!(
            diagnostic
                .related
                .iter()
                .any(|item| item.message.contains("Pointer created"))
        );
    }

    #[test]
    fn guards_and_caller_requires_prove_bounds() {
        let source = "
            [#requires: { i < items.len() }]
            fn get(items: &[i32], i: usize) -> i32
            { items[i] }

            fn find(items: &[i32], i: usize) -> Option<i32> {
                if i < items.len() { return get(items, i); }
                None
            }

            fn choose(b: bool) -> usize {
                if b { return 0; }
                1
            }

            fn local_range(items: &[i32], choice: bool) -> Option<i32> {
                let i = choose(choice);
                if i < items.len() { return items[i]; }
                None
            }

            fn value(o: Option<i32>) -> i32 {
                if o != None { return o.inner(); }
                o ?? 0
            }
        ";
        let result = check(source, false);
        assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    }

    #[test]
    fn continues_after_a_condition_mutates_its_earlier_operand() {
        let result = check(
            "
            fn yes(value: ()) -> bool { true }
            fn mutating_branch() -> i32 {
                let mut values: @[i32] = @[];
                let fixed = [7];
                if values.len() == 0 && yes(values.push(1)) {
                    return fixed[2];
                }
                0
            }
            ",
            true,
        );
        assert!(
            result
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "HUE-M001"),
            "{:#?}",
            result.diagnostics
        );
    }

    #[test]
    fn composes_verified_option_payload_and_length_minus_one_bounds() {
        let result = check(
            "
            [#requires: { i < items.len() }]
            fn get(items: &[i32], i: usize) -> i32 { items[i] }

            [#ensures: { result == None || result.inner() < items.len() }]
            fn first_index(items: &[i32]) -> Option<usize> {
                if items.len() > 0 { return 0; }
                None
            }

            fn read_first(items: &[i32]) -> Option<i32> {
                let index = first_index(items);
                if index != None { return items[index.inner()]; }
                None
            }

            [#requires: { items.len() > 0 }]
            [#ensures: { result < items.len() }]
            fn last_index(items: &[i32]) -> usize { items.len() - 1 }

            fn last(items: &[i32]) -> Option<i32> {
                if items.len() > 0 {
                    let i = last_index(items);
                    return get(items, i);
                }
                None
            }

            [#ensures: { result == None || result.inner() == 0 }]
            [#ensures: { result != None }]
            fn exactly_one() -> Option<usize> { 0 }

            fn explicit_exact() -> i32 {
                let items = [7];
                let index = exactly_one();
                items[index.inner()]
            }

            [#ensures: { result == None || result.inner() }]
            fn optional_bool(flag: bool) -> Option<bool> {
                if flag { return true; }
                None
            }

            fn consume_bool(flag: bool) {
                let option = optional_bool(flag);
                if option != None {
                    [#assert: { option.inner() }]
                };
            }
            ",
            false,
        );
        assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    }

    #[test]
    fn a_rebound_slice_does_not_inherit_an_option_payload_bound() {
        let result = check(
            "
            [#ensures: { result == None || result.inner() < items.len() }]
            fn first_index(items: &[i32]) -> Option<usize> {
                if items.len() > 0 { return 0; }
                None
            }

            fn wrong(mut a: &[i32], b: &[i32]) -> Option<i32> {
                let index = first_index(a);
                let alias = &mut a;
                *alias = b;
                if index != None { return a[index.inner()]; }
                None
            }
            ",
            false,
        );
        let diagnostic = result
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == "HUE-M001")
            .unwrap();
        let source = &result.sources.files[0].text;
        assert!(
            diagnostic.related.iter().any(|related| {
                source[related.span.start..related.span.end].contains("*alias = b")
            }),
            "{diagnostic:#?}"
        );
    }

    #[test]
    fn an_aliased_option_write_explains_why_presence_is_lost() {
        let result = check(
            "
            fn wrong() -> i32 {
                let mut option: Option<i32> = 4;
                let alias = &mut option;
                if option != None {
                    *alias = None;
                    return option.inner();
                }
                0
            }
            ",
            false,
        );
        let diagnostic = result
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == "HUE-M006")
            .unwrap();
        let source = &result.sources.files[0].text;
        assert!(
            diagnostic.related.iter().any(|related| {
                source[related.span.start..related.span.end].contains("*alias = None")
            }),
            "{diagnostic:#?}"
        );
    }

    #[test]
    fn bounds_repairs_respect_the_index_type() {
        let result = check(
            "
            fn fixed(i: i32) -> i32 {
                let items = [1, 2, 3];
                items[i]
            }

            fn negative() -> i32 {
                let items = [1];
                items[-1]
            }

            fn slice(items: &[i32], i: i32) -> i32 { items[i] }
            ",
            false,
        );
        let problems: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "HUE-M001")
            .collect();
        assert_eq!(problems.len(), 3, "{:#?}", result.diagnostics);
        assert!(
            problems[0]
                .help
                .iter()
                .any(|help| help.contains("if 0 <= i && i < 3"))
        );
        assert!(
            problems[1]
                .help
                .iter()
                .any(|help| help.contains("Choose a nonnegative"))
        );
        assert!(problems[2].help[0].contains("Use usize"));
    }

    #[test]
    fn waives_unknown_scalar_bounds_and_keeps_concrete_violations() {
        let source = "
            fn unknown(a: &[i32], i: usize) -> i32 { unsafe { a[i] } }
            fn invalid() -> i32 {
                let a = [7];
                unsafe { a[2] }
            }
        ";
        let result = check(source, false);
        assert_eq!(result.reports[0].waived.len(), 1);
        let waived = &result.reports[0].waived[0];
        assert_eq!(waived.code, "HUE-M001");
        assert_eq!(waived.status.as_deref(), Some("UNPROVEN"));
        assert_eq!(waived.help.len(), 2);
        assert!(result.reports[1].waived.is_empty());
        assert_eq!(result.diagnostics.len(), 1, "{:#?}", result.diagnostics);
        assert_eq!(result.diagnostics[0].status.as_deref(), Some("VIOLATION"));
    }

    #[test]
    fn known_arithmetic_failure_after_an_unsafe_read_is_reported() {
        let source = "
            fn f(a: &[i32], i: usize) -> i32 {
                unsafe {
                    let _unused = a[i];
                    1 / 0
                }
            }
        ";
        let result = check(source, false);
        assert_eq!(result.reports[0].waived.len(), 1);
        assert_eq!(result.diagnostics.len(), 1, "{:#?}", result.diagnostics);
        assert_eq!(result.diagnostics[0].code, "HUE-M007");
        assert_eq!(result.diagnostics[0].status.as_deref(), Some("VIOLATION"));
    }

    #[test]
    fn unsafe_cannot_waive_guard_proved_out_of_bounds() {
        let source = "
            fn f(a: &[i32], i: usize) -> Option<i32> {
                if i >= a.len() { return unsafe { a[i] }; }
                None
            }
        ";
        let result = check(source, false);
        assert_eq!(result.diagnostics.len(), 1, "{:#?}", result.diagnostics);
        assert_eq!(result.diagnostics[0].code, "HUE-M001");
        assert!(result.reports[0].waived.is_empty());
    }

    #[test]
    fn records_one_reached_call_across_paths_and_skips_lazy_calls() {
        let source = "
            fn leaf() -> bool { true }

            fn f(flag: bool) -> bool {
                if flag { false && leaf(); }
                true && leaf()
            }
        ";
        let result = check(source, false);
        assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
        let calls = &result.reports[1].reached_calls;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].callee, 0);
        assert_eq!(calls[0].span.start, source.rfind("leaf()").unwrap());
        assert_eq!(&source[calls[0].span.start..calls[0].span.end], "leaf()");
    }

    #[test]
    fn trusted_postconditions_supply_caller_bounds_boolean_and_option_facts() {
        let checked = check(
            "
            [#requires: { i < a.len() }]
            [#ensures: { result < a.len() }]
            fn bounded(a: &[i32], i: usize) -> usize
            { i }
            [#ensures: { result == true }] fn yes() -> bool { true }
            [#ensures: { result != None }] fn present() -> Option<i32> { 7 }

            [#requires: { i < a.len() }]
            fn caller(a: &[i32], i: usize) -> i32
            {
                let j = bounded(a, i);
                let ok = yes();
                [#assert: { ok }]
                present().inner();
                a[j]
            }

            [#requires: { i < a.len() }]
            fn changed(mut a: &[i32], b: &[i32], i: usize) -> i32
            {
                let j = bounded(a, i);
                a = b;
                a[j]
            }
            ",
            false,
        );
        let signatures: Vec<_> = checked
            .functions
            .iter()
            .map(|function| function.signature.clone())
            .collect();
        let caller = &checked.functions[3];
        let trusted = [true, true, true, false, false];
        let report = super::verify_with_callees(caller, &signatures, false, &trusted);
        assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
        assert!(report.waived.is_empty());
        assert_eq!(
            super::verify(caller, &signatures).diagnostics[0].code,
            "HUE-M009"
        );

        let changed = &checked.functions[4];
        let report = super::verify_with_callees(changed, &signatures, false, &trusted);
        assert_eq!(report.diagnostics[0].code, "HUE-M001");
    }

    #[test]
    fn a_waived_precondition_cannot_supply_a_postcondition() {
        let checked = check(
            "
            [#requires: { i < 3 }] [#ensures: { result < 3 }] fn bounded(i: usize) -> usize { i }
            fn caller(i: usize) -> i32 {
                let items = [7, 8, 9];
                let j = unsafe { bounded(i) };
                items[j]
            }
            ",
            false,
        );
        let signatures: Vec<_> = checked
            .functions
            .iter()
            .map(|function| function.signature.clone())
            .collect();
        let caller = &checked.functions[1];
        let report = super::verify_with_callees(caller, &signatures, false, &[true, false]);
        assert_eq!(report.waived[0].code, "HUE-M009");
        assert_eq!(report.diagnostics[0].code, "HUE-M001");
    }

    #[test]
    fn assertions_need_a_proof_inside_unsafe_functions() {
        let result = check("unsafe fn f(flag: bool) { [#assert: { flag }] }", false);
        assert_eq!(result.diagnostics.len(), 1, "{:#?}", result.diagnostics);
        let error = &result.diagnostics[0];
        assert_eq!(error.code, "HUE-M009");
        assert_eq!(error.status.as_deref(), Some("UNPROVEN"));
        assert_eq!(error.message, "Compile-time assertion cannot be proven");
        assert!(result.reports[0].waived.is_empty());
    }
}
