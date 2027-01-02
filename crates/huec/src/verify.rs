use crate::diag::{Diagnostic, Related, Span};
use crate::ffi::{ForeignSignature, ForeignTrust};
use crate::inference::{self, RequirementGap, ReturnFacts, ScalarFacts};
use crate::ir::{
    Expr, ExprKind, Function, Instr, InstrKind, Int, MemoryPredicate, PermissionFrame,
    ReadFootprint, SharedOp, Signature, Terminator, Type, WriteFootprint,
};
use crate::syntax::{AllocationEffect, AssignOp, BinOp};
use std::{
    collections::{BTreeSet, VecDeque},
    sync::Arc,
};

pub(crate) mod arithmetic_ranges;
mod branches;
mod ctfe;
mod data_stack;
mod element_copies;
mod existential;
mod frames;
mod ghost;
mod growth;
mod hash_map;
mod identity;
mod induction;
mod inline_prefix;
mod invariants;
mod lookup;
mod memory_predicates;
mod option_writes;
mod owned_string;
mod permissions;
mod prefix;
mod quantified;
mod slice_writes;
mod statics;
mod text;
mod trait_owner;
mod variant_facts;

use permissions::ResourcePermission;

pub use arithmetic_ranges::ArithmeticRangeFact;
pub use branches::ProvenBranch;
pub(crate) use ctfe::{StageCache, fold_staged};

const MAX_BLOCK_STATES: usize = 256;
const MAX_FUNCTION_STATES: usize = 4096;
const MAX_ARITHMETIC_TERMS: usize = 16;

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub diagnostics: Vec<Diagnostic>,
    pub allocation_assumptions: Vec<Span>,
    pub local_trust: Vec<Span>,
    pub unchecked_bounds: Vec<Span>,
    pub allocation_origin: Option<Span>,
    pub reached_allocating_call: bool,
    pub assumes_foreign_contracts: bool,
    pub trusted_c: Vec<Span>,
    pub reached_resize: bool,
    pub reached_deallocation: bool,
    pub proven: usize,
    pub proven_sites: Vec<Proven>,
    pub states: usize,
    pub reached_calls: Vec<ReachedCall>,
    /// Exact local ownership-call diagnostic provenance; only rejected
    /// reports contain this information, so it is never portable proof data.
    pub(crate) unverified_owner_calls: Vec<ReachedCall>,
    pub proven_branches: Vec<ProvenBranch>,
    pub(crate) arithmetic_ranges: Vec<arithmetic_ranges::ArithmeticRangeFact>,
    pub write_footprint: WriteFootprint,
    pub read_footprint: ReadFootprint,
    pub(crate) static_effects: crate::ir::StaticEffects,
    pub(crate) return_facts: Option<ReturnFacts>,
    pub(crate) text_return: Option<crate::ir::TextReturn>,
    pub(crate) slice_return: Option<crate::ir::SliceReturn>,
    pub(crate) requirement_gaps: Vec<RequirementGap>,
    pub(crate) inference_blocked: bool,
}

impl Report {
    /// Operand bounds observed by verification at original runtime arithmetic
    /// sites. Only *independently verified* function summaries can authorize
    /// native optimizations from this evidence.
    pub fn arithmetic_ranges(&self) -> &[ArithmeticRangeFact] {
        &self.arithmetic_ranges
    }

    pub fn static_reads(&self) -> impl Iterator<Item = &str> {
        self.static_effects
            .reads
            .iter()
            .map(|item| item.name.as_str())
    }

    pub fn static_writes(&self) -> impl Iterator<Item = &str> {
        self.static_effects
            .writes
            .iter()
            .map(|item| item.name.as_str())
    }

    pub fn unknown_static_effects(&self) -> bool {
        self.static_effects.unknown
    }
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
        let (min, max) = int.limits();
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Int(Number),
    Bool(Option<bool>),
    Char(Option<char>),
    // A generic Copy value with an optional verifier-only identity.
    OpaqueCopy(Option<usize>),
    RawPointer(Option<Pointer>),
    ForeignHandle(usize),
    ForeignFloat(Option<u64>),
    Text(Option<usize>),
    Unit,
    Function(usize),
    None,
    Some(Box<Value>),
    Maybe(Option<Box<PresentPayload>>),
    Array(Vec<Value>),
    Record(Vec<Value>),
    AbstractArray(Number),
    Slots(Option<Arc<Vec<Slot>>>),
    SlotKey(Option<SlotKey>),
    Owned(usize),
    Shared(usize),
    Watch(usize),
    Pointer(Pointer),
    TraitRef(existential::TraitOrigins),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SlotKey {
    index: usize,
    generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Slot {
    // None retires a slot after its final generation is consumed.
    generation: Option<u64>,
    value: Option<Value>,
}

impl Slot {
    fn matches(&self, key: SlotKey) -> bool {
        self.generation == Some(key.generation) && self.value.is_some()
    }

    fn take(&mut self) -> Option<Value> {
        let value = self.value.take()?;
        self.generation = self
            .generation
            .and_then(|generation| generation.checked_add(1));
        Some(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PresentPayload {
    value: Value,
    bounds: Vec<Relation>,
    absent_bounds: Vec<Relation>,
    // An equality over evaluated arguments, valid only on Some.
    present_key: Option<Box<ArithmeticKey>>,
    outcome_token: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Pointer {
    // Proof-only token of the value occupying this place at borrow time.
    instance: Option<usize>,
    place: Place,
    mutable: bool,
    created: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    root: usize,
    selectors: Vec<Selector>,
    window: Option<Box<SliceWindow>>,
}

/// The backing coordinates possible when a projection is formed. Bounds are
/// snapshots, so changing the source index does not retarget an existing pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Selector {
    first: usize,
    last: usize,
    // Kept in the selector vector rather than enlarging every Value/Pointer.
    tag: Option<usize>,
}

// Distinguish a built-in Some payload from ordinary enum variant ordinals.
// The projection is valid only while the same option storage is live and Some.
const OPTION_PAYLOAD_TAG: usize = usize::MAX;

impl Selector {
    const UNKNOWN: Self = Self {
        first: 0,
        last: usize::MAX,
        tag: None,
    };

    fn at(index: usize) -> Self {
        Self {
            first: index,
            last: index,
            tag: None,
        }
    }

    fn from_number(number: &Number) -> Self {
        let Ok(first) = usize::try_from(number.min) else {
            return Self::UNKNOWN;
        };
        let Ok(last) = usize::try_from(number.max) else {
            return Self::UNKNOWN;
        };
        if first <= last {
            Self { first, last, tag: None }
        } else {
            Self::UNKNOWN
        }
    }

    fn exact(self) -> Option<usize> {
        (self.first == self.last).then_some(self.first)
    }

    fn within(self, len: usize) -> std::ops::Range<usize> {
        self.first.min(len)..self.last.saturating_add(1).min(len)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SliceWindow {
    start: Number,
    len: Number,
}

impl Place {
    fn root(root: usize) -> Self {
        Self {
            root,
            selectors: Vec::new(),
            window: None,
        }
    }

    fn variant_guard(&self) -> Option<usize> { self.selectors.iter().find_map(|s| s.tag) }
    fn variant_is_live(&self, state: &State) -> bool {
        let Some(last_guard) = self.selectors.iter().rposition(|s| s.tag.is_some()) else { return true; };
        let Contents::Live(root) = &state.roots[self.root].contents else { return false; };
        let mut value = root;
        // Check each guarded projection at the actual containing value.
        // Ordinary enum guards still only originate at root-union borrows.
        for (depth, selector) in self.selectors.iter().enumerate() {
            if selector.tag == Some(OPTION_PAYLOAD_TAG) {
                let Value::Some(payload) = value else { return false; };
                if depth == last_guard { return true; }
                value = payload;
                continue;
            }
            if let Some(tag) = selector.tag {
                let Value::Record(fields) = value else { return false; };
                let Some(Value::Int(current)) = fields.first() else { return false; };
                if state.narrowed(current).singleton() != Some(tag as i128) { return false; }
                if depth == last_guard { return true; }
            }
            let Some(index) = selector.exact() else { return false; };
            let (Value::Record(fields) | Value::Array(fields)) = value else { return false; };
            let Some(next) = fields.get(index) else { return false; };
            value = next;
        }
        true
    }

    fn array_len(&self, state: &State) -> Option<Number> {
        let backing = peek_place(state, self)?;
        self.extent(state, backing)
    }

    fn extent(&self, state: &State, backing: &Value) -> Option<Number> {
        match (&self.window, backing) {
            (Some(window), Value::Array(_) | Value::AbstractArray(_)) => {
                Some(state.narrowed(&window.len).clone())
            }
            (None, Value::Array(items)) => Some(Number::exact(items.len() as i128)),
            (None, Value::AbstractArray(len)) => Some(state.narrowed(len).clone()),
            _ => None,
        }
    }
}

// Mathematical coordinates. All operands arise from already checked bounds.
fn add_offsets(left: &Number, right: &Number) -> Number {
    if left.singleton() == Some(0) {
        return right.clone();
    }
    if right.singleton() == Some(0) {
        return left.clone();
    }
    Number {
        min: left.min + right.min,
        max: left.max + right.max,
        symbol: None,
    }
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
    initialization: prefix::Initialization,
    heap: bool,
    // Capacity plus one keeps the empty growable owner distinct from inline storage.
    growable_capacity: Option<std::num::NonZeroUsize>,
    may_alias_external: bool,
    entry_parameter: Option<std::num::NonZeroUsize>,
    // Unique by-value graph origin, for effects only; never a borrowed-return source.
    owned_parameter: Option<usize>,
    last_write: Option<Span>,
    text_backing: Option<Box<[Place]>>,
    text_origin_only: bool,
    text_entry: bool,
    may_be_literal: bool,
    stable_reads: bool,
    track_elements: bool,
    shared: Option<Box<SharedCounts>>,
    handle: Option<Box<ForeignHandle>>,
}

impl Storage {
    fn capacity(&self) -> Option<usize> {
        self.growable_capacity.map(|capacity| capacity.get() - 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandleStatus {
    MaybeNull,
    Null,
    Live,
    Released(Span),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ForeignHandle {
    closer: usize,
    loan: bool,
    // A verified ordinary wrapper borrows an existing caller-owned handle.
    borrowed: bool,
    status: HandleStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SharedCounts {
    strong: u64,
    watchers: u64,
}

impl SharedCounts {
    fn count(&mut self, strong: bool) -> &mut u64 {
        if strong {
            &mut self.strong
        } else {
            &mut self.watchers
        }
    }

    fn acquire(&mut self, strong: bool) -> Option<()> {
        let count = self.count(strong);
        *count = count.checked_add(1)?;
        Some(())
    }

    fn release(&mut self, strong: bool) -> Option<()> {
        let count = self.count(strong);
        *count = count.checked_sub(1)?;
        Some(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Relation {
    left: Symbol,
    right: Symbol,
    strict: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ReadPosition {
    Exact(i128),
    Symbol(Symbol),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReadIndex {
    column: Option<(usize, usize)>,
    position: ReadPosition,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SliceRead {
    array: usize,
    index: ReadIndex,
    value: usize,
    // A conditional postcondition waits for this exact returned Option.
    // Keep the sample with ordinary reads so every write can invalidate it.
    pending_outcome: Option<Box<lookup::Guard>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    locals: Vec<Option<usize>>,
    statics: statics::StaticState,
    old_parameters: Vec<ghost::OldSnapshot>,
    proof_locals: Vec<(usize, usize)>,
    roots: Vec<Storage>,
    native_loan_active: bool,
    disjoint_entry_views: Vec<(usize, usize)>,
    write_alias: Option<Box<identity::Pair>>,
    wrote_parameter: bool,
    instances: Vec<(usize, Place)>,
    upper_bounds: Vec<Relation>,
    distinct: Vec<(Symbol, Symbol)>,
    ranges: Vec<(Symbol, Number)>,
    variant_facts: variant_facts::VariantFacts,
    // Sparse (owner root, discriminant snapshot, tag) provenance. Ordinary
    // checks have no entries. Only boundary materialization supplies it;
    // constructed allocations never acquire an inactive-alternative claim.
    enum_boundary_origins: Vec<(usize,usize,usize)>,
    // Sparse checked nominal root authority, never serialized. A matching
    // physical layout or a legal tag alone cannot authorize pointer retyping.
    subset_ref_roots: Option<Box<Vec<(usize,Type)>>>,
    feasible: bool,
    reads: Vec<SliceRead>,
    // Immutable coordinates for pre-state copies, separate from current reads.
    entry_reads: Vec<SliceRead>,
    arithmetic_guard: Option<Box<ArithmeticGuard>>,
    arithmetic_terms: Option<Vec<ArithmeticTerm>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ArithmeticOperand {
    Constant(i128),
    Value(Symbol),
}

impl ArithmeticOperand {
    fn known(number: &Number) -> Option<Self> {
        match &number.symbol {
            Some(symbol) => Some(Self::Value(symbol.clone())),
            None => number.singleton().map(Self::Constant),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ArithmeticKey {
    op: BinOp,
    ty: Int,
    left: ArithmeticOperand,
    right: ArithmeticOperand,
}

impl ArithmeticKey {
    fn guard_survives_compaction(&self) -> bool {
        matches!(self.op, BinOp::Add | BinOp::Sub)
            || self.op == BinOp::Div && !self.ty.signed
                && (matches!(self.right, ArithmeticOperand::Constant(n) if n > 0)
                    || matches!(self.left, ArithmeticOperand::Constant(n) if n >= 0))
    }

    fn from_numbers(op: BinOp, ty: Int, left: &Number, right: &Number) -> Option<Self> {
        Some(Self {
            op,
            ty,
            left: ArithmeticOperand::known(left)?,
            right: ArithmeticOperand::known(right)?,
        })
    }

    // Compare already evaluated operands. Never reorder evaluation, change
    // the integer type, or move parentheses across an overflow check.
    fn same_expression(&self, other: &Self) -> bool {
        self == other
            || self.op == BinOp::Add
                && other.op == BinOp::Add
                && self.ty == other.ty
                && self.left == other.right
                && self.right == other.left
    }

    fn remap_operands(&mut self, remap: &[Option<usize>]) -> bool {
        [&mut self.left, &mut self.right]
            .into_iter()
            .all(|operand| match operand {
                ArithmeticOperand::Constant(_) => true,
                ArithmeticOperand::Value(symbol) => remap_symbol(symbol, remap),
            })
    }

    fn base_and_offset(&self) -> Option<(&Symbol, i128)> {
        use ArithmeticOperand::{Constant, Value};
        match (&self.left, &self.right) {
            (Value(base), Constant(n)) | (Constant(n), Value(base))
                if self.op == BinOp::Add && *n > 0 =>
            {
                Some((base, *n))
            }
            (Value(base), Constant(n)) if self.op == BinOp::Sub && *n > 0 => Some((base, -*n)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ArithmeticTerm {
    key: ArithmeticKey,
    result: Symbol,
}

struct SumBound {
    limit: Number,
    strict: bool,
}

enum ResultOrigin {
    PureHue,
    DeclaredC,
}

struct ResultTerm {
    key: ArithmeticKey,
    relation: ResultTermKind,
}

enum CallFacts {
    Result(Option<ResultTerm>),
    AfterWrite,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ArithmeticGuard {
    op: BinOp,
    left: Number,
    right: Number,
}

impl ArithmeticGuard {
    fn matches(&self, op: BinOp, left: &Number, right: &Number) -> bool {
        let same = |a: &Number, b: &Number| {
            a.symbol.is_some() && a.symbol == b.symbol
                || a.singleton().is_some() && a.singleton() == b.singleton()
        };
        self.op == op && same(&self.left, left) && same(&self.right, right)
    }
}

impl State {
    fn new(local_count: usize) -> Self {
        Self {
            locals: vec![None; local_count],
            statics: statics::StaticState::default(),
            old_parameters: Vec::new(),
            proof_locals: Vec::new(),
            roots: Vec::new(),
            native_loan_active: false,
            disjoint_entry_views: Vec::new(),
            write_alias: None,
            wrote_parameter: false,
            instances: Vec::new(),
            upper_bounds: Vec::new(),
            distinct: Vec::new(),
            ranges: Vec::new(),
            variant_facts: variant_facts::VariantFacts::default(),
            enum_boundary_origins: Vec::new(),
            subset_ref_roots: None,
            feasible: true,
            reads: Vec::new(),
            entry_reads: Vec::new(),
            arithmetic_guard: None,
            arithmetic_terms: None,
        }
    }

    fn active_native_loan(&self) -> Option<&ForeignHandle> {
        if !self.native_loan_active { return None; }
        self.roots.iter().filter_map(|root| root.handle.as_deref()).find(|h| h.loan && matches!(h.status, HandleStatus::Live | HandleStatus::MaybeNull))
    }

    fn allocate(&mut self, created: Span, contents: Contents) -> usize {
        let id = self.roots.len();
        self.roots.push(Storage {
            created,
            contents,
            initialization: prefix::Initialization::Ordinary,
            heap: false,
            growable_capacity: None,
            may_alias_external: false,
            entry_parameter: None,
            owned_parameter: None,
            last_write: None,
            text_backing: None,
            text_origin_only: false,
            text_entry: false,
            may_be_literal: false,
            stable_reads: false,
            track_elements: false,
            shared: None,
            handle: None,
        });
        id
    }

    fn enum_boundary_origin(&self,root:usize)->Option<(usize,usize)>{
        self.enum_boundary_origins.iter().find_map(|&(owner,snapshot,tag)|(owner==root).then_some((snapshot,tag)))
    }

    fn heap(&mut self, span: Span, value: Value) -> usize {
        let root = self.allocate(span, Contents::Live(value));
        self.roots[root].heap = true;
        root
    }

    fn heap_array(&mut self, span: Span, values: Vec<Value>, capacity: usize) -> usize {
        let root = self.heap(span, Value::Array(values));
        self.roots[root].growable_capacity = std::num::NonZeroUsize::new(capacity + 1);
        root
    }

    fn bind(&mut self, local: usize, span: Span, mut contents: Contents) {
        if let Contents::Live(value) = &mut contents {
            self.track_number(span, value);
        }
        self.locals[local] = Some(self.allocate(span, contents));
    }

    fn snapshot_parameters(&mut self, signature: &Signature) {
        self.old_parameters = ghost::snapshot_parameters(self, signature);
    }

    fn track_number(&mut self, span: Span, value: &mut Value) {
        match value {
            Value::Some(inner) => self.track_number(span, inner),
            Value::Record(fields) => {
                for field in fields {
                    self.track_number(span, field);
                }
            }
            _ => {}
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
        let number = self.narrowed(number);
        let min = number.min.max(min);
        let max = number.max.min(max);
        if min > max {
            return false;
        }
        if let Some(symbol) = number.symbol.clone() {
            let Some((min, max)) = self.variant_facts.restrict_bounds(&symbol, min, max) else {
                return false;
            };
            // Equal entry snapshots can be refined by a later requirement
            // on either one. Intersect only direct, reciprocal <= edges
            // between evaluated values. Never look up a field by its name.
            for edge in self
                .upper_bounds
                .iter()
                .filter(|edge| !edge.strict && edge.left == symbol)
                .take(8)
            {
                if let Some((_, range)) = self.ranges.iter_mut().find(|(key, _)| key == &edge.right)
                    && (range.min < min || range.max > max)
                    && self.upper_bounds.iter().any(|other| {
                        !other.strict && other.left == edge.right && other.right == symbol
                    })
                {
                    if range.min > max || range.max < min {
                        return false;
                    }
                    range.min = range.min.max(min);
                    range.max = range.max.min(max);
                }
            }
            let narrowed = Number {
                min,
                max,
                symbol: Some(symbol.clone()),
            };
            if let Some((_, old)) = self.ranges.iter_mut().find(|(key, _)| *key == symbol) {
                *old = narrowed;
            } else {
                self.ranges.push((symbol, narrowed));
            }
        }
        true
    }

    fn narrowed<'a>(&'a self, number: &'a Number) -> &'a Number {
        let Some(symbol) = &number.symbol else {
            return number;
        };
        self.ranges
            .iter()
            .find(|(key, _)| key == symbol)
            .map_or(number, |(_, narrowed)| narrowed)
    }

    fn with_range(&self, value: Value) -> Value {
        if let Value::Int(number) = &value {
            let narrowed = self.narrowed(number);
            if !std::ptr::eq(narrowed, number) {
                return Value::Int(narrowed.clone());
            }
        }
        value
    }

    fn scalar_facts(&self, value: &Value) -> ScalarFacts {
        match value {
            Value::Int(number) => {
                let number = self.narrowed(number);
                ScalarFacts::Int {
                    min: number.min,
                    max: number.max,
                }
            }
            Value::Bool(Some(value)) => ScalarFacts::Bool(*value),
            _ => ScalarFacts::Unknown,
        }
    }

    fn strictly_less(&self, left: &Number, right: &Number) -> bool {
        left.max < right.min
            || self.ordered_symbols(left, right, true)
            || (!self.distinct.is_empty()
                && self.less_or_equal(left, right)
                && self.known_distinct(left, right))
    }

    // Equivalent integer identities require both non-strict directions.
    // One-sided bounds and overlapping intervals are insufficient.
    fn same_symbol(&self, x: &Symbol, y: &Symbol) -> bool {
        x == y
            || (self
                .upper_bounds
                .iter()
                .any(|r| &r.left == x && &r.right == y && !r.strict)
                && self
                    .upper_bounds
                    .iter()
                    .any(|r| &r.left == y && &r.right == x && !r.strict))
    }

    fn known_distinct(&self, left: &Number, right: &Number) -> bool {
        let (Some(left), Some(right)) = (&left.symbol, &right.symbol) else {
            return false;
        };
        !self.distinct.is_empty()
            && !self.same_symbol(left, right)
            && self.distinct.iter().any(|(a, b)| {
                (self.same_symbol(left, a) && self.same_symbol(right, b))
                    || (self.same_symbol(left, b) && self.same_symbol(right, a))
            })
    }

    fn less_or_equal(&self, left: &Number, right: &Number) -> bool {
        left.max <= right.min
            || left.symbol.is_some() && left.symbol == right.symbol
            || self.ordered_symbols(left, right, false)
    }

    fn ordered_symbols(&self, left: &Number, right: &Number, strict: bool) -> bool {
        let Some(left) = &left.symbol else {
            return false;
        };
        if self.upper_bounds.is_empty() {
            return false;
        }
        let mut first_edges = self.upper_bounds.iter().filter(|edge| &edge.left == left);
        let Some(right) = &right.symbol else {
            // A fixed capacity has no symbol. If we learned key < used
            // *before* used <= capacity, the key interval still has its old
            // upper bound. Consult the intermediate value's current interval
            // on this path; never persist the derived fact on the storage.
            let Some(limit) = right.singleton() else {
                return false;
            };
            return first_edges.take(8).any(|edge| {
                self.ranges.iter().any(|(symbol, range)| {
                    symbol == &edge.right
                        && (range.max < limit || range.max == limit && (!strict || edge.strict))
                })
            });
        };
        if left == right {
            return false;
        }
        let mut bridges = [None; 8];
        let mut count = 0;
        for edge in &mut first_edges {
            if &edge.right == right && (!strict || edge.strict) {
                return true;
            }
            if count < bridges.len() && &edge.right != left && &edge.right != right {
                bridges[count] = Some(edge);
                count += 1;
            }
        }
        // Compose through one intermediate symbol. Dense relation graphs
        // still have a fixed per-query bound on the second-edge scans.
        bridges[..count].iter().flatten().any(|first| {
            self.upper_bounds.iter().any(|second| {
                first.right == second.left
                    && &second.right == right
                    && (!strict || first.strict || second.strict)
            })
        })
    }
    fn add_bounds(&mut self, bounds: impl IntoIterator<Item = Relation>) {
        for bound in bounds {
            if !self.upper_bounds.contains(&bound) {
                self.upper_bounds.push(bound);
            }
        }
    }

    // Every retained unsigned subtraction was checked before it was recorded.
    // If count <= limit - start, adding start is representable in that same
    // type. Only a strict comparison excludes the one-past-the-end index.
    fn sum_bounds(&self, sum: &ArithmeticKey) -> Vec<SumBound> {
        let Some(terms) = &self.arithmetic_terms else {
            return Vec::new();
        };
        if sum.op != BinOp::Add || sum.ty.signed {
            return Vec::new();
        }
        let number = |operand: &ArithmeticOperand| match operand {
            ArithmeticOperand::Constant(n) => Number::exact(*n),
            ArithmeticOperand::Value(symbol) => self
                .narrowed(&Number {
                    symbol: Some(symbol.clone()),
                    ..Number::full(&sum.ty)
                })
                .clone(),
        };
        terms
            .iter()
            .filter_map(|term| {
                if term.key.op != BinOp::Sub || term.key.ty != sum.ty {
                    return None;
                }
                let count = if term.key.right == sum.left {
                    number(&sum.right)
                } else if term.key.right == sum.right {
                    number(&sum.left)
                } else {
                    return None;
                };
                let room = number(&ArithmeticOperand::Value(term.result.clone()));
                let strict = self.strictly_less(&count, &room);
                (strict || self.less_or_equal(&count, &room)).then(|| SumBound {
                    limit: number(&term.key.left),
                    strict,
                })
            })
            .collect()
    }

    // Expression checking, inferred requirements and branch refinement must
    // agree on which intermediate operations fit. Never rearrange evaluation.
    fn bounded_arithmetic(
        &self,
        op: BinOp,
        left: &Number,
        right: &Number,
        ty: &Int,
    ) -> Option<(i128, i128, Vec<SumBound>)> {
        // For checked unsigned division by a nonzero value, x <= L / y
        // implies x*y <= L. Keep the identity of y, not its storage slot.
        // An independent interval product can exceed i128 for u64 operands.
        let product_limit = if op == BinOp::Mul && !ty.signed {
            let operand_limit = |count: &Number, factor: &Number| -> Option<i128> {
                let factor = ArithmeticOperand::known(factor)?;
                self.arithmetic_terms.as_ref()?.iter().filter_map(|term| {
                    if term.key.op != BinOp::Div || term.key.ty != *ty
                        || term.key.right != factor { return None; }
                    let ArithmeticOperand::Constant(limit) = term.key.left else { return None; };
                    let room = self.narrowed(&Number {
                        min: 0, max: limit, symbol: Some(term.result.clone()),
                    }).clone();
                    self.less_or_equal(count, &room).then_some(limit)
                }).min()
            };
            [operand_limit(left, right), operand_limit(right, left)].into_iter().flatten().min()
        } else { None };
        let (mut min, mut max) = match arithmetic_range(op, left, right, ty) {
            Some((min, max)) => (min, product_limit.map_or(max, |limit| max.min(limit))),
            None => (0, product_limit?),
        };
        let mut bounds = Vec::new();
        if !ty.signed {
            if op == BinOp::Sub && min < 0 && self.less_or_equal(right, left) {
                min = 0;
            } else if op == BinOp::Add
                && self.arithmetic_terms.is_some()
                && let Some(key) = ArithmeticKey::from_numbers(op, *ty, left, right)
            {
                bounds = self.sum_bounds(&key);
                for bound in &bounds {
                    max = max.min(bound.limit.max - i128::from(bound.strict));
                }
            }
        }
        Some((min, max, bounds))
    }

    fn apply_sum_bounds(
        &mut self,
        key: &ArithmeticKey,
        result: &mut Number,
        bounds: &[SumBound],
        span: Span,
    ) {
        if bounds.is_empty() {
            return;
        }
        let sum = result.symbol.get_or_insert_with(|| {
            Symbol::Snapshot(self.allocate(span, Contents::Live(Value::Unit)))
        });
        // Either operand is a valid lower endpoint, including empty windows.
        for operand in [&key.left, &key.right] {
            if let ArithmeticOperand::Value(left) = operand
                && left != sum
            {
                self.add_bounds([Relation {
                    left: left.clone(),
                    right: sum.clone(),
                    strict: false,
                }]);
            }
        }
        for bound in bounds {
            if let Some(right) = &bound.limit.symbol {
                self.add_bounds([Relation {
                    left: sum.clone(),
                    right: right.clone(),
                    strict: bound.strict,
                }]);
            }
        }
    }

    fn arithmetic_result(&self, key: &ArithmeticKey) -> Option<Symbol> {
        let terms = self.arithmetic_terms.as_ref()?;
        if let Some(term) = terms.iter().find(|term| term.key.same_expression(key)) {
            return Some(term.result.clone());
        }
        // Independent calls keep distinct snapshots. Only a direct equality
        // in this state lets us substitute the base of the same checked
        // offset. The sign distinguishes x - N from x + N. N - x has no
        // such base, even when both operands are known to fit.
        let (base, offset) = key.base_and_offset()?;
        let le = |a: &Symbol, b: &Symbol| {
            self.upper_bounds
                .iter()
                .any(|edge| !edge.strict && &edge.left == a && &edge.right == b)
        };
        terms.iter().find_map(|term| {
            let (other, n) = term.key.base_and_offset()?;
            (term.key.ty == key.ty && n == offset && le(base, other) && le(other, base))
                .then(|| term.result.clone())
        })
    }

    fn ensure_arithmetic_result(&mut self, key: &ArithmeticKey, span: Span) -> Option<Symbol> {
        if let Some(result) = self.arithmetic_result(key) {
            return Some(result);
        }
        self.arithmetic_terms.get_or_insert_with(Vec::new);
        let operand = |operand: &ArithmeticOperand| match operand {
            ArithmeticOperand::Constant(value) => Number::exact(*value),
            ArithmeticOperand::Value(symbol) => self
                .narrowed(&Number {
                    min: key.ty.limits().0,
                    max: key.ty.limits().1,
                    symbol: Some(symbol.clone()),
                })
                .clone(),
        };
        let left = operand(&key.left);
        let right = operand(&key.right);
        let (min, max, bounds) = self.bounded_arithmetic(key.op, &left, &right, &key.ty)?;
        if min > max || min < key.ty.limits().0 || max > key.ty.limits().1 {
            return None;
        }
        let mut result = Number {
            min,
            max,
            symbol: None,
        };
        self.record_new_term(key.clone(), &mut result, span);
        self.apply_sum_bounds(key, &mut result, &bounds, span);
        result.symbol
    }

    // Only allocate a new identity after a checked, nonconstant expression
    // missed the lookup and there is room to retain it.
    fn record_new_term(&mut self, key: ArithmeticKey, number: &mut Number, span: Span) {
        if self
            .arithmetic_terms
            .as_ref()
            .is_some_and(|terms| terms.len() >= MAX_ARITHMETIC_TERMS)
        {
            return;
        }
        let result = number.symbol.get_or_insert_with(|| {
            Symbol::Snapshot(self.allocate(span, Contents::Live(Value::Unit)))
        });
        self.arithmetic_terms
            .get_or_insert_with(Vec::new)
            .push(ArithmeticTerm {
                key,
                result: result.clone(),
            });
    }

    fn compact(&mut self) {
        // Inferred arithmetic guards currently belong only to straight-line bodies.
        self.arithmetic_guard = None;
        let mut keep = vec![false; self.roots.len()];
        let mut pending: Vec<_> = self.locals.iter().flatten().copied().collect();
        self.statics.keep_roots(&mut pending);
        for snapshot in &self.old_parameters {
            referenced_roots(&snapshot.value, &mut pending);
        }
        pending.extend(self.roots.iter().enumerate().filter_map(|(id, storage)| {
            (storage.shared.is_some()
                || storage.handle.as_ref().is_some_and(|handle| {
                    matches!(handle.status, HandleStatus::Live | HandleStatus::MaybeNull)
                })
                || storage.heap && matches!(storage.contents, Contents::Live(_)))
            .then_some(id)
        }));
        for sample in self.reads.iter().chain(&self.entry_reads) {
            pending.extend([sample.array, sample.value]);
            if let ReadPosition::Symbol(Symbol::Length(root) | Symbol::Snapshot(root)) =
                sample.index.position
            {
                pending.push(root);
            }
        }
        while let Some(root) = pending.pop() {
            if std::mem::replace(&mut keep[root], true) {
                continue;
            }
            let storage = &self.roots[root];
            if let Contents::Live(value) = &storage.contents {
                referenced_roots(value, &mut pending);
            }
            if let Some(backing) = &storage.text_backing {
                for place in backing {
                    referenced_place_roots(place, &mut pending);
                }
            }
        }
        if let Some(terms) = &self.arithmetic_terms {
            // Keep a temporary from a checked guard such as a + b < len
            // only if its operands and the other side of the bound stay
            // live. Preserve values, never storage that has gone out of
            // scope or been overwritten. The term budget bounds extra roots.
            let live = |symbol: &Symbol| match *symbol {
                Symbol::Parameter(_) => true,
                Symbol::Length(id) | Symbol::Snapshot(id) => keep[id],
            };
            let operand_live = |operand: &ArithmeticOperand| match operand {
                ArithmeticOperand::Constant(_) => true,
                ArithmeticOperand::Value(symbol) => live(symbol),
            };
            let mut guarded = [None; MAX_ARITHMETIC_TERMS];
            for (slot, term) in guarded.iter_mut().zip(terms) {
                if let Symbol::Snapshot(root) = term.result
                    && !keep[root]
                    && term.key.guard_survives_compaction()
                    && operand_live(&term.key.left)
                    && operand_live(&term.key.right)
                    && self.upper_bounds.iter().any(|edge| {
                        edge.left == term.result && live(&edge.right)
                            || edge.right == term.result && live(&edge.left)
                    })
                {
                    *slot = Some(root);
                }
            }
            for root in guarded.into_iter().flatten() {
                keep[root] = true;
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
        self.statics.remap_roots(&remap);
        for snapshot in &mut self.old_parameters {
            remap_value(&mut snapshot.value, &remap);
        }
        self.reads.retain(|sample| !matches!(sample.pending_outcome.as_deref(), Some(lookup::Guard::Outcome {token,..}) if remap[*token].is_none()));
        for sample in self.reads.iter_mut().chain(&mut self.entry_reads) {
            sample.array = remap[sample.array].unwrap();
            sample.value = remap[sample.value].unwrap();
            if let Some(guard) = &mut sample.pending_outcome {
                guard.remap(&remap);
            }
            if let ReadPosition::Symbol(symbol) = &mut sample.index.position {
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
        self.variant_facts.remap_roots(&remap);
        // A hypothetical root's authority is tied to the original snapshot,
        // not a numeric slot that may be recycled. A dead snapshot does
        // not survive simply because a root once belonged to that alternative.
        self.enum_boundary_origins.retain_mut(|(root,snapshot,_)|{
            let (Some(next_root),Some(next_snapshot))=(remap[*root],remap[*snapshot]) else{return false;};
            *root=next_root;*snapshot=next_snapshot;true
        });
        if let Some(roots)=&mut self.subset_ref_roots{
            roots.retain_mut(|(root,_)|{
                let Some(next)=remap.get(*root).copied().flatten() else{return false;};
                *root=next;true
            });
            if roots.is_empty(){self.subset_ref_roots=None;}
        }
        if let Some(terms) = &mut self.arithmetic_terms {
            terms.retain_mut(|term| {
                term.key.guard_survives_compaction()
                    && term.key.remap_operands(&remap)
                    && remap_symbol(&mut term.result, &remap)
            });
        }
        self.upper_bounds.retain_mut(|relation| {
            remap_symbol(&mut relation.left, &remap) && remap_symbol(&mut relation.right, &remap)
        });
        self.distinct
            .retain_mut(|(a, b)| remap_symbol(a, &remap) && remap_symbol(b, &remap));
        self.instances.retain_mut(|(token, place)| {
            let (Some(next), Some(root)) = (remap[*token], remap[place.root]) else {
                return false;
            };
            *token = next;
            place.root = root;
            true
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
                if let Some(backing) = &mut storage.text_backing {
                    for place in backing {
                        remap_place(place, &remap);
                    }
                }
                Some(storage)
            })
            .collect();
    }
}

fn referenced_roots(value: &Value, output: &mut Vec<usize>) {
    match value {
        Value::OpaqueCopy(Some(id)) => output.push(*id),
        Value::Owned(id) | Value::Shared(id) | Value::Watch(id) | Value::ForeignHandle(id) => {
            output.push(*id)
        }
        Value::Pointer(pointer) | Value::RawPointer(Some(pointer)) => {
            referenced_pointer_roots(pointer, output);
        }
        Value::TraitRef(origins) => {
            for pointer in origins.pointers() {
                referenced_pointer_roots(pointer, output);
            }
        }
        Value::Some(value) => referenced_roots(value, output),
        Value::Maybe(Some(payload)) => {
            output.extend(payload.outcome_token);
            referenced_roots(&payload.value, output);
        }
        Value::Record(values) | Value::Array(values) => values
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

fn referenced_pointer_roots(pointer: &Pointer, output: &mut Vec<usize>) {
    output.extend(pointer.instance);
    referenced_place_roots(&pointer.place, output);
}

fn referenced_place_roots(place: &Place, output: &mut Vec<usize>) {
    output.push(place.root);
    if let Some(window) = &place.window {
        for number in [&window.start, &window.len] {
            if let Some(Symbol::Length(root) | Symbol::Snapshot(root)) = number.symbol {
                output.push(root);
            }
        }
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
        Value::OpaqueCopy(Some(id)) => *id = remap[*id].unwrap(),
        Value::Owned(id) | Value::Shared(id) | Value::Watch(id) | Value::ForeignHandle(id) => {
            *id = remap[*id].unwrap()
        }
        Value::Pointer(pointer) | Value::RawPointer(Some(pointer)) => {
            remap_pointer(pointer, remap);
        }
        Value::TraitRef(origins) => {
            for pointer in origins.pointers_mut() {
                remap_pointer(pointer, remap);
            }
        }
        Value::Some(value) => remap_value(value, remap),
        Value::Maybe(Some(payload)) => {
            remap_value(&mut payload.value, remap);
            if let Some(token) = &mut payload.outcome_token {
                *token = remap[*token].expect("live option outcome");
            }
            // Like other latent bounds, drop a fact if an operand has
            // gone out of scope. Never re-read the original argument.
            if let Some(key) = &mut payload.present_key
                && !key.remap_operands(remap)
            {
                payload.present_key = None;
            }
            for bounds in [&mut payload.bounds, &mut payload.absent_bounds] {
                bounds.retain_mut(|relation| {
                    remap_symbol(&mut relation.left, remap)
                        && remap_symbol(&mut relation.right, remap)
                });
            }
        }

        Value::Record(values) | Value::Array(values) => values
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

fn remap_pointer(pointer: &mut Pointer, remap: &[Option<usize>]) {
    pointer.instance = pointer.instance.map(|id| remap[id].unwrap());
    remap_place(&mut pointer.place, remap);
}

fn remap_place(place: &mut Place, remap: &[Option<usize>]) {
    place.root = remap[place.root].unwrap();
    if let Some(window) = &mut place.window {
        for number in [&mut window.start, &mut window.len] {
            if let Some(symbol) = &mut number.symbol {
                assert!(remap_symbol(symbol, remap));
            }
        }
    }
}

fn is_writable_pointer(ty: &Type) -> bool {
    matches!(ty, Type::Ptr { mutable: true, .. })
}

fn writable_scalar(ty: &Type) -> bool {
    match ty {
        Type::Int(_)
        | Type::CFloat(_)
        | Type::SimdMask(..)
        | Type::Bool
        | Type::Char
        | Type::Unit
        | Type::SlotKey
        | Type::SlotMap(..)
        | Type::TypeParam(_) => true,
        Type::Inline(inner, _) | Type::Option(inner) | Type::Simd(inner,_) => writable_scalar(inner),
        Type::Record(record) => record.fields.iter().all(|field| writable_scalar(&field.ty)),
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RawEntry {
    Read(usize),
    Write(usize),
    Initialize(usize),
}

fn raw_boundary_value(ty: &Type) -> bool {
    match ty {
        Type::Bool | Type::Char | Type::Int(_) | Type::Unit | Type::CFloat(_) => true,
        Type::Inline(inner, _) | Type::Option(inner) => raw_boundary_value(inner),
        Type::Record(record) => {
            record.invariants.is_empty()
                && record
                    .fields
                    .iter()
                    .all(|field| raw_boundary_value(&field.ty))
        }
        _ => false,
    }
}

fn requires_one(clauses: &[Expr], predicate: MemoryPredicate, parameter: usize) -> bool {
    fn entails(clause: &Expr, predicate: MemoryPredicate, parameter: usize) -> bool {
        match &clause.kind {
            ExprKind::MemoryPredicate(kind, operands) if *kind == predicate => matches!(
                operands.as_slice(),
                [pointer, count] if matches!(pointer.kind, ExprKind::Local(id) if id == parameter)
                    && matches!(count.kind, ExprKind::Int(1))
            ),
            ExprKind::Binary(BinOp::And, left, right) => {
                entails(left, predicate, parameter) || entails(right, predicate, parameter)
            }
            _ => false,
        }
    }
    clauses
        .iter()
        .any(|clause| entails(clause, predicate, parameter))
}

// An ordinary Hue raw pointer to a closed Copy record may also be eligible
// for private native borrowing by its type. Only a trusted exported
// definition actually receives that interface's externally backed owner graph.
fn private_opaque_read(signature: &Signature, ty: &Type) -> bool {
    signature.ffi.as_ref().is_some_and(|ffi| ffi.export && ffi.trusted_caller)
        && ty.is_opaque_owner_borrow()
}

// A raw address is opaque at entry unless the caller must establish this
// complete shape. No result can return the synthetic identity to the caller.
fn raw_entries(signature: &Signature) -> Option<Vec<RawEntry>> {
    if signature.type_params != 0 || signature.foreign.is_some()
        || signature.declared_ensures.is_some() || !raw_boundary_value(&signature.ret)
    { return None; }
    let opaque = signature.ffi.is_some()
        && signature.params.iter().any(|param| param.ty.is_opaque_owner_borrow());
    if opaque && !(signature.ffi.as_ref().is_some_and(|ffi| ffi.export && ffi.trusted_caller)
        && matches!(signature.ret, Type::Int(_) | Type::CFloat(_) | Type::Unit)
        && signature.params.iter().filter(|param| param.ty.is_opaque_owner_borrow()).count() == 1
        && signature.params.iter().all(|param| param.ty.is_opaque_owner_borrow()
            || matches!(param.ty, Type::Int(_) | Type::CFloat(_)))) {
        return None;
    }
    let mut entries = Vec::new();
    for (index, parameter) in signature.params.iter().enumerate() {
        let Type::RawPtr { mutable, inner } = &parameter.ty else {
            if !raw_boundary_value(&parameter.ty) { return None; }
            continue;
        };
        if parameter.mutable || !matches!(inner.as_ref(),
            Type::Int(_) | Type::Bool | Type::Char | Type::CFloat(_) | Type::Record(_))
            || (!raw_boundary_value(inner) && !private_opaque_read(signature, &parameter.ty)) { return None; }
        let requires = |predicate| requires_one(&signature.requires, predicate, index);
        let initialized = requires(MemoryPredicate::Readable) || requires(MemoryPredicate::Initialized);
        let entry = if !mutable && initialized {
            RawEntry::Read(index)
        } else if *mutable && requires(MemoryPredicate::Writable) && initialized {
            RawEntry::Write(index)
        } else if *mutable && signature.ret == Type::Unit
            && requires(MemoryPredicate::Writable) && requires(MemoryPredicate::Uninitialized)
            && requires_one(&signature.ensures, MemoryPredicate::Initialized, index) {
            RawEntry::Initialize(index)
        } else { return None; };
        entries.push(entry);
    }
    match entries.as_slice() {
        [_] => {},
        [first, second] => {
            // Two already-initialized whole objects only. No partial ranges,
            // initializing writes, hidden provenance or unproven alias pairs.
            if matches!(first, RawEntry::Initialize(_)) || matches!(second, RawEntry::Initialize(_)) {
                return None;
            }
            let (a, b) = (first.parameter(), second.parameter());
            for index in [a,b] {
                let Type::RawPtr { inner, .. } = &signature.params[index].ty else { unreachable!() };
                if !crate::ffi::c_lent_object(inner) || !memory_predicates::nonzero_size(inner) { return None; }
            }
            if !signature.requires.iter().any(|r| requires_disjoint_objects(r,a,b)) { return None; }
        },
        _ => return None,
    }
    Some(entries)
}

impl RawEntry {
    fn parameter(self) -> usize {
        match self { Self::Read(p) | Self::Write(p) | Self::Initialize(p) => p }
    }
}

pub(crate) fn raw_boundary_parameters(signature: &Signature) -> Vec<usize> {
    raw_entries(signature).unwrap_or_default().into_iter().map(RawEntry::parameter).collect()
}

/// Returns the parameter checked by a recognized single whole-object raw read boundary.
pub fn raw_read_parameter(signature: &Signature) -> Option<usize> {
    match raw_entries(signature)?.as_slice() {
        [RawEntry::Read(parameter)] => Some(*parameter),
        _ => None,
    }
}

// A transferred owner may accompany a single ordinary reference to plain
// Copy storage. Every ordinary caller proves separation from the entire
// transferred owning graph. Keep raw/descriptor and multiple-pointer shapes
// outside this deliberately narrow rule.
fn owner_interface_supported(signature: &Signature) -> bool {
    let mut pointers = 0;
    for param in &signature.params {
        match &param.ty {
            Type::Ptr { inner, .. } if inner.is_copy() && inner.heap_payload() => {
                if signature.ffi.is_some() || signature.foreign.is_some() {
                    return false;
                }
                pointers += 1;
            }
            Type::Ptr { .. } | Type::RawPtr { .. } => return false,
            ty if (text::is_text(ty) && *ty != Type::String)
                || existential::uses_descriptor_parameter(ty) => return false,
            _ => {}
        }
    }
    pointers <= 1
}

fn supported_pointer_parameters(signature: &Signature) -> bool {
    let mut pointers = signature.params.iter().filter_map(|parameter| {
        // C strings are immutable terminated text and cannot be derived from
        // mutable byte slices. Their storage can't overlap a writable view.
        if crate::ffi::c_str_view(&parameter.ty) {
            return None;
        }
        let Type::Ptr { mutable, inner } = &parameter.ty else {
            return None;
        };
        Some((*mutable, inner.as_ref()))
    });
    let Some((first_mutable, first_inner)) = pointers.next() else {
        return true;
    };
    if !first_mutable {
        return pointers.all(|(mutable, _)| !mutable)
            || !disjoint_entry_pairs(signature).is_empty()
            || identity::entry_pair(signature).is_some();
    }
    if pointers.next().is_some() {
        return !disjoint_entry_pairs(signature).is_empty()
            || identity::entry_pair(signature).is_some();
    }
    match first_inner {
        Type::Slice(element) | Type::Inline(element, _) => writable_scalar(element),
        ty => writable_scalar(ty),
    }
}

/// Two views can have independent entry storage when the caller proves the
/// complete extents disjoint. In particular, two copies of a mutable slice
/// do not qualify.
fn disjoint_slice_parameters(signature: &Signature) -> Option<(usize, usize)> {
    let mut pointers = signature
        .params
        .iter()
        .enumerate()
        .filter_map(|(index, parameter)| match &parameter.ty {
            Type::Ptr { mutable, inner } if !crate::ffi::c_str_view(&parameter.ty) => {
                let supported =
                    matches!(&**inner, Type::Slice(element) if writable_scalar(element));
                Some((index, *mutable, supported))
            }
            _ => None,
        });
    let (first, first_mutable, true) = pointers.next()? else {
        return None;
    };
    let (second, second_mutable, true) = pointers.next()? else {
        return None;
    };
    if !(first_mutable || second_mutable) || pointers.next().is_some() {
        return None;
    }
    signature
        .requires
        .iter()
        .any(|requirement| requires_disjoint_views(requirement, first, second))
        .then_some((first, second))
}

// One writer can use two borrowed scalar/flat-f32-or-f64-record inputs when
// separated from each complete read view. Read/read overlap is unrestricted.
// The optional by-value same-width float argument introduces no memory provenance.
fn requires_disjoint_objects(requirement: &Expr, first: usize, second: usize) -> bool {
    let ExprKind::MemoryPredicate(MemoryPredicate::Disjoint, args) = &requirement.kind else { return false; };
    let [a, a_len, b, b_len] = args.as_slice() else { return false; };
    let covers = |address: &Expr, count: &Expr, index| {
        matches!(address.kind, ExprKind::Local(id) if id == index)
            && matches!(count.kind, ExprKind::Int(1))
    };
    (covers(a, a_len, first) && covers(b, b_len, second))
        || (covers(a, a_len, second) && covers(b, b_len, first))
}

fn disjoint_object_parameters(signature: &Signature) -> Option<(usize, usize)> {
    let mut pointers = signature.params.iter().enumerate().filter_map(|(index, parameter)| {
        match &parameter.ty {
            Type::Ptr { mutable, inner } if !crate::ffi::c_str_view(&parameter.ty) =>
                Some((index, *mutable, crate::ffi::c_lent_object(inner))),
            _ => None,
        }
    });
    let (a, am, true) = pointers.next()? else { return None; };
    let (b, bm, true) = pointers.next()? else { return None; };
    if !(am || bm) || pointers.next().is_some() { return None; }
    signature.requires.iter().any(|req| requires_disjoint_objects(req, a, b)).then_some((a,b))
}

/// A closed, initialized object and a complete slice can have independently
/// modeled entry roots only when their exact full extents are a caller
/// obligation. No opaque ownership, prefix storage, or embedded provenance.
fn disjoint_object_slice_parameters(signature:&Signature)->Option<(usize,usize)> {
    fn closed(ty:&Type)->bool {
        match ty {
            Type::Int(_) | Type::Bool | Type::Char | Type::CFloat(_) => true,
            Type::Inline(element,n) => *n>0 && closed(element),
            Type::Record(record) => record.prefix.is_none()
                && record.enum_payloads.is_none() && record.enum_variant.is_none()
                && !record.unit_enum && !record.fields.is_empty()
                && record.fields.iter().all(|f|closed(&f.ty)),
            _=>false,
        }
    }
    let mut object=None;
    let mut slice=None;
    let mut writable=false;
    for (index,param) in signature.params.iter().enumerate() {
        let Type::Ptr{mutable,inner}=&param.ty else {
            // No other pointer/owner authority in this first mixed domain.
            if !closed(&param.ty) && param.ty!=Type::Unit {return None;}
            continue;
        };
        if crate::ffi::c_str_view(&param.ty) {return None;}
        writable|=*mutable;
        match inner.as_ref() {
            Type::Slice(element) if closed(element) && memory_predicates::nonzero_size(element) => {
                if slice.replace(index).is_some(){return None;}
            }
            // Direct object count is one, not the number of elements of an
            // inline-array referent (its range uses array coordinates).
            Type::Record(_) | Type::Int(_) | Type::Bool | Type::Char | Type::CFloat(_)
                if closed(inner) && memory_predicates::nonzero_size(inner) => {
                if object.replace(index).is_some(){return None;}
            }
            _=>return None,
        }
    }
    let (object,slice)=(object?,slice?);
    if !writable{return None;}
    if !(closed(&signature.ret) || signature.ret==Type::Unit
        || matches!(&signature.ret,Type::Option(inner) if closed(inner))) {
        return None;
    }
    signature.requires.iter().any(|req|{
        let ExprKind::MemoryPredicate(MemoryPredicate::Disjoint,args)=&req.kind else{return false;};
        let [a,alen,b,blen]=args.as_slice() else{return false;};
        let full_object=|address:&Expr,count:&Expr| matches!(address.kind,ExprKind::Local(id) if id==object)&&matches!(count.kind,ExprKind::Int(1));
        let full_slice=|address:&Expr,count:&Expr| matches!(address.kind,ExprKind::Local(id) if id==slice)
            && matches!(&count.kind,ExprKind::Len(view) if matches!(view.kind,ExprKind::Local(id) if id==slice));
        (full_object(a,alen)&&full_slice(b,blen))||(full_object(b,blen)&&full_slice(a,alen))
    }).then_some((object,slice))
}

fn disjoint_entry_pairs(signature: &Signature) -> Vec<(usize, usize)> {
    if signature.ffi.is_none() && signature.foreign.is_none() && owner_interface_supported(signature) {
        let owners: Vec<_> = signature.params.iter().enumerate()
            .filter(|(_, p)| can_transfer_owner(&p.ty)).map(|(i, _)| i).collect();
        if !owners.is_empty() {
            let mut pairs = Vec::new();
            for &owner in &owners {
                // Every ordinary call has already verified an independent
                // complete owning graph and the accompanying reference/text.
                for (other, param) in signature.params.iter().enumerate() {
                    if other != owner && (matches!(param.ty, Type::Ptr { .. } | Type::String)
                        || (other > owner && owners.contains(&other))) {
                        pairs.push((owner, other));
                    }
                }
            }
            return pairs;
        }
    }
    if let Some(entries) = raw_entries(signature)
        && let [a,b] = entries.as_slice() {
        return vec![(a.parameter(), b.parameter())];
    }
    if let Some(pair) = disjoint_slice_parameters(signature).or_else(|| disjoint_object_parameters(signature)).or_else(||disjoint_object_slice_parameters(signature)) {
        return vec![pair];
    }
    // One scalar-slice writer and any number of scalar-slice readers may use independent
    // synthetic roots precisely when all complete writer/reader pairs are
    // proven disjoint. The readers may overlap (or be identical); the only
    // other authority admitted here is a separately checked opaque borrowed
    // handle. By-value closed C records introduce no embedded provenance.
    let plain = || {
        let mut writer = None;
        let mut readers = Vec::new();
        for (id, param) in signature.params.iter().enumerate() {
            match &param.ty {
                Type::Ptr { mutable, inner } => {
                    if !matches!(inner.as_ref(), Type::Slice(element)
                        if matches!(element.as_ref(), Type::Int(_) | Type::Bool | Type::Char | Type::CFloat(32 | 64))) {
                        return None;
                    }
                    if *mutable {
                        if writer.replace(id).is_some() { return None; }
                    } else {
                        readers.push(id);
                    }
                }
                Type::Int(_) | Type::Bool | Type::Char | Type::CFloat(32 | 64) | Type::Unit => {}
                Type::Record(record) if record.unit_enum => {}
                // By-value closed C records have no embedded reference
                // authority. A separately tracked BorrowHandle has only
                // its declared native protocol, never arbitrary raw memory.
                Type::Record(_) if crate::ffi::c_lent_object(&param.ty) => {}
                Type::RawPtr { .. } if signature.permission_frame.as_ref().is_some_and(|frame|
                    frame.handle_borrows.iter().any(|borrow| borrow.parameter == id)) => {}
                _ => return None,
            }
        }
        if readers.len()<2 {return None;}
        let out = writer?;
        readers.iter().all(|&input| signature.requires.iter()
            .any(|req| requires_disjoint_views(req,input,out)))
            .then(|| readers.into_iter().map(|input|(input,out)).collect::<Vec<_>>())
    };
    if let Some(pairs) = plain() { return pairs; }
    let classify = |width| {
        let optional_scalar = signature.params.len() == 4
            && signature.params[0].ty == Type::CFloat(width);
        if signature.params.len() != 3 && !optional_scalar {
            return None;
        }
        let plain_float = |element: &Type| {
            element == &Type::CFloat(width) ||
                matches!(element, Type::Record(r) if r.invariants.is_empty()
                    && r.enum_payloads.is_none() && r.enum_variant.is_none()
                    && (2..=4).contains(&r.fields.len())
                    && r.fields.iter().all(|field| field.ty == Type::CFloat(width)))
        };
        let mut writer = None;
        let mut readers = [None; 2];
        for (id, param) in signature.params.iter().enumerate() {
            if optional_scalar && id == 0 {
                continue;
            }
            let Type::Ptr { mutable, inner } = &param.ty else {
                return None;
            };
            if !matches!(inner.as_ref(), Type::Slice(element) if plain_float(element)) {
                return None;
            }
            if *mutable {
                if writer.replace(id).is_some() {
                    return None;
                }
            } else {
                *readers.iter_mut().find(|slot| slot.is_none())? = Some(id);
            }
        }
        let [Some(a), Some(b)] = readers else {
            return None;
        };
        let out = writer?;
        [a, b]
            .iter()
            .all(|&input| {
                signature
                    .requires
                    .iter()
                    .any(|req| requires_disjoint_views(req, input, out))
            })
            .then_some(vec![(a, out), (b, out)])
    };
    classify(32).or_else(|| classify(64)).unwrap_or_default()
}

fn requires_disjoint_views(requirement: &Expr, first: usize, second: usize) -> bool {
    let ExprKind::MemoryPredicate(MemoryPredicate::Disjoint, args) = &requirement.kind else {
        return false;
    };
    let [a, a_len, b, b_len] = args.as_slice() else {
        return false;
    };
    let covers = |address: &Expr, count: &Expr, index| {
        matches!(address.kind, ExprKind::Local(id) if id == index)
            && matches!(&count.kind, ExprKind::Len(view) if matches!(view.kind, ExprKind::Local(id) if id == index))
    };
    (covers(a, a_len, first) && covers(b, b_len, second))
        || (covers(a, a_len, second) && covers(b, b_len, first))
}

fn builtin_option_variant_record(record: &crate::ir::Record) -> bool {
    record
        .enum_variant
        .as_ref()
        .is_some_and(|(parent, _)| parent == "<builtin Option>")
}

fn subset_reference_root(state:&State,place:&Place,ty:&Type)->bool{
    let Some(record)=ty.direct_copy_subset() else{return false;};
    let Some(set)=record.enum_subset() else{return false;};
    if !place.selectors.is_empty()||place.window.is_some()
        ||state.subset_ref_roots.as_ref().is_none_or(|roots|!roots.iter().any(|(id,actual)|*id==place.root&&actual==ty)){
        return false;
    }
    let Some(storage)=state.roots.get(place.root) else{return false;};
    let Contents::Live(Value::Record(fields))=&storage.contents else{return false;};
    if fields.len()!=record.fields.len(){return false;}
    let Some(Value::Int(tag))=fields.first() else{return false;};
    state.variant_facts.possible(state.narrowed(tag)).is_some_and(|mask|mask!=0&&mask&!set.mask==0)
}

// Only at typed entry, where caller must establish membership independently.
fn seed_copy_subset_entry(state:&mut State,ty:&Type,value:&mut Value,span:Span)->bool{
    let Some(record)=ty.direct_copy_subset() else{return false;};
    let Value::Record(fields)=value else{return false;};
    if fields.len()!=record.fields.len(){return false;}
    let Some(tag@Value::Int(_))=fields.first_mut() else{return false;};
    state.track_number(span,tag);
    let Value::Int(number)=tag else{unreachable!()};
    let set=record.enum_subset().expect("direct subset");
    let Some(symbol)=&number.symbol else{return false;};
    state.variant_facts.set(symbol,set.mask);
    let (min,max)=variant_facts::bounds(set.mask);
    state.narrow(number,min,max)
}

fn register_subset_reference_root(state:&mut State,root:usize,ty:&Type)->bool{
    let roots=state.subset_ref_roots.get_or_insert_with(||Box::new(Vec::new()));
    if let Some((_,actual))=roots.iter().find(|(id,_)|*id==root){return actual==ty;}
    roots.push((root,ty.clone()));true
}

fn subset_reference_interface(signature:&Signature)->bool{
    let scalar=|t:&Type|matches!(t,Type::Bool|Type::Char|Type::Int(_)|Type::CFloat(_)|Type::Unit);
    signature.type_params==0&&signature.foreign.is_none()&&signature.ffi.is_none()
        &&signature.allocation==AllocationEffect::Free&&signature.body_allocation==AllocationEffect::Free
        &&scalar(&signature.ret)
        &&signature.params.iter().filter(|p|p.ty.shared_copy_subset_pointee().is_some()).count()==1
        &&signature.params.iter().all(|p|scalar(&p.ty)||p.ty.shared_copy_subset_pointee().is_some())
}

fn absent_option_record(record: &crate::ir::Record) -> bool {
    builtin_option_variant_record(record) && record.fields[0].name == "<absent option>"
}

fn unknown(ty: &Type) -> Option<Value> {
    match ty {
        Type::Int(int) => Some(Value::Int(Number::full(int))),
        Type::Bool => Some(Value::Bool(None)),
        Type::Char => Some(Value::Char(None)),
        Type::RawPtr { .. } => Some(Value::RawPointer(None)),
        Type::CFloat(_) => Some(Value::ForeignFloat(None)),
        Type::Simd(lane,n) if matches!(lane.as_ref(),Type::RawPtr{..}) => Some(Value::Array(vec![Value::RawPointer(None);*n])),
        Type::Simd(..) | Type::SimdMask(..) => Some(Value::OpaqueCopy(None)),
        Type::TypeParam(_) => Some(Value::OpaqueCopy(None)),
        Type::Str | Type::CStr => Some(Value::Text(None)),
        Type::Unit | Type::TraitInline(_) => Some(Value::Unit),
        Type::SlotMap(..) => Some(Value::Slots(None)),
        Type::SlotKey => Some(Value::SlotKey(None)),
        Type::Record(record) => {
            let mut fields = record
                .fields
                .iter()
                .map(|field| unknown(&field.ty))
                .collect::<Option<Vec<_>>>()?;
            if let Some(variants) = &record.enum_payloads {
                let max = variants.len().checked_sub(1)?;
                let (min,max)=if let Some(set)=record.enum_subset(){
                    if set.mask==0||max>=128||set.mask.leading_zeros() < 127-max as u32{return None;}
                    variant_facts::bounds(set.mask)
                }else{(0,max as i128)};
                fields[0] = Value::Int(Number {min,max,symbol:None});
            } else if absent_option_record(record) {
                fields[0] = Value::None;
            } else if let Some((_, tag)) = &record.enum_variant
                && record.fields[0].name == "<discriminant>"
            {
                fields[0] = Value::Int(Number::exact(*tag as i128));
            }
            Some(Value::Record(fields))
        }
        Type::Inline(inner, length) if unknown(inner).is_some() => {
            Some(Value::AbstractArray(Number::exact(*length as i128)))
        }
        Type::Option(inner) if unknown(inner).is_some() => Some(Value::Maybe(None)),
        _ => None,
    }
}
// Unit alternatives have no payload slot, unlike a Copy payload record.
// Check the exact original mapping before admitting the new mixed profile.
fn mixed_owner_sum_profile(record:&crate::ir::Record)->bool{
    let Some(variants)=&record.enum_payloads else{return false;};
    if variants.is_empty()||variants.len()>128||!variants.iter().any(Option::is_none)
        ||record.enum_variant.is_some()||!record.type_args.is_empty()||record.c_layout.is_some()
        ||record.native_layout().is_none()||record.prefix.is_some()||record.scheduled_task
        ||!record.invariants.is_empty()||record.minimum_align.is_some()
        ||!matches!(record.fields.first().map(|f|&f.ty),Some(Type::Int(_)))
        ||!record.fields.iter().skip(1).any(|f|f.ty.needs_drop())
        ||record.fields.iter().any(|f|f.ty.contains_mixed_owner_enum()){
        return false;
    }
    let mut seen=vec![false;record.fields.len()];
    seen[0]=true;
    for index in variants.iter().flatten().copied(){
        let Some(slot)=seen.get_mut(index) else{return false;};
        if *slot{return false;} *slot=true;
    }
    seen.into_iter().all(|s|s)
}

fn direct_mixed_owner_sum(ty:&Type)->bool{
    matches!(ty,Type::Record(record) if mixed_owner_sum_profile(record))
}

pub(crate) fn can_transfer_owner(ty: &Type) -> bool {
    if matches!(ty, Type::HeapArray(item) if item.is_copy() && item.growable_element() && unknown(item).is_some()) {
        return true;
    }
    if owned_string::is_transfer(ty) || hash_map::is_transfer(ty) {
        return true;
    }
    if ty.optional_boxed_payload().is_some() {
        return true;
    }
    if let Type::Record(record) = ty
        && ty.needs_drop()
        && record.native_layout().is_some()
        && record.enum_payloads.as_ref().is_none_or(|variants| variants.iter().all(Option::is_some)||mixed_owner_sum_profile(record))
    {
        if record.fields.iter().any(|f|f.ty.contains_mixed_owner_enum()){
            // The only new product boundary is a single direct mixed sum and
            // plain closed Copy siblings. Do not transitively admit containers,
            // generic products, nested sums, or another independent owner.
            if record.is_enum_type()||!record.type_args.is_empty()||record.c_layout.is_some()
                ||record.prefix.is_some()||record.scheduled_task||record.tuple
                ||!record.invariants.is_empty()||record.minimum_align.is_some()
                ||record.fields.iter().filter(|f|direct_mixed_owner_sum(&f.ty)).count()!=1
                ||record.fields.iter().any(|f|!direct_mixed_owner_sum(&f.ty)
                    && !(f.ty.is_copy()&&f.ty.heap_payload()&&unknown(&f.ty).is_some())){
                return false;
            }
        }
        return record.fields.iter().all(|field| {
            can_transfer_owner(&field.ty) || field.ty.is_copy() && unknown(&field.ty).is_some()
        });
    }
    if let Type::Option(payload) = ty {
        return (!payload.contains_mixed_owner_enum()||direct_mixed_owner_sum(payload))
            && can_transfer_owner(payload) && crate::layout::value(ty).is_some();
    }
    let Type::Owner(inner) = ty else {
        return false;
    };
    if inner.unique_heap_payload() && inner.needs_drop() {
        return can_transfer_owner(inner);
    }
    let mut leaf = inner.as_ref();
    while let Type::Owner(next) = leaf {
        leaf = next;
    }
    unknown(leaf).is_some()
}

/// Validate the exact supported owner-bearing parent enum return and its
/// selected Copy/nonowning payload. A tag alone never authorizes an owner.
pub(crate) fn valid_owner_enum_tag(signature: &Signature, tag: usize, field: usize) -> bool {
    if signature.type_params != 0 || signature.foreign.is_some() || signature.ffi.is_some()
        || !signature.ret.needs_drop() || !can_transfer_owner(&signature.ret)
    {
        return false;
    }
    let Type::Record(record)=&signature.ret else {return false;};
    let Some(variants)=&record.enum_payloads else {return false;};
    if !record.allows_enum_tag(tag) || field==0 || variants.get(tag).copied().flatten()!=Some(field)
        || !matches!(record.fields.first().map(|f|&f.ty),Some(Type::Int(_)))
        || variants.iter().any(|v|v.is_none_or(|i|i==0||i>=record.fields.len()))
    {return false;}
    let Some(payload)=record.fields.get(field).map(|f|&f.ty) else {return false;};
    payload.is_copy() && !payload.needs_drop() && unknown(payload).is_some()
}

/// Materialize the initialized shape supplied by a verified by-value boundary.
/// This creates abstract identities without claiming a new allocation event.
fn boundary_value(state: &mut State, ty: &Type, span: Span) -> Option<Value> {
    // Integer lane identities let caller/callee contracts bound individual
    // dynamic indices without trusting a vector's entire contents.
    if let Type::Simd(lane, n) = ty
        && matches!(lane.as_ref(), Type::Int(_))
    {
        let mut lanes = Vec::with_capacity(*n);
        for _ in 0..*n {
            let mut v = unknown(lane)?;
            state.track_number(span, &mut v);
            lanes.push(v);
        }
        return Some(Value::Array(lanes));
    }
    if let Type::SimdMask(_, n) = ty {
        return Some(Value::Array(vec![Value::Bool(None); *n]));
    }
    if owned_string::is_transfer(ty) {
        return Some(owned_string::boundary(state, ty, span));
    }
    if hash_map::is_transfer(ty) {
        return Some(hash_map::boundary(state, ty, span));
    }
    if let Type::HeapArray(item)=ty && can_transfer_owner(ty) {
        // Unknown initialized prefix, but the incoming owner is unique. No
        // allocation occurs at transfer. Physical size bounds the logical length.
        let size=crate::layout::value(item)?.size;
        if size==0{return None;}
        let mut value=Value::Int(Number {min:0,max:(i64::MAX as u64/size) as i128,symbol:None});
        state.track_number(span,&mut value);
        let Value::Int(length)=value else { unreachable!() };
        return Some(Value::Owned(state.heap(span,Value::AbstractArray(length))));
    }
    if let Some(payload) = ty.optional_boxed_payload() {
        let value = boundary_value(state, payload, span)?;
        return Some(maybe_owner(state.heap(span, value)));
    }
    if let Type::Owner(inner) = ty {
        let value = boundary_value(state, inner, span)?;
        return Some(Value::Owned(state.heap(span, value)));
    }
    if ty.needs_drop() && can_transfer_owner(ty) {
        match ty {
            Type::Record(record) => {
                if let Some(variants)=&record.enum_payloads {
                    // Retain the parent representation. Only legal alternatives
                    // have hypothetical identities at a refined boundary.
                    let mut fields=vec![Value::Unit;record.fields.len()];
                    let max=variants.len().checked_sub(1)?;
                    let (min,max)=if let Some(set)=record.enum_subset(){
                        if set.mask==0||max>=128||set.mask.leading_zeros()<127-max as u32{return None;}
                        variant_facts::bounds(set.mask)
                    }else{(0,max as i128)};
                    fields[0]=Value::Int(Number{min,max,symbol:None});
                    state.track_number(span,&mut fields[0]);
                    let Value::Int(tag)=&fields[0] else{unreachable!()};
                    let snapshot=match &tag.symbol{Some(Symbol::Snapshot(id))=>Some(*id),_=>None};
                    if let Some(set)=record.enum_subset(){
                        if let Some(symbol)=&tag.symbol{state.variant_facts.set(symbol,set.mask);}
                    }
                    for (case,field) in variants.iter().enumerate(){
                        if !record.allows_enum_tag(case){continue;}
                        let Some(index)=*field else{continue;};
                        fields[index]=boundary_value(state,&record.fields[index].ty,span)?;
                        if variants.len()<=128 && let Some(snapshot)=snapshot{
                            let mut roots=Vec::new();
                            if !owned_roots(state,&fields[index],&mut roots){return None;}
                            for root in roots{
                                // A nested owning enum is not part of this
                                // initial transfer profile. Never replace
                                // another discriminant's provenance.
                                if state.enum_boundary_origin(root).is_none(){
                                    state.enum_boundary_origins.push((root,snapshot,case));
                                }
                            }
                        }
                    }
                    return Some(Value::Record(fields));
                }
                return Some(Value::Record(record.fields.iter()
                    .map(|field|boundary_value(state,&field.ty,span))
                    .collect::<Option<Vec<_>>>()?));
            }
            Type::Option(payload) => {
                let value = boundary_value(state, payload, span)?;
                return Some(Value::Maybe(Some(Box::new(PresentPayload {
                    value,
                    bounds: Vec::new(),
                    absent_bounds: Vec::new(),
                    present_key: None,
                    outcome_token: None,
                }))));
            }
            _ => {}
        }
    }
    unknown(ty)
}

// Shared owning values are read-only; a callee cannot
// consume the backing roots that are borrowed from its caller.
fn closed_borrowable_record(ty:&Type)->bool {
    match ty {
        Type::HeapArray(item) => item.is_copy() && item.heap_payload() && can_transfer_owner(ty),
        Type::OwnedString => true,
        Type::Option(payload) => closed_borrowable_record(payload) && can_transfer_owner(ty),
        Type::Record(record) => record.c_layout.is_none() && record.prefix.is_none()
            && record.invariants.is_empty() && !record.is_enum_type() && !record.scheduled_task
            && record.fields.iter().all(|f| f.ty.heap_payload() || closed_borrowable_record(&f.ty)),
        _ => ty.heap_payload(),
    }
}
fn borrowable_owning_value(ty: &Type) -> bool {
    // Mixed sums add only a by-value transfer lane, not borrowed owner entry.
    if ty.contains_mixed_owner_enum(){return false;}
    // Ordinary closed owning records and owned UTF-8 can use the same
    // read-only, externally aliased backing model as existing owning enums.
    matches!(ty,Type::OwnedString)
        || matches!(ty,Type::Option(payload) if borrowable_owning_value(payload) && can_transfer_owner(ty))
        || matches!(ty,Type::HeapArray(item) if item.is_copy() && item.heap_payload() && can_transfer_owner(ty))
        || (matches!(ty, Type::Record(record) if record.is_enum_type()
            || (record.c_layout.is_none() && (ty.unique_heap_payload() || closed_borrowable_record(ty))))
            && can_transfer_owner(ty))
}

fn borrowed_owner_value(state: &mut State, ty: &Type, span: Span, backing: &mut Vec<usize>) -> Option<Value> {
    let value = boundary_value(state, ty, span)?;
    if !owned_roots(state, &value, backing) { return None; }
    for &root in backing.iter() {
        state.roots[root].heap = false;
        state.roots[root].may_alias_external = true;
        state.roots[root].stable_reads = true;
    }
    Some(value)
}

fn owned_roots(state: &State, value: &Value, roots: &mut Vec<usize>) -> bool {
    match value {
        Value::Owned(id) => {
            let storage = &state.roots[*id];
            let Contents::Live(inner) = &storage.contents else {
                return false;
            };
            if !storage.heap || roots.contains(id) {
                return false;
            }
            roots.push(*id);
            owned_roots(state, inner, roots)
        }
        Value::Record(fields) | Value::Array(fields) => {
            fields.iter().all(|field| owned_roots(state, field, roots))
        }
        Value::Some(payload) => owned_roots(state, payload, roots),
        Value::Maybe(Some(payload)) => owned_roots(state, &payload.value, roots),
        _ => true,
    }
}

/// Remove only hypothetical obligations for proven-inactive alternatives.
/// Validate every root before mutation, preserving ordinary uniqueness and
/// live-storage checks. A value's tag cannot confer authority over unrelated
/// allocations, even when their physical payload types happen to match.
fn retire_excluded_enum_payloads(
    state:&mut State,record:&crate::ir::Record,set:&crate::ir::EnumSubset,
    fields:&mut [Value],span:Span,
)->bool{
    let Some(variants)=&record.enum_payloads else{return false;};
    if fields.len()!=record.fields.len()||variants.is_empty()||variants.len()>128{return false;}
    let Some(Value::Int(tag))=fields.first() else{return false;};
    if !state.variant_facts.possible(state.narrowed(tag)).is_some_and(|p|p&!set.mask==0){return false;}
    let snapshot=match &tag.symbol{Some(Symbol::Snapshot(id))=>Some(*id),_=>None};
    let mut roots=Vec::new();
    let mut retired=Vec::new();
    let mut cleared=Vec::new();
    for (case,field) in variants.iter().enumerate(){
        let Some(index)=*field else{
            // The only newly valid absent slot is an actual unit variant in
            // the checked mixed profile. No hypothetical root exists for it.
            if !mixed_owner_sum_profile(record){return false;}
            continue;
        };
        if index==0{return false;}
        let Some(payload)=fields.get(index) else{return false;};
        let first=roots.len();
        if !owned_roots(state,payload,&mut roots){return false;}
        if set.mask&(1u128<<case)!=0{continue;}
        for &root in &roots[first..]{
            if snapshot.map(|id|(id,case))!=state.enum_boundary_origin(root)
                ||snapshot.is_none(){return false;}
            retired.push(root);
        }
        cleared.push(index);
    }
    for root in retired{
        state.roots[root].contents=Contents::Invalid(span,"Enum subset excludes this hypothetical payload");
    }
    for field in cleared{fields[field]=Value::Unit;}
    true
}

#[cfg(test)]
mod owning_subset_provenance_tests {
    use super::*;
    fn fixture()->(State,crate::ir::Record,crate::ir::EnumSubset,Vec<Value>,usize,usize){
        let mut state=State::new(1);let span=Span::default();
        state.allocate(span,Contents::Live(Value::Unit)); // dead identity forces a remap
        let mut tag=Value::Int(Number{min:0,max:2,symbol:None});state.track_number(span,&mut tag);
        let Value::Int(n)=&tag else{unreachable!()};
        let Some(Symbol::Snapshot(snapshot))=&n.symbol else{unreachable!()};
        let snapshot=*snapshot;
        state.variant_facts.set(n.symbol.as_ref().unwrap(),0b101);
        let kept=state.heap(span,Value::Int(Number::exact(7)));
        let excluded=state.heap(span,Value::Int(Number::exact(9)));
        state.enum_boundary_origins.extend([(kept,snapshot,0),(excluded,snapshot,1)]);
        let mk=|name:&str,ty|crate::ir::RecordField{name:name.into(),ty,visibility:crate::syntax::Visibility::Export,forward:false};
        let record=crate::ir::Record::new(crate::ir::RecordDefinition{
            module:0,name:"test".into(),invariants:vec![],prefix:None,
            fields:vec![mk("<discriminant>",Type::I32),mk("left",Type::Owner(Box::new(Type::I32))),
                mk("middle",Type::Owner(Box::new(Type::I32))),mk("right",Type::I32)],
            unit_enum:false,enum_payloads:Some(vec![Some(1),Some(2),Some(3)]),enum_variant:None,
            type_args:vec![],tuple:false,scheduled_task:false,c_layout:None,private_layout:None,minimum_align:None,cost:4,
        });
        let set=crate::ir::EnumSubset{mask:0b101,names:vec!["Left".into(),"Right".into()]};
        let fields=vec![tag,Value::Owned(kept),Value::Owned(excluded),Value::Int(Number::exact(3))];
        (state,record,set,fields,kept,excluded)
    }
    fn mixed_fixture(variants:Vec<Option<usize>>)->crate::ir::Record {
        let mk=|name:&str,ty|crate::ir::RecordField{name:name.into(),ty,visibility:crate::syntax::Visibility::Export,forward:false};
        let fields=vec![mk("<discriminant>",Type::I32),mk("left",Type::Owner(Box::new(Type::I32))),
            mk("right",Type::Owner(Box::new(Type::I32)))];
        let private_layout=crate::layout::sum(&fields);
        crate::ir::Record::new(crate::ir::RecordDefinition{
            module:0,name:"mixed".into(),invariants:vec![],prefix:None,fields,
            unit_enum:false,enum_payloads:Some(variants),enum_variant:None,
            type_args:vec![],tuple:false,scheduled_task:false,c_layout:None,private_layout,minimum_align:None,cost:3,
        })
    }
    #[test]
    fn mixed_unit_boundaries_and_retirement_have_no_synthetic_unit_root(){
        let record=mixed_fixture(vec![Some(1),None,Some(2),None]);
        let set=crate::ir::EnumSubset{mask:0b1010,names:vec!["Pause".into(),"Done".into()]};
        assert!(mixed_owner_sum_profile(&record));
        let mut state=State::new(0);
        let ty=Type::Record(std::sync::Arc::new(record.clone()));
        let Value::Record(mut fields)=boundary_value(&mut state,&ty,Span::default()).unwrap() else{unreachable!()};
        assert_eq!(fields.len(),3);
        assert_eq!(state.enum_boundary_origins.len(),2);
        assert!(state.enum_boundary_origins.iter().all(|(_,_,tag)|*tag==0||*tag==2));
        let Value::Int(tag)=&fields[0] else{unreachable!()};
        state.variant_facts.set(tag.symbol.as_ref().unwrap(),set.mask);
        assert!(retire_excluded_enum_payloads(&mut state,&record,&set,&mut fields,Span::default()));
        assert!(matches!(fields[1],Value::Unit)&&matches!(fields[2],Value::Unit));
        let mut roots=Vec::new();assert!(owned_roots(&state,&Value::Record(fields),&mut roots));assert!(roots.is_empty());
        let refined=Type::Record(std::sync::Arc::new(record.with_enum_subset(set)));
        let mut state=State::new(0);
        let Value::Record(fields)=boundary_value(&mut state,&refined,Span::default()).unwrap()else{unreachable!()};
        assert!(matches!(fields[1],Value::Unit)&&matches!(fields[2],Value::Unit));
        assert!(state.enum_boundary_origins.is_empty());
    }
    #[test]
    fn malformed_mixed_unit_slot_maps_are_not_transferable(){
        for variants in [vec![Some(1),None,Some(1)],vec![Some(0),None,Some(2)],
            vec![Some(1),None,Some(3)],vec![Some(1),None],vec![None,None]]{
            let record=mixed_fixture(variants);
            assert!(!mixed_owner_sum_profile(&record));
            assert!(!can_transfer_owner(&Type::Record(std::sync::Arc::new(record))));
        }
    }
    #[test]
    fn retire_only_the_exact_hypothetical_root_after_checked_tag(){
        let (mut state,record,set,mut fields,keep,remove)=fixture();
        assert!(retire_excluded_enum_payloads(&mut state,&record,&set,&mut fields,Span::default()));
        assert!(matches!(state.roots[keep].contents,Contents::Live(_)));
        assert!(matches!(state.roots[remove].contents,Contents::Invalid(..)));
        assert!(matches!(fields[2],Value::Unit));
    }
    #[test]
    fn surviving_origin_remaps_and_dead_origin_cannot_reappear(){
        let (mut state,record,set,fields,_,_)=fixture();
        state.bind(0,Span::default(),Contents::Live(Value::Record(fields)));
        state.compact();
        let root=state.locals[0].unwrap();
        let Contents::Live(Value::Record(mut fields))=state.roots[root].contents.clone()else{unreachable!()};
        let Value::Owned(keep)=fields[1] else{unreachable!()};
        let Value::Owned(remove)=fields[2] else{unreachable!()};
        assert!(retire_excluded_enum_payloads(&mut state,&record,&set,&mut fields,Span::default()));
        assert!(matches!(state.roots[keep].contents,Contents::Live(_)));
        assert!(matches!(state.roots[remove].contents,Contents::Invalid(..)));

        let (mut state,_,_,_,_,_)=fixture();
        state.compact(); // no value retains the originating tag
        assert!(state.enum_boundary_origins.is_empty());
    }
    #[test]
    fn invalid_provenance_duplicate_roots_and_unproved_tags_do_not_retire(){
        for mode in 0..4{
            let (mut state,record,set,mut fields,keep,remove)=fixture();
            match mode{
                0=>state.enum_boundary_origins.retain(|(root,_,_)|*root!=remove),
                1=>state.enum_boundary_origins.iter_mut().find(|(root,_,_)|*root==remove).unwrap().1=usize::MAX,
                2=>fields[2]=Value::Owned(keep),
                _=>{let Value::Int(tag)=&fields[0]else{unreachable!()};state.variant_facts.set(tag.symbol.as_ref().unwrap(),0b111);}
            }
            assert!(!retire_excluded_enum_payloads(&mut state,&record,&set,&mut fields,Span::default()));
            assert!(matches!(state.roots[keep].contents,Contents::Live(_)));
            assert!(matches!(state.roots[remove].contents,Contents::Live(_)));
        }
    }
}

fn maybe_owner(root: usize) -> Value {
    Value::Maybe(Some(Box::new(PresentPayload {
        value: Value::Owned(root),
        bounds: Vec::new(),
        absent_bounds: Vec::new(),
        present_key: None,
        outcome_token: None,
    })))
}

/// Check one typed body. Reached calls still need project-level summary
/// composition. Use `Session::check` for an acceptance decision.
pub fn verify(function: &Function, signatures: &[Signature]) -> Report {
    verify_with_settings(function, signatures, false)
}

/// Local body check with an explicit hosted allocation assumption. The report
/// records assumption sites separately from proven obligations.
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
    HostedOrRefuse,
    Refuse,
    Missing,
    Custom(Span),
    SlotProvider,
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
        true,
    )
}

pub(crate) fn verify_in_project(
    function: &Function,
    signatures: &[Signature],
    assume_allocation_success: bool,
    verified_callees: &[bool],
    heap: HeapPolicy,
    track_statics: bool,
) -> Report {
    verify_project_body(
        function,
        signatures,
        assume_allocation_success,
        verified_callees,
        heap,
        false,
        track_statics,
    )
}

pub(crate) fn verify_against_interfaces(
    function: &Function,
    signatures: &[Signature],
    assume_allocation_success: bool,
    verified_callees: &[bool],
    heap: HeapPolicy,
    track_statics: bool,
) -> Report {
    verify_project_body(
        function,
        signatures,
        assume_allocation_success,
        verified_callees,
        heap,
        true,
        track_statics,
    )
}

fn verify_project_body(
    function: &Function,
    signatures: &[Signature],
    assume_allocation_success: bool,
    verified_callees: &[bool],
    heap: HeapPolicy,
    declared_interfaces: bool,
    track_statics:bool,
) -> Report {
    let mut checker = Checker {
        signatures,
        verified_callees,
        declared_interfaces,
        concrete_body:function.signature.type_params==0,
        subset_read_helper:function.signature.params.iter().any(|p|p.ty.contains_subset_reference()),
        track_statics,
        assume_allocation_success,
        heap,
        allocator: crate::ir::AllocatorMode::Inherit,
        body_effect: function.signature.body_allocation,
        declaration: function.signature.declaration,
        locals: &function.locals,
        permission_frame: function.signature.permission_frame.as_deref(),
        trait_memory_frame:function.signature.trait_memory_contract==crate::ir::TraitMemoryContract::Matched,
        write_limits: Vec::new(),
        write_paths: option_writes::Paths::new(function),
        report: Report::default(),
        emitted: BTreeSet::new(),
        established: BTreeSet::new(),
        reached_calls: BTreeSet::new(),
        range_observer: arithmetic_ranges::Observer::new(function),
        proving_assertion: false,
        quantified_steps: 0,
        quantified_counterexample: None,
        stage: None,
    };
    checker.function(function);
    if checker.subset_read_helper&&checker.report.diagnostics.is_empty()
        && (!checker.report.allocation_assumptions.is_empty()||!checker.report.local_trust.is_empty()
            ||!checker.report.unchecked_bounds.is_empty()||checker.report.assumes_foreign_contracts
            ||checker.report.allocation_origin.is_some()||checker.report.reached_allocating_call
            ||checker.report.reached_resize||checker.report.reached_deallocation
            ||!checker.report.static_effects.is_empty()||!checker.report.write_footprint.is_empty()
            ||checker.report.read_footprint.unknown){
        checker.unsupported(&State::new(0),function.signature.declaration,
            "Shared enum subset readers require an independent read-only proof");
    }
    if checker.report.diagnostics.is_empty() {
        if let Some(observer) = checker.range_observer.take() {
            checker.report.arithmetic_ranges = observer.finish();
        }
    }
    if let Some(paths) = checker.write_paths.take()
        && checker.report.diagnostics.is_empty()
        && !checker.report.write_footprint.unknown
        && !checker.report.write_footprint.writes.is_empty()
    {
        paths.publish(function, &mut checker.report.write_footprint);
    }
    if let Some(frame) = checker.permission_frame
        && checker.report.diagnostics.is_empty()
    {
        checker.prove("HUE-M097", frame.span);
    }
    checker.report.proven = checker.established.len();
    checker.report.proven_sites = checker
        .established
        .into_iter()
        .map(|(code, file, start, end)| Proven {
            code,
            span: Span::new(file, start, end),
        })
        .collect();
    let assumptions = &mut checker.report.allocation_assumptions;
    assumptions.sort_unstable_by_key(|span| (span.file, span.start, span.end));
    assumptions.dedup();
    checker
        .report
        .local_trust
        .sort_unstable_by_key(|span| (span.file, span.start, span.end));
    checker.report.local_trust.dedup();
    checker
        .report
        .unchecked_bounds
        .sort_unstable_by_key(|s| (s.file, s.start, s.end));
    checker.report.unchecked_bounds.dedup();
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
    declared_interfaces: bool,
    concrete_body:bool,
    subset_read_helper:bool,
    track_statics: bool,
    assume_allocation_success: bool,
    heap: HeapPolicy,
    allocator: crate::ir::AllocatorMode,
    body_effect: AllocationEffect,
    declaration: Span,
    locals: &'a [crate::ir::Local],
    // The compiler requires timer expressions to have no external effects.
    // Access authority is checked independently by the storage model.
    permission_frame: Option<&'a PermissionFrame>,
    trait_memory_frame: bool,
    write_limits: Vec<slice_writes::Limit>,
    write_paths: Option<Box<option_writes::Paths>>,
    report: Report,
    emitted: BTreeSet<(&'static str, usize, usize, usize, &'static str)>,
    established: BTreeSet<(&'static str, usize, usize, usize)>,
    reached_calls: BTreeSet<(usize, usize, usize, usize)>,
    range_observer: Option<arithmetic_ranges::Observer>,
    proving_assertion: bool,
    quantified_steps: usize,
    quantified_counterexample: Option<(Span, i128)>,
    stage: Option<ctfe::Run<'a>>,
}

type Checked<T> = Result<T, ()>;

impl Checker<'_> {
    fn require_variant(
        &mut self,
        state: &State,
        tag: &Number,
        expected: usize,
        ty: &Type,
        span: Span,
    ) -> Checked<()> {
        let tag = state.narrowed(tag);
        let expected = expected as i128;
        if tag.singleton() == Some(expected) {
            self.prove("HUE-M099", span);
            return Ok(());
        }
        self.fail(
            state,
            "HUE-M099",
            span,
            "Enum narrowing needs a proven variant",
            expected < tag.min
                || expected > tag.max
                || state.variant_facts.disjoint(tag, &Number::exact(expected)),
            state
                .variant_facts
                .describe(tag)
                .unwrap_or_else(|| format!("possible discriminants {}..={}", tag.min, tag.max)),
            &format!("the active variant is {ty}"),
            "The active variant can change when the enum is replaced or written through an alias.",
            "Use 'value is Enum::Variant', a matching arm, or a contract that proves the active variant.",
            vec![],
        );
        Err(())
    }

    fn require_enum_subset(&mut self,state:&State,tag:&Number,set:&crate::ir::EnumSubset,span:Span)->Checked<()>{
        let tag=state.narrowed(tag);
        let possible=state.variant_facts.possible(tag);
        if possible.is_some_and(|p|p&!set.mask==0){
            self.prove("HUE-M099",span);return Ok(());
        }
        self.fail(state,"HUE-M099",span,"Enum narrowing needs a proven subset",
            possible.is_some_and(|p|p&set.mask==0),
            state.variant_facts.describe(tag).unwrap_or_else(||format!("possible discriminants {}..={}",tag.min,tag.max)),
            &format!("the active variant belongs to [{}]",set.names.join(", ")),
            "The active variant can change when the enum is replaced or written through an alias.",
            "Use a checked disjunction of variant tests, a matching arm, or a contract proving the selected variants.",vec![]);
        Err(())
    }

    fn prove(&mut self, code: &'static str, span: Span) {
        let site = (code, span.file, span.start, span.end);
        if !self
            .emitted
            .contains(&(site.0, site.1, site.2, site.3, "UNPROVEN"))
            && !self
                .emitted
                .contains(&(site.0, site.1, site.2, site.3, "VIOLATION"))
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
        self.report.inference_blocked |= invalid;
        let status = if invalid && state.feasible {
            "VIOLATION"
        } else {
            "UNPROVEN"
        };
        self.established
            .remove(&(code, span.file, span.start, span.end));
        if !self
            .emitted
            .insert((code, span.file, span.start, span.end, status))
        {
            return;
        }
        let mut diagnostic = Diagnostic::error(code, message, span);
        diagnostic.status = Some(status.into());
        diagnostic.contradiction = invalid;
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
        self.report.diagnostics.push(diagnostic);
    }

    fn require_allocation_effect(
        &mut self,
        state: &State,
        span: Span,
        operation: &str,
        callee: Option<Span>,
    ) -> Checked<()> {
        if self.body_effect == AllocationEffect::MayAllocate || self.stage.is_some() {
            return Ok(());
        }
        let mut related = vec![Related {
            span: self.declaration,
            message: "Allocation-free function declared here".into(),
        }];
        if let Some(at) = callee {
            related.push(Related {
                span: at,
                message: "Resolved callee declared here".into(),
            });
        }
        self.fail(
            state, "HUE-M018", span, "Allocation effect requires an @fn declaration", true,
            operation.into(), "an @fn body or a reachable operation with no allocation effect",
            "An ordinary fn guarantees allocation-free execution.",
            "Move the allocating operation to an @fn caller and pass in the result, or mark this function @fn and update its callers.",
            related,
        );
        Err(())
    }

    fn allocation_policy(&self) -> HeapPolicy {
        match self.allocator {
            crate::ir::AllocatorMode::Inherit => self.heap,
            crate::ir::AllocatorMode::Heap => HeapPolicy::Hosted,
            crate::ir::AllocatorMode::Refuse => HeapPolicy::Refuse,
            crate::ir::AllocatorMode::SlotProvider(_) => HeapPolicy::SlotProvider,
        }
    }

    fn allocation(&mut self, state: &State, span: Span, resize: bool) -> Checked<()> {
        // The infallible model continues after reporting a missing provider so
        // existing diagnostics on the conditional success path are preserved.
        if !self.allocation_provider(state, span, resize, false)? {
            return Ok(());
        }
        if matches!(self.allocation_policy(), HeapPolicy::Refuse) {
            self.fail(
                state,
                "HUE-M010",
                span,
                "Refuse cannot satisfy infallible allocation",
                true,
                "this scope selects std::alloc::Refuse".into(),
                "a successful allocation",
                "The provider always declines an allocation request.",
                "Use try_alloc@ and handle None, or select the hosted Heap provider.",
                vec![],
            );
            return Err(());
        }
        if self.assume_allocation_success
            && !matches!(self.allocation_policy(), HeapPolicy::HostedOrRefuse)
        {
            self.report.allocation_assumptions.push(span);
            return Ok(());
        }
        self.fail(
            state, "HUE-M010", span, "Heap allocation success cannot be proven", false,
            "the operation requires a new heap allocation".into(),
            "successful allocation or an explicit failure path",
            "The infallible operation needs an established allocation-success premise.",
            "Use try_alloc@(value) for a recoverable supported allocation, or use inline storage. The frontend can also check an explicit --assume-allocation-success premise.",
            vec![],
        );
        Ok(())
    }

    fn allocation_provider(
        &mut self,
        state: &State,
        span: Span,
        resize: bool,
        fixed_slot: bool,
    ) -> Checked<bool> {
        self.report.allocation_origin.get_or_insert(span);
        self.report.reached_resize |= resize;
        self.report.reached_deallocation |= resize;
        self.require_allocation_effect(
            state,
            span,
            if resize {
                "Heap growth may resize backing storage"
            } else {
                "This expression allocates owned heap storage"
            },
            None,
        )?;
        self.resource_permission(state, span, ResourcePermission::Allocate, None)?;
        if resize {
            self.resource_permission(state, span, ResourcePermission::Deallocate, None)?;
        }
        match self.allocation_policy() {
            HeapPolicy::Hosted | HeapPolicy::HostedOrRefuse | HeapPolicy::Refuse => {}
            HeapPolicy::SlotProvider if fixed_slot => {}
            HeapPolicy::SlotProvider => {
                self.fail(
                    state,
                    "HUE-M014",
                    span,
                    "Slot provider only supports fallible fixed-size owners",
                    false,
                    "the project has one custom fixed slot provider".into(),
                    "try_alloc@ with a self-contained payload no larger than 64 bytes",
                    "Other owned storage still needs a different allocator adapter.",
                    "Use a supported try_alloc@ payload or use inline storage for this value.",
                    vec![],
                );
                return Err(());
            }
            HeapPolicy::Missing => {
                self.fail(state, "HUE-M013", span, "Reachable allocation requires an allocator", false,
                    "the project targets a freestanding environment".into(),
                    "an allocator selected by the root project", "Freestanding targets supply no default allocator.",
                    "Use inline storage, select a hosted target, or configure an allocator once verified adapters are available.", vec![]);
                return Ok(false);
            }
            HeapPolicy::Custom(at) => {
                self.fail(state, "HUE-M014", span, "Selected allocator has no verified frontend adapter", false,
                    "the root project names a custom allocator".into(),
                    "an allocator implementation with checked allocation and deallocation effects",
                    "Custom allocator adapters are planned. An allocation-success assumption cannot establish their memory effects.",
                    "Use inline storage or the hosted default allocator in this frontend.",
                    vec![Related { span: at, message: "Allocator selected here".into() }]);
                return Ok(false);
            }
        }
        Ok(true)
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

    fn record_requirement_gap(&mut self, condition: Option<Expr>, origins: Vec<Span>) {
        if !self.proving_assertion
            && let Some(condition) = condition
            && !self
                .report
                .requirement_gaps
                .iter()
                .any(|gap| gap.condition == condition && gap.origins == origins)
        {
            self.report
                .requirement_gaps
                .push(RequirementGap { condition, origins });
        }
    }

    fn impossible_inferred_requirement(
        &mut self,
        state: &State,
        function: &Function,
        requirement: &Expr,
    ) {
        if !function.signature.inferred_requirement {
            return;
        }
        // The inferred contract itself is contradictory, regardless of the
        // feasibility of the body's abstract execution.
        let mut state = state.clone();
        state.feasible = true;
        self.fail(
            &state, "HUE-M016", requirement.span,
            "Inferred caller requirements are contradictory", true,
            "No entry state can satisfy the inferred condition and the earlier requirements".into(),
            "At least one possible entry state",
            "The inferred requirements cannot establish safety for a valid invocation.",
            "Handle the conflicting cases in the function before performing the restricted operation.",
            vec![],
        );
    }

    fn function(&mut self, function: &Function) {
        if !inline_prefix::valid_positions(function) {
            self.unsupported(&State::new(0), function.signature.declaration,
                "Keep inline prefix records in named storage and pass a typed Hue borrow. By-value arguments, returns, nested storage and foreign interfaces cannot carry a partial array.");
            return;
        }
        if function.signature.foreign.is_some()
            || function.signature.params.iter().any(|parameter| {
                matches!(&parameter.ty, Type::Record(record)
                    if record.enum_payloads.as_ref().is_some_and(Vec::is_empty))
            })
        {
            return;
        }
        if (function.signature.ret.contains_mixed_owner_enum()
            ||function.signature.params.iter().any(|p|p.ty.contains_mixed_owner_enum()))
            && (function.signature.type_params!=0||function.trait_contract.is_some()
                ||function.signature.foreign.is_some()||function.signature.ffi.is_some()){
            self.unsupported(&State::new(0),function.signature.declaration,
                "Mixed owning enum transfers require a concrete ordinary by-value function");
            return;
        }
        if function.signature.ret.contains_subset_reference()
            ||function.locals.iter().any(|p|p.ty.contains_subset_reference()&&p.ty.shared_copy_subset_pointee().is_none())
            ||function.locals.iter().any(|p|p.ty.contains_subset_reference())
                && (function.signature.type_params!=0||function.trait_contract.is_some())
            ||self.subset_read_helper&&(!subset_reference_interface(&function.signature)||function.trait_contract.is_some()){
            self.unsupported(&State::new(0),function.signature.declaration,
                "Shared enum subset references require direct concrete read-only scalar interfaces and cannot escape or be stored");
            return;
        }
        let mut initial = State::new(function.locals.len());
        initial.statics.program_entry = function.signature.starts_program;
        if function
            .signature
            .ensures
            .iter()
            .any(needs_arithmetic_terms)
        {
            initial.arithmetic_terms = Some(Vec::new());
        }
        if function
            .signature
            .params
            .iter()
            .any(|param| can_transfer_owner(&param.ty))
            && !owner_interface_supported(&function.signature)
        {
            self.unsupported(&initial, function.signature.declaration,
                "An ownership-taking interface supports independent immutable text and one ordinary reference to plain Copy data.");
            return;
        }
        let borrowed_owning = function.signature.params.iter().any(|parameter| {
            matches!(&parameter.ty, Type::Ptr { mutable: false, inner } if borrowable_owning_value(inner))
        });
        if borrowed_owning && function.signature.params.iter().filter(|parameter| {
            matches!(parameter.ty, Type::Ptr { .. } | Type::RawPtr { .. }) || text::is_text(&parameter.ty)
                || existential::uses_descriptor_parameter(&parameter.ty)
        }).count() != 1 {
            // A closed read-only scalar operation can inspect multiple shared
            // owning enum views (which may alias) and/or validated text, never
            // combine them with writable/opaque authority or return a view.
            // All synthetic roots remain externally aliasable.
            let shared_scalar = function.signature.allocation == AllocationEffect::Free
                && matches!(function.signature.ret,Type::Bool|Type::Char|Type::Int(_)|Type::CFloat(_)|Type::Unit)
                && function.signature.params.iter().all(|p| match &p.ty {
                    Type::Ptr{mutable:false,inner} => borrowable_owning_value(inner),
                    Type::String|Type::Bool|Type::Char|Type::Int(_)|Type::CFloat(_)|Type::Unit=>true,
                    _=>false,
                });
            // An independently checked opaque native resource may be used as
            // a sink while reading a unique owner's fields. It grants no typed
            // write authority or arbitrary raw-memory access; the declared
            // provider protocol must honor its effects, just like other FFI.
            let read_to_handle = matches!(function.signature.ret,Type::Bool|Type::Char|Type::Int(_)|Type::CFloat(_)|Type::Unit)
                && function.signature.permission_frame.as_ref().is_some_and(|frame| {
                    frame.handle.is_none() && frame.handle_borrows.len()==1
                    && frame.writes.is_empty() && frame.static_writes.is_empty()
                    && frame.callbacks.is_empty() && frame.spawned_callbacks.is_empty()
                    && frame.spawned_partitions.is_empty() && frame.lent_callbacks.is_empty()
                    && frame.started_callbacks.is_empty()
                    && function.signature.params.iter().enumerate().all(|(id,p)| match &p.ty {
                        Type::Ptr{mutable:false,inner} => borrowable_owning_value(inner),
                        Type::RawPtr{..} => frame.handle_borrows.iter().any(|borrow|borrow.parameter==id),
                        Type::Bool|Type::Char|Type::Int(_)|Type::CFloat(_)|Type::Unit=>true,
                        Type::Record(record) => p.ty.is_copy() && record.fields.iter().all(|field|matches!(&field.ty,Type::Bool|Type::Char|Type::Int(_)|Type::CFloat(_)|Type::Unit)),
                        _=>false,
                    })
                });
            if !shared_scalar && !read_to_handle {
                self.unsupported(&initial, function.signature.span,
                    "Multiple borrowed owning inputs need a shared scalar interface or an explicitly tracked native sink with no writable memory authority.");
                return;
            }
        }
        if !supported_pointer_parameters(&function.signature) {
            self.unsupported(&initial, function.signature.span,
                "A writable call needs one writable Copy view, two Copy slices or closed C-layout objects, or a closed object and a Copy slice, with a Disjoint precondition for their full extents, one writer with two plain scalar or supported flat float-record readers each proved disjoint from the writer, or a SamePlace or SameInstance precondition tying a writable view to one read-only view.");
            return;
        }
        let raw = raw_entries(&function.signature);
        let output = prefix::output_parameter(&function.signature);
        let output_clause = prefix::has_uninitialized_output_clause(&function.signature);
        if (output.is_some() || output_clause)
            && !output.is_some_and(|dest| induction::initializes_view(function, dest))
        {
            self.unsupported(&initial, function.signature.span,
                "An uninitialized output slice requires a zero-based loop writing every slot once and an Initialized guarantee for the full view.");
            return;
        }
        for (id, parameter) in function.signature.params.iter().enumerate() {
            let handle_borrow = function.signature.permission_frame.as_ref()
                .and_then(|frame| frame.handle_borrows.iter().find(|borrow| borrow.parameter == id));
            let value = match &parameter.ty {
                Type::RawPtr { .. } if handle_borrow.is_some() => {
                    let root = initial.allocate(parameter.span, Contents::Live(Value::Unit));
                    // Distinct abstract IDs are protocol tokens, not a
                    // claim that opaque addresses or resources are disjoint.
                    initial.roots[root].may_alias_external = true;
                    initial.roots[root].handle = Some(Box::new(ForeignHandle {
                        closer: handle_borrow.unwrap().closer,
                        loan: false,
                        borrowed: true,
                        status: HandleStatus::Live,
                    }));
                    Value::ForeignHandle(root)
                }
                Type::TraitRef(_) => existential::parameter(&mut initial, id, parameter.span),
                Type::String => text::entry(&mut initial, id, parameter.span),
                Type::Option(inner) if **inner == Type::String => {
                    Value::Maybe(Some(Box::new(PresentPayload {
                        value: text::entry(&mut initial, id, parameter.span),
                        bounds: Vec::new(),
                        absent_bounds: Vec::new(),
                        present_key: None,
                        outcome_token: None,
                    })))
                }
                Type::RawPtr { mutable, inner } if raw.as_ref().is_some_and(|entries| entries.iter().any(|entry| entry.parameter() == id)) =>
                {
                    let mut borrowed_backing = Vec::new();
                    let contents = if raw.as_ref().is_some_and(|entries| entries.contains(&RawEntry::Initialize(id))) {
                        Contents::Uninitialized(parameter.span)
                    } else {
                        let value = if private_opaque_read(&function.signature, &parameter.ty) {
                            borrowed_owner_value(&mut initial, inner, parameter.span, &mut borrowed_backing)
                        } else { unknown(inner) };
                        let Some(mut value) = value else {
                            self.unsupported(&initial, parameter.span, "The native entry needs an initialized whole-object backing.");
                            return;
                        };
                        initial.track_number(parameter.span, &mut value);
                        Contents::Live(value)
                    };
                    let root = initial.allocate(parameter.span, contents);
                    initial.roots[root].may_alias_external = true;
                    initial.roots[root].entry_parameter = std::num::NonZeroUsize::new(id + 1);
                    if private_opaque_read(&function.signature, &parameter.ty) {
                        initial.roots[root].stable_reads = true;
                        // Model all owned leaves as externally backed, borrowed
                        // from this entire object. No caller contents move into Hue.
                        for backing in borrowed_backing {
                            initial.roots[backing].entry_parameter = std::num::NonZeroUsize::new(id + 1);
                            initial.roots[backing].text_backing = Some(Box::new([Place::root(root)]));
                            initial.roots[backing].text_origin_only = true;
                        }
                    }
                    Value::RawPointer(Some(Pointer {
                        instance: None,
                        place: Place::root(root),
                        mutable: *mutable,
                        created: parameter.span,
                    }))
                }
                Type::Ptr { mutable, inner } => {
                    let target = initial.roots.len();
                    let mut borrowed_backing = Vec::new();
                    let mut contents = match inner.as_ref() {
                        Type::Slice(element)
                            if unknown(element).is_some()
                                || !*mutable && existential::is_descriptor_array(inner) =>
                        {
                            Value::AbstractArray(Number {
                                min: 0,
                                max: u64::MAX as i128,
                                symbol: Some(Symbol::Length(target)),
                            })
                        }
                        ty => match unknown(ty)
                            .or_else(|| (!*mutable && borrowable_owning_value(ty)).then(|| borrowed_owner_value(&mut initial, ty, parameter.span, &mut borrowed_backing)).flatten())
                            .or_else(|| (!*mutable).then(|| existential::fixed_array(ty)).flatten())
                        {
                            Some(value) => value,
                            None => {
                                self.unsupported(&initial, parameter.span,
                                    "Read-only pointer parameters must refer to initialized Copy data.");
                                return;
                            }
                        },
                    };
                    if parameter.ty.shared_copy_subset_pointee().is_some()
                        && !seed_copy_subset_entry(&mut initial,inner,&mut contents,parameter.span){
                        self.unsupported(&initial,parameter.span,"Invalid typed shared enum subset entry");return;
                    }
                    initial.track_number(parameter.span, &mut contents);
                    let target = initial.allocate(parameter.span, Contents::Live(contents));
                    if parameter.ty.shared_copy_subset_pointee().is_some(){
                        assert!(register_subset_reference_root(&mut initial,target,inner));
                    }
                    // A read-only borrowed string's heap address may escape as a view,
                    // but its lifetime is tied to the entire caller-owned enum.
                    for root in borrowed_backing {
                        if matches!(initial.roots[root].contents, Contents::Live(Value::AbstractArray(_))) {
                            initial.roots[root].text_backing = Some(Box::new([Place::root(target)]));
                            initial.roots[root].text_origin_only = true;
                        }
                    }
                    if output == Some(id) {
                        initial.roots[target].initialization = prefix::Initialization::Output;
                    } else if let Type::Record(record) = inner.as_ref()
                        && record.in_place()
                    {
                        initial.roots[target].initialization =
                            inline_prefix::initialization(record);
                        initial.roots[target].track_elements = true;
                    } else if !*mutable
                        && matches!(inner.as_ref(), Type::Slice(element)
                        if matches!(element.as_ref(), Type::Record(_)) && lookup::key_type(element))
                    {
                        initial.roots[target].track_elements = true;
                    }
                    initial.roots[target].stable_reads = !*mutable;
                    initial.roots[target].may_alias_external = true;
                    initial.roots[target].entry_parameter = std::num::NonZeroUsize::new(id + 1);
                    Value::Pointer(Pointer {
                        instance: None,
                        place: Place::root(target),
                        mutable: *mutable,
                        created: parameter.span,
                    })
                }
                ty => match boundary_value(&mut initial, ty, parameter.span) {
                    Some(Value::Int(mut number)) => {
                        number.symbol = Some(Symbol::Parameter(id));
                        Value::Int(number)
                    }
                    Some(Value::OpaqueCopy(None)) => Value::OpaqueCopy(Some(
                        initial.allocate(parameter.span, Contents::Live(Value::Unit)),
                    )),
                    Some(value) if can_transfer_owner(ty) => {
                        let mut owned = Vec::new();
                        owned_roots(&initial, &value, &mut owned);
                        for root in owned {
                            initial.roots[root].may_alias_external = true;
                            if function.signature.ffi.is_none() && function.signature.foreign.is_none() {
                                initial.roots[root].owned_parameter = Some(id);
                            }
                            // Trusted native ownership transfer explicitly grants an
                            // entire unique owner graph. Keep its footprint relative
                            // to that parameter rather than labeling it unknown.
                            if ty.is_opaque_owner_transfer() && function.signature.ffi.as_ref()
                                .is_some_and(|ffi| ffi.export && ffi.trusted_caller) {
                                initial.roots[root].entry_parameter = std::num::NonZeroUsize::new(id + 1);
                            }
                        }
                        value
                    }
                    Some(value) => value,
                    None => {
                        self.unsupported(&initial, parameter.span,
                            if matches!(ty, Type::Function { .. }) {
                                    "Function parameters need a verified callback target or an abstract callback contract. Use a locally resolved function value."
                                } else {
                                    "Passing this ownership or pointer shape requires additional verified effects."
                                });
                        return;
                    }
                },
            };
            let mut value=value;
            if parameter.ty.direct_copy_subset().is_some()
                && !seed_copy_subset_entry(&mut initial,&parameter.ty,&mut value,parameter.span){
                self.unsupported(&initial,parameter.span,"Invalid typed enum subset entry");return;
            }
            initial.bind(id, parameter.span, Contents::Live(value));
            invariants::entry(&mut initial, id, &parameter.ty);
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
            let Ok(value) = self.eval_proof(&mut initial, requirement) else {
                return;
            };
            match value {
                Value::Bool(Some(false)) => {
                    self.impossible_inferred_requirement(&initial, function, requirement);
                    return;
                }
                Value::Bool(Some(true)) => {
                    if raw.is_none() && output.is_none() && !function.signature.inferred_requirement
                    {
                        self.prove("HUE-L001", requirement.span);
                    }
                }
                Value::Bool(None) => initial.feasible = false,
                _ => unreachable!("contract expression is typed as bool"),
            }
            if !self.assume(&mut initial, requirement, true) {
                self.impossible_inferred_requirement(&initial, function, requirement);
                return;
            }
        }
        initial.disjoint_entry_views = disjoint_entry_pairs(&function.signature);
        if let Some(pair) = identity::entry_pair(&function.signature) {
            pair.install(&mut initial);
        }
        if !function.signature.ensures.is_empty() {
            if self
                .snapshot_entry_elements(&mut initial, &function.signature)
                .is_err()
            {
                return;
            }
            initial.snapshot_parameters(&function.signature);
            if self
                .install_write_limits(&initial, &function.signature)
                .is_err()
            {
                return;
            }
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
            self.allocator = block.allocator;
            self.report.states = 1;
            if self.instructions(&mut initial, &block.instructions).is_ok()
                && let Ok(value) = self.eval(&mut initial, result)
            {
                self.return_value(&mut initial, function, result, value);
            }
            return;
        }
        // A guarded separation requirement can authorize a second store
        // only on one control-flow edge. Split once, while all operands
        // still denote their checked entry values. Keep *both* paths,
        // including the one on which the slots may coincide. No predicate
        // is re-evaluated against mutated storage. Bound the cost to two
        // initial states regardless of the number of declarations.
        let mut queue = VecDeque::new();
        for clause in &function.signature.requires {
            let ExprKind::Binary(BinOp::Or, guard, distinct) = &clause.kind else {
                continue;
            };
            if !matches!(&distinct.kind, ExprKind::Binary(BinOp::Ne, a, _) if matches!(a.ty, Type::Int(_)))
                || peek_bool(&initial, guard).is_some()
                || peek_bool(&initial, distinct).is_some()
            {
                continue;
            }
            let mut bypass = initial.clone();
            let mut active = initial.clone();
            if self.assume(&mut bypass, guard, true)
                && self.assume(&mut active, guard, false)
                && self.assume(&mut active, distinct, true)
                && active.distinct.len() > initial.distinct.len()
            {
                queue.push_back((0, bypass));
                initial = active;
                break;
            }
        }
        queue.push_back((0, initial));
        let mut visited = vec![Vec::<State>::new(); function.blocks.len()];
        let mut branches = vec![branches::Observation::default(); function.blocks.len()];
        while let Some((id, mut state)) = queue.pop_front() {
            if let Some(paths) = &mut self.write_paths {
                paths.block = id;
            }
            self.allocator = function.blocks[id].allocator;
            state.compact();
            if induction::widen_local_owner_loop(function,id,&mut state) {
                // Only the conservative widened header feeds the ordinary
                // verifier and branch optimizer; no concrete iteration facts.
                if let Some(observer)=&mut self.range_observer { observer.exclude_header(id); }
            }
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
            let transition = if let Some(transition) =
                induction::summarize_data_stack_fill(self,function,id,&mut state,&mut branches[id])
                .or_else(||induction::summarize_filter(self, function, id, &mut state, &mut branches))
            {
                // The filtered-compaction summary has not yet opted into
                // publishing operand evidence across its synthesized paths.
                self.range_observer = None;
                Some(transition)
            } else {
                let transition = induction::summarize(self, function, id, &mut state, &mut branches[id]);
                if transition.is_some() && let Some(observer) = &mut self.range_observer {
                    observer.exclude_header(id);
                }
                transition
            };
            if let Some(transition) = transition {
                // The loop proof can summarize writes outside this block.
                self.write_paths = None;
                if let induction::Transition::Exit(next) = transition {
                    queue.push_back((next, state));
                }
                continue;
            }
            let block = &function.blocks[id];
            if self.instructions(&mut state, &block.instructions).is_err() {
                continue;
            }
            match &block.end {
                Terminator::Goto(next) => queue.push_back((*next, state)),
                Terminator::Branch { condition, yes, no } => {
                    if let Some((operation, negated)) = growth::condition(condition) {
                        let paths = match operation {
                            growth::Growth::Push(array, item) => {
                                self.try_push(state, array, item, condition.span)
                            }
                            growth::Growth::Append(owner, suffix) => {
                                self.try_append_string(state, owner, suffix, condition.span)
                            }
                            growth::Growth::MapInsert(arguments) => {
                                self.try_insert_hash_map(state, arguments, condition.span)
                            }
                        };
                        match paths {
                            Ok(paths) => {
                                let known = paths.known().map(|success| success != negated);
                                branches[id].observe(known);
                                let (success, failure) =
                                    if negated { (*no, *yes) } else { (*yes, *no) };
                                if let Some(state) = paths.success {
                                    queue.push_back((success, state));
                                }
                                if let Some(state) = paths.failure {
                                    queue.push_back((failure, state));
                                }
                            }
                            Err(()) => branches[id].observe(None),
                        }
                        continue;
                    }
                    let known = self.enqueue_branch(state, condition, *yes, *no, &mut queue);
                    branches[id].observe(known);
                }
                Terminator::Return(result) => {
                    if let Ok(value) = self.eval(&mut state, result) {
                        self.return_value(&mut state, function, result, value);
                    }
                }
                Terminator::RequirementFailed => {}
                Terminator::Unreachable => {
                    self.unsupported(
                        &state,
                        function.signature.span,
                        "Control flow arrives at a block without a valid exit.",
                    );
                }
            }
        }
        if self.report.diagnostics.is_empty()
            && self.report.allocation_assumptions.is_empty()
            && self.report.local_trust.is_empty()
            && self.report.unchecked_bounds.is_empty()
            && !self.report.assumes_foreign_contracts
        {
            self.report.proven_branches = branches
                .into_iter()
                .enumerate()
                .filter_map(|(block, observation)| observation.finish(function, block))
                .collect();
        }
    }
}
impl Checker<'_> {
    /// A checked call's result exists only on the edge that evaluated it.
    /// Split lazy conditions that have effects in evaluation order.
    /// Each skipped or evaluated edge retains its own storage and facts.
    /// Pure conjunctions retain the existing cheaper comparison path.
    fn enqueue_branch(
        &mut self,
        mut state: State,
        mut condition: &Expr,
        yes: usize,
        no: usize,
        queue: &mut VecDeque<(usize, State)>,
    ) -> Option<bool> {
        let can_reuse = is_read_only(condition);
        if self.stage.is_none()
            && matches!(
                condition.kind,
                ExprKind::Binary(BinOp::And | BinOp::Or, ..) | ExprKind::Not(_)
            )
            && (!can_reuse
                || self.track_statics
                    && expression_may_write_statics(condition,self.signatures))
        {
            let mut budget = MAX_FUNCTION_STATES;
            let mut outcomes = Vec::new();
            if self
                .lazy_branch_paths(state, condition, &mut budget, &mut outcomes)
                .is_err()
            {
                return None;
            }
            let mut seen = 0u8;
            for (truth, path) in outcomes {
                seen |= if truth { 2 } else { 1 };
                queue.push_back((if truth { yes } else { no }, path));
            }
            return match seen {
                1 => Some(false),
                2 => Some(true),
                _ => None,
            };
        }

        let split = can_reuse
            && self.stage.is_none()
            && matches!(condition.kind, ExprKind::Binary(BinOp::And, ..))
            && !expression_has_no_calls(condition);
        let mut pending = Vec::new();
        let mut known = Some(true);
        loop {
            if split {
                while let ExprKind::Binary(BinOp::And, left, right) = &condition.kind {
                    pending.push(right.as_ref());
                    condition = left;
                }
            }
            if can_reuse
                && matches!(&condition.kind,
                    ExprKind::Binary(BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, left, right)
                    if [left, right].iter().any(|expr|
                        matches!(expr.kind, ExprKind::Binary(BinOp::Add | BinOp::Sub, ..))))
            {
                state.arithmetic_terms.get_or_insert_with(Vec::new);
            }
            let mut comparison = None;
            let Ok(Value::Bool(value)) = self.eval_branch(&mut state, condition, &mut comparison)
            else {
                return None;
            };
            if value.is_none() {
                state.feasible = false;
                known = None;
            }
            let mut possible = |path: &mut State, truth| {
                if !can_reuse {
                    true
                } else if let Some((op, left, right)) = &comparison {
                    assume_order(path, *op, left, right, truth)
                } else if !self.track_statics || !expression_may_write_statics(condition,self.signatures) {
                    self.assume(path, condition, truth)
                } else { true }
            };
            if value != Some(true) {
                let mut failed = state.clone();
                if possible(&mut failed, false) {
                    queue.push_back((no, failed));
                }
            }
            if value == Some(false) {
                return Some(false);
            }
            if !possible(&mut state, true) {
                return None;
            }
            let Some(next) = pending.pop() else {
                queue.push_back((yes, state));
                return known;
            };
            condition = next;
        }
    }

    fn lazy_branch_paths(
        &mut self,
        mut state: State,
        condition: &Expr,
        budget: &mut usize,
        out: &mut Vec<(bool, State)>,
    ) -> Checked<()> {
        if *budget == 0 || out.len() >= MAX_BLOCK_STATES {
            self.fail(&state,"HUE-M091",condition.span,"Lazy Boolean verification budget exhausted",false,
                "too many conditional evaluation paths".into(),"a bounded set of evaluated Boolean paths",
                "The checker must preserve every possible short-circuit state rather than merge away effects.",
                "Split this condition into several explicit branches.",vec![]);
            return Err(());
        }
        *budget -= 1;
        match &condition.kind {
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), left, right) => {
                let needed = *op == BinOp::And;
                let mut left_paths = Vec::new();
                self.lazy_branch_paths(state, left, budget, &mut left_paths)?;
                for (truth, path) in left_paths {
                    if truth == needed {
                        self.lazy_branch_paths(path, right, budget, out)?;
                    } else {
                        if out.len() >= MAX_BLOCK_STATES {
                            self.fail(&path,"HUE-M091",condition.span,"Lazy Boolean verification budget exhausted",false,"too many conditional evaluation paths".into(),"a bounded set of evaluated Boolean paths","The checker must preserve every possible short-circuit state rather than merge away effects.","Split this condition into several explicit branches.",vec![]);
                            return Err(());
                        }
                        out.push((truth, path));
                    }
                }
                return Ok(());
            }
            ExprKind::Not(inner) => {
                let mut paths = Vec::new();
                self.lazy_branch_paths(state, inner, budget, &mut paths)?;
                for (truth, path) in paths {
                    if out.len() >= MAX_BLOCK_STATES {
                        self.fail(&path,"HUE-M091",condition.span,"Lazy Boolean verification budget exhausted",false,"too many conditional evaluation paths".into(),"a bounded set of evaluated Boolean paths","The checker must preserve every possible short-circuit state rather than merge away effects.","Split this condition into several explicit branches.",vec![]);
                        return Err(());
                    }
                    out.push((!truth, path));
                }
                return Ok(());
            }
            _ => {}
        }
        let can_reuse = is_read_only(condition);
        if can_reuse
            && matches!(&condition.kind,ExprKind::Binary(BinOp::Lt|BinOp::Le|BinOp::Gt|BinOp::Ge,left,right)if [left,right].iter().any(|expr|matches!(expr.kind,ExprKind::Binary(BinOp::Add|BinOp::Sub,..))))
        {
            state.arithmetic_terms.get_or_insert_with(Vec::new);
        }
        let mut comparison = None;
        let Value::Bool(value) = self.eval_branch(&mut state, condition, &mut comparison)? else {
            unreachable!()
        };
        if value.is_none() {
            state.feasible = false;
        }
        for truth in [false, true] {
            if value == Some(!truth) {
                continue;
            }
            let mut path = state.clone();
            let possible = if !can_reuse {
                true
            } else if let Some((op, left, right)) = &comparison {
                assume_order(&mut path, *op, left, right, truth)
            } else if !expression_may_write_statics(condition, self.signatures) {
                self.assume(&mut path, condition, truth)
            } else {
                true
            };
            if possible {
                if out.len() >= MAX_BLOCK_STATES {
                    self.fail(&path,"HUE-M091",condition.span,"Lazy Boolean verification budget exhausted",false,"too many conditional evaluation paths".into(),"a bounded set of evaluated Boolean paths","The checker must preserve every possible short-circuit state rather than merge away effects.","Split this condition into several explicit branches.",vec![]);
                    return Err(());
                }
                out.push((truth, path));
            }
        }
        Ok(())
    }

    fn local_place(&mut self, state: &State, id: usize, span: Span) -> Checked<Place> {
        if let Some(root) = local_root(state, id) {
            return Ok(Place::root(root));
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

    fn new_copy_array(&mut self,state:&mut State,ty:&Type,mut length:Number,at:Span)->Checked<Value>{
        let originally_empty=length.max==0;
        let Type::Option(array) = ty else { unreachable!() };
        let Type::HeapArray(item) = array.as_ref() else { unreachable!() };
        let layout = crate::layout::value(item).filter(|l| l.size > 0 && l.align <= 16);
        if !can_transfer_owner(array) || layout.is_none() {
            self.unsupported(state, at, "Copy element must have an independently transferable closed nonempty native value");
            return Err(());
        }
        let size = layout.unwrap().size as i128;
        let limit = if matches!(self.allocation_policy(), HeapPolicy::SlotProvider) {
            crate::ir::CUSTOM_SLOT_BYTES as i128 / size
        } else { i64::MAX as i128 / size };
        if length.min > limit { return Ok(Value::None); }
        if length.max > 0 && matches!(self.allocation_policy(), HeapPolicy::Refuse) {
            if length.min > 0 { return Ok(Value::None); }
            length = Number::exact(0);
        } else if length.max > 0 {
            if !self.allocation_provider(state, at, false, true)? { return Err(()); }
            if length.max > limit { length.max = limit; length.symbol = None; }
        }
        let capacity = length.singleton().and_then(|n| usize::try_from(n).ok())
            .and_then(|n| n.checked_add(1)).and_then(std::num::NonZeroUsize::new);
        let empty = originally_empty;
        // Preserve an identity for the successful allocation's dynamic length.
        // Otherwise two reads of a computed count (e.g. n*2) have only equal
        // intervals, not an equality proof, and even its full initialized view
        // cannot establish Disjoint against another independent allocation.
        let mut tracked = Value::Int(length);
        state.track_number(at, &mut tracked);
        let Value::Int(length) = tracked else { unreachable!() };
        let root = state.heap(at, Value::AbstractArray(length));
        state.roots[root].growable_capacity = capacity;
        Ok(if empty { Value::Some(Box::new(Value::Owned(root))) } else { maybe_owner(root) })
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
            Contents::Live(_)
                if storage.initialization == prefix::Initialization::Prefix
                    && place.window.is_none()
                    && place.selectors.is_empty() =>
            {
                (
                    "HUE-M002",
                    "A whole-array read requires every slot to be initialized",
                    storage.created,
                    "Only a prefix of this array was initialized",
                )
            }
            Contents::Live(value) => {
                if !place.variant_is_live(state) {
                    self.unsupported(state, span, "Borrowed enum payload is no longer proven active. Obtain a fresh reference after checking its tag.");
                    return Err(());
                }
                if let Some(backing) = &storage.text_backing {
                    for source in backing {
                        self.live_storage(state, source, span, created)?;
                    }
                }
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
            if code == "HUE-M002" {
                "The target storage exists, but it has no initialized value on this path."
            } else if created.is_some() {
                "This pointer still targets the original storage."
            } else {
                "There is no initialized value at this storage location."
            },
            if code == "HUE-M002" {
                "Initialize the target binding before accessing it through the pointer or reference."
            } else if created.is_some() {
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
        if inline_prefix::in_place(ty) {
            self.unsupported(
                state,
                span,
                "An inline buffer stays in place. Borrow it or copy a checked range.",
            );
            return Err(());
        }
        for selector in &place.selectors {
            if selector.tag == Some(OPTION_PAYLOAD_TAG) && let Value::Some(payload) = value {
                value = payload;
                continue;
            }
            if let (Some(index), Value::Array(elements) | Value::Record(elements)) =
                (selector.exact(), value)
            {
                let Some(element) = elements.get(index) else {
                    self.fail(
                        state, "HUE-M001", span, "Stored projection is outside the current object",
                        true, format!("index {index} with length {}", elements.len()),
                        "a projection inside the live object",
                        "The stored index does not name an element of this object.",
                        "Create a fresh pointer from the current object and prove its index in bounds.",
                        vec![Related { span: state.roots[place.root].created, message: "Storage originated here".into() }],
                    );
                    return Err(());
                };
                value = element;
                continue;
            }
            if matches!(ty, Type::TraitRef(_)) {
                return self.inspect_trait_selection(state, place, value, None, span);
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
        if let Value::ForeignHandle(root) = *value
            && let HandleStatus::Released(release) =
                state.roots[root].handle.as_ref().unwrap().status
        {
            self.fail(
                state,
                "HUE-F014",
                span,
                "C handle was used after release",
                true,
                "this copy refers to the released C resource".into(),
                "a C handle that has not been released",
                "Release invalidates every copy, including for copying or comparing the address.",
                "Move the use before close, or acquire a new handle.",
                vec![
                    Related {
                        span: state.roots[root].created,
                        message: "Handle acquired here".into(),
                    },
                    Related {
                        span: release,
                        message: "Handle released here".into(),
                    },
                ],
            );
            return Err(());
        }
        Ok(state.with_range(value.clone()))
    }

    fn place(&mut self, state: &mut State, expr: &Expr, writing: bool) -> Checked<Place> {
        match &expr.kind {
            ExprKind::Local(id) => self.local_place(state, *id, expr.span),
            ExprKind::Static(definition) => self.static_place(state, definition, expr.span),
            ExprKind::Deref(base) => self.deref_place(state, base, expr.span, writing),
            ExprKind::Inner(base) if !writing && matches!(&base.kind, ExprKind::Deref(pointer)
                if matches!(pointer.ty, Type::Ptr { mutable: false, .. })) => {
                let mut place = self.place(state, base, false)?;
                if place.window.is_some() || place.variant_guard().is_some() || place.selectors.iter().any(|s| s.exact().is_none()) {
                    self.unsupported(state, expr.span, "Optional payload borrowing requires a shared exact option field.");
                    return Err(());
                }
                if !matches!(self.inspect_place(state, &place, &base.ty, expr.span)?, Value::Some(_)) {
                    self.fail(state, "HUE-M006", expr.span, "Optional payload must be present", false,
                        String::new(), "a proven Some option", "The optional payload may be absent.",
                        "Check the option before taking its payload reference.", vec![]);
                    return Err(());
                }
                self.record_read(state, &place, expr.span, None)?;
                self.prove("HUE-M006", expr.span);
                place.selectors.push(Selector { first: 0, last: 0, tag: Some(OPTION_PAYLOAD_TAG) });
                Ok(place)
            }
            ExprKind::Field(base, field) => {
                if let Type::Record(record) = &base.ty
                    && let Some(variants) = &record.enum_payloads
                {
                    // This stage permits only a shared, root-union projection.
                    // The retained tag guard is checked again on every access.
                    if !writing && base.ty.needs_drop() && *field != 0
                        && matches!(&base.kind, ExprKind::Deref(pointer) if matches!(pointer.ty, Type::Ptr { mutable: false, .. }))
                        && let Some(tag) = variants.iter().position(|entry| *entry == Some(*field))
                    {
                        let mut place = self.place(state, base, false)?;
                        if place.selectors.is_empty() && place.window.is_none() && place.variant_guard().is_none() {
                            let Value::Record(fields) = self.inspect_place(state, &place, &base.ty, expr.span)? else { unreachable!() };
                            let Value::Int(discriminant) = &fields[0] else { unreachable!() };
                            self.require_variant(state, discriminant, tag, &expr.ty, expr.span)?;
                            self.record_read(state, &place, expr.span, None)?;
                            place.selectors.push(Selector { first: *field, last: *field, tag: Some(tag) });
                            return Ok(place);
                        }
                    }
                    self.unsupported(state, expr.span, "Enum payload borrowing requires a proven shared root variant; mutable and nested projections are not supported.");
                    return Err(());
                }
                let mut place = self.place(state, base, writing)?;
                place.selectors.push(Selector::at(*field));
                Ok(place)
            }
            ExprKind::Index(base, index) => self
                .index_place(state, expr, base, index, writing)
                .map(|(place, _)| place),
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
    ) -> Checked<(Place, Number)> {
        let partial = prefix::view(state, base);
        let needs_prefix = partial.is_some() || inline_prefix::data(base).is_some();
        let (mut place, len) = match partial {
            Some(view) => view,
            None => self.array_place(state, base, writing)?,
        };
        let Value::Int(index_value) = self.eval(state, index)? else {
            unreachable!()
        };
        if index_value.min < 0 || !state.strictly_less(&index_value, &len) {
            let lower = expression_name(index, self.locals);
            let array = expression_name(base, self.locals);
            if needs_prefix {
                self.fail(state, "HUE-M002", expr.span, "Index is not proven inside the initialized prefix",
                    state.less_or_equal(&len, &index_value),
                    describe_number(&format!("initialized elements of {array}"), &len),
                    &format!("0 <= {lower} and {lower} < initialized count"),
                    "The fixed capacity does not establish a value in every slot.",
                    "Guard the index with the initialized count, or index a view of the initialized prefix.",
                    inline_prefix::data(base).map(|p| Related { span: p.span, message: "Initialized prefix declared here".into() }).into_iter().collect());
                return Err(());
            }
            let mut required = format!("0 <= {lower} and {lower} < {array}.len()");
            if let Some(length) = len.singleton() {
                required.push_str(&format!(". {}", valid_indices(length)));
            }
            let known = format!(
                "{}; {}",
                describe_number(&lower, &index_value),
                describe_number(&format!("{array}.len()"), &len),
            );
            let invalid = len.singleton() == Some(0)
                || index_value.max < 0
                || state.less_or_equal(&len, &index_value);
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
            let storage = if place.window.is_some() {
                history.push(Related {
                    span: state.roots[place.root].created,
                    message: "Backing storage originated here".into(),
                });
                "slice"
            } else {
                array_kind(&base.ty, state.roots[place.root].heap)
            };
            let (message, reason, mut help) = if invalid {
                let message = index_value.singleton().map_or_else(
                    || format!("Index range is outside the {storage}'s bounds"),
                    |index| format!("Index {index} is outside the {storage}'s bounds"),
                );
                let help = if index_value.max < 0 {
                    "Choose a nonnegative index by correcting the calculation or input.".into()
                } else {
                    match storage {
                        "fixed array" => "Use a valid index, or increase the declared array length and supply the additional elements.",
                        "growable array" => "Use a valid index, or grow the owning array to include this element before accessing it. Recreate any views after growth.",
                        "data-stack array" => "Use an index in the initialized prefix, or append the missing elements within the reserved capacity first.",
                        _ => "Use a valid index or pass a view that includes the intended element.",
                    }.into()
                };
                (
                    message,
                    "The known index values cannot select an element on this path.",
                    help,
                )
            } else {
                let help = if index_value.min >= 0 && state.less_or_equal(&index_value, &len) {
                    format!(
                        "The proven bound permits equality. A slice can end at {array}.len(), but reading an element requires {lower} < {array}.len()."
                    )
                } else if !matches!(index.kind, ExprKind::Local(_) | ExprKind::Int(_)) {
                    "Bind the index expression to a local, prove that value is in bounds, and use the same value for the access.".into()
                } else if let Some(predicate) =
                    index_guard(&index.ty, &lower, &array, &index_value, &len, state)
                {
                    format!(
                        "Guard with `if {predicate}` and handle the failing case. For a lookup API, returning Option<{}> can represent absence.\nIf the guard uses only caller inputs, add `req: [{predicate}]` to make the caller prove it.",
                        expr.ty
                    )
                } else {
                    format!(
                        "Use usize for `{lower}` at its source, updating its function signature and callers if it is an input.\nWith a usize index, guard with `if {lower} < {array}.len()` and handle absence, or require that bound from the caller."
                    )
                };
                (
                    "Array access cannot be proven in bounds".into(),
                    "No dominating condition or contract establishes every required bound for this array and index.",
                    help,
                )
            };
            if let Some(span) = self.index_call_origin(state, index) {
                if !invalid {
                    help.push_str("\nIf the call supplies the index, add an `ens: [...]` guarantee that proves its returned index is in bounds for the array argument.");
                }
                history.push(Related {
                    span,
                    message: "Call contributing to the index value".into(),
                });
            }
            self.fail(
                state, "HUE-M001", expr.span, &message, invalid, known, &required, reason, &help,
                history,
            );
            if !invalid && !self.proving_assertion {
                let exact = self
                    .constant_requirement_index(state, index, &index_value)
                    .map(|value| inference::constant_index(index, value));
                self.record_requirement_gap(
                    inference::bounds_condition(base, exact.as_ref().unwrap_or(index), expr.span),
                    vec![expr.span],
                );
            }
            return Err(());
        }
        self.prove("HUE-M001", expr.span);
        let index_value = Number {
            max: index_value.max.min(len.max - 1),
            ..index_value
        };
        let backing_index = match place.window.take() {
            Some(window) => add_offsets(state.narrowed(&window.start), &index_value),
            None => index_value,
        };
        place.selectors.push(Selector::from_number(&backing_index));
        Ok((place, backing_index))
    }

    fn constant_requirement_index(
        &self,
        state: &State,
        expr: &Expr,
        number: &Number,
    ) -> Option<u128> {
        // Avoid turning a fact from an unresolved branch into an unconditional
        // constant requirement. Mutable bindings keep their existing rules.
        let stable = match expr.kind {
            ExprKind::Local(id) => !self.locals.get(id)?.mutable,
            ExprKind::Binary(..) | ExprKind::Neg(_) => is_read_only(expr),
            _ => false,
        };
        if !state.feasible || expr.ty != Type::USIZE || !stable {
            return None;
        }
        u128::try_from(number.singleton()?).ok()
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
                instance: None,
                place: Place::root(root),
                mutable: true,
                created: base.span,
            }
        } else {
            self.pointer_value(state, base, span, false)?
        };
        self.check_pointer_permission(state, &pointer, writing, span)?;
        self.live_storage(state, &pointer.place, span, Some(pointer.created))?;
        if let Some(ty)=base.ty.shared_copy_subset_pointee(){
            if writing||pointer.mutable||!subset_reference_root(state,&pointer.place,ty){
                self.unsupported(state,span,"Shared enum subset dereference needs its live exact storage and current allowed tag");return Err(());
            }
        }
        Ok(pointer.place)
    }

    fn pointer_value(
        &mut self,
        state: &mut State,
        expr: &Expr,
        span: Span,
        initializing: bool,
    ) -> Checked<Pointer> {
        match self.eval(state, expr)? {
            Value::Pointer(pointer) | Value::RawPointer(Some(pointer)) => Ok(pointer),
            Value::ForeignHandle(id) => {
                let handle = state.roots[id].handle.as_ref().unwrap();
                if handle.loan && handle.status == HandleStatus::Live && !initializing {
                    return Ok(Pointer { instance: None, place: Place::root(id), mutable: true, created: expr.span });
                }
                self.fail(
                    state, "HUE-F014", span, "Opaque C handle cannot be dereferenced", false,
                    "the pointer is a C resource identity, not tracked Hue storage".into(),
                    "a reference or a raw pointer with verified Hue-accessible provenance",
                    "A live C handle does not prove layout, alignment, bounds, or initialization for a Hue access.",
                    "Use the declared C handle interface instead of dereferencing or converting the handle.",
                    vec![Related { span: state.roots[id].created, message: "C handle acquired here".into() }],
                );
                Err(())
            }
            Value::RawPointer(None) => {
                let origin =
                    observed_root(state, expr).map_or(expr.span, |root| state.roots[root].created);
                self.fail(
                    state, "HUE-M021", span, "Raw pointer access lacks verified provenance", false,
                    "the raw address has no tracked storage identity at this point".into(),
                    if initializing { "a live, uninitialized, aligned and writable object of the required type" }
                    else { "a live, initialized, aligned object of the required type and permission" },
                    "A non-null address alone cannot establish provenance, bounds, or lifetime.",
                    "Keep the originating place or a verified reference in scope. Create the raw pointer from that place, or use a supported foreign contract for foreign storage.",
                    vec![Related { span: origin, message: "Raw address supplied here".into() }],
                );
                Err(())
            }
            _ => unreachable!("typed pointer operation requires a reference or raw pointer"),
        }
    }

    fn check_pointer_permission(
        &mut self,
        state: &State,
        pointer: &Pointer,
        writing: bool,
        span: Span,
    ) -> Checked<()> {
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
                "Create a writable reference with &mut or raw pointer with ^mut from a writable place.",
                vec![Related {
                    span: pointer.created,
                    message: "Pointer created here".into(),
                }],
            );
            return Err(());
        }
        Ok(())
    }

    fn initialize_place(
        &mut self,
        state: &mut State,
        pointer: &Pointer,
        mut value: Value,
        span: Span,
        callee: Option<Span>,
    ) -> Checked<()> {
        self.check_handle_local(state, &value, span)?;
        self.check_pointer_permission(state, pointer, true, span)?;
        let place = &pointer.place;
        let storage = &state.roots[place.root];
        if !place.selectors.is_empty() || place.window.is_some() {
            self.unsupported(
                state,
                span,
                "Raw initialization requires a whole storage object.",
            );
            return Err(());
        }
        match storage.contents {
            Contents::Uninitialized(_) => {}
            Contents::Invalid(..) => {
                self.live_storage(state, place, span, Some(pointer.created))?;
                unreachable!();
            }
            Contents::Live(_) => {
                self.fail(
                    state, "HUE-M022", span, "Raw initialization would overwrite an initialized object", true,
                    "the tracked object already contains a live value".into(),
                    "live, uninitialized storage",
                    "The initialization operation creates the object's first value.",
                    "Use a checked assignment through a writable reference to replace the current value.",
                    vec![Related { span: pointer.created, message: "Raw pointer created here".into() },
                         Related { span: storage.last_write.unwrap_or(storage.created), message: "Object initialized here".into() }],
                );
                return Err(());
            }
        }
        self.record_write(state, place, span, callee)?;
        state.track_number(span, &mut value);
        state.roots[place.root].contents = Contents::Live(value);
        state.roots[place.root].last_write = Some(span);
        self.prove("HUE-M022", span);
        Ok(())
    }

    fn array_place(
        &mut self,
        state: &mut State,
        expr: &Expr,
        writing: bool,
    ) -> Checked<(Place, Number)> {
        if let Some(p) = inline_prefix::data(expr) {
            return self.inline_view(state, expr, writing, p);
        }
        let mut place = match expr.ty {
            Type::Ptr { .. } => self.deref_place(state, expr, expr.span, writing)?,
            _ => self.place(state, expr, writing)?,
        };
        self.live_storage(state, &place, expr.span, None)?;
        let mut value = peek_place(state, &place);
        if let Some(Value::Owned(root)) = value {
            place = Place::root(*root);
            value = Some(self.live_storage(state, &place, expr.span, None)?);
        }
        let len = match value.and_then(|backing| place.extent(state, backing)) {
            Some(len) => len,
            None if value.is_none()
                && let Some(Value::AbstractArray(len)) = unknown(&expr.ty) =>
            {
                len
            }
            None => {
                self.unsupported(
                    state,
                    expr.span,
                    "Array identity and length are unavailable.",
                );
                return Err(());
            }
        };
        Ok((place, len))
    }

    fn simd_borrow(
        &mut self,
        state: &mut State,
        mut pointer: Pointer,
        lane: &Type,
        n: usize,
        mutable: bool,
        span: Span,
    ) -> Checked<Value> {
        pointer.mutable = pointer.mutable && mutable;
        self.check_pointer_permission(state, &pointer, mutable, span)?;
        self.live_storage(state, &pointer.place, span, Some(pointer.created))?;
        if let Some(value) = peek_place_mut(state, &pointer.place) {
            if matches!(value, Value::OpaqueCopy(_)) {
                *value = Value::Array(vec![unknown(lane).ok_or(())?; n]);
            }
            if matches!(value,Value::Array(v) if v.len()==n) {
                return Ok(Value::Pointer(pointer));
            }
        }
        self.unsupported(
            state,
            span,
            "SIMD array backing identity or initialized lane payload is unavailable.",
        );
        Err(())
    }
    fn simd_bytes(&mut self,state:&mut State,encode:bool,order:crate::ir::SimdByteOrder,args:&[Expr],expr:&Expr)->Checked<Value>{
        use crate::ir::SimdByteOrder;
        let input=self.eval(state,&args[0])?;
        let (Type::Simd(src,n)|Type::Inline(src,n))=&args[0].ty else{return Err(());};
        let (Type::Simd(dst,m)|Type::Inline(dst,m))=&expr.ty else{return Err(());};
        let (numeric,lanes)=if encode{(src.as_ref(),*n)}else{(dst.as_ref(),*m)};
        let width=match numeric{Type::Int(i)=>usize::from(i.bits/8),Type::CFloat(w)=>usize::from(*w/8),_=>return Err(())};
        // Native order is target-dependent; do not publish host-derived byte
        // facts for a relocatable/external target. Byte-width identity is safe.
        let known_order=order!=SimdByteOrder::Native||width==1;
        let values=if let Value::Array(v)=input{v}else{vec![unknown(src).ok_or(())?;*n]};
        let bits=|v:&Value|match v{Value::Int(x)=>state.narrowed(x).singleton().map(|v|v as u64),Value::ForeignFloat(b)=>*b,_=>None};
        let mut out=Vec::new();
        let byte_shift=|i:usize|if order==SimdByteOrder::Big{(width-1-i)*8}else{i*8};
        if encode{
            for v in values.iter(){let raw=bits(v).filter(|_|known_order);for i in 0..width{out.push(if let Some(b)=raw{Value::Int(Number::exact(((b>>byte_shift(i))&255) as i128))}else{unknown(dst).ok_or(())?});}}
        }else{
            for lane in 0..lanes{
                let mut raw=Some(0u64);
                for j in 0..width{raw=raw.zip(bits(&values[lane*width+j])).map(|(a,b)|a|((b&255)<<byte_shift(j)));}
                let raw=raw.filter(|_|known_order);
                out.push(match (numeric,raw){(Type::CFloat(_),v)=>Value::ForeignFloat(v),(Type::Int(i),Some(v))=>{let signed=i.signed && (v & (1u64<<(i.bits-1)))!=0;Value::Int(Number::exact(if signed{v as i128-(1i128<<i.bits)}else{v as i128}))},_=>unknown(dst).ok_or(())?});
            }
        }
        Ok(Value::Array(out))
    }

    fn simd_cast(
        &mut self,
        state: &mut State,
        op: crate::ir::SimdOp,
        args: &[Expr],
        expr: &Expr,
    ) -> Checked<Value> {
        use crate::ir::SimdOp;
        let input = self.eval(state, &args[0])?;
        if op == SimdOp::MaskToSimd {
            let Type::Simd(_, n) = &expr.ty else {
                return Err(());
            };
            let lanes = if let Value::Array(lanes) = input {
                lanes
            } else {
                vec![Value::Bool(None); *n]
            };
            return Ok(Value::Array(
                lanes
                    .into_iter()
                    .map(|v| {
                        Value::Int(match v {
                            Value::Bool(Some(true)) => Number::exact(-1),
                            Value::Bool(Some(false)) => Number::exact(0),
                            _ => Number {
                                min: -1,
                                max: 0,
                                symbol: None,
                            },
                        })
                    })
                    .collect(),
            ));
        }
        if matches!(op, SimdOp::MaskFromSimd | SimdOp::MaskFromNonzero) {
            let Type::SimdMask(_, n) = &expr.ty else {
                return Err(());
            };
            let Type::Simd(l, _) = &args[0].ty else {
                return Err(());
            };
            let values = if let Value::Array(v) = input {
                v
            } else {
                vec![unknown(l).ok_or(())?; *n]
            };
            let mut result = Vec::new();
            for (i, v) in values.iter().enumerate() {
                let Value::Int(num) = v else { return Err(()) };
                let num = state.narrowed(num);
                if op == SimdOp::MaskFromSimd {
                    if num.min < -1 || num.max > 0 {
                        self.fail(state,"HUE-M007",expr.span,"Mask lane is not proven canonical",num.min>0||num.max< -1,format!("lane {i}"),"signed integer lane is -1 or 0","Only all-zero or all-one lanes are valid masks.","Use from_nonzero for arbitrary integer values, or prove -1 <= lane <= 0.",vec![]);
                        return Err(());
                    }
                    self.prove("HUE-M007", expr.span);
                }
                result.push(Value::Bool(if num.min > 0 || num.max < 0 {
                    Some(true)
                } else if num.min == 0 && num.max == 0 {
                    Some(false)
                } else {
                    None
                }));
            }
            return Ok(Value::Array(result));
        }
        if op == SimdOp::MaskCast {
            return if let Value::Array(lanes) = input {
                Ok(Value::Array(lanes))
            } else {
                unknown(&expr.ty).ok_or(())
            };
        }
        let Type::Simd(target, n) = &expr.ty else {
            return Err(());
        };
        let Type::Simd(source, _) = &args[0].ty else {
            return Err(());
        };
        if op == SimdOp::FloatToIntProven {
            let (Type::CFloat(w), Type::Int(dest)) = (source.as_ref(), target.as_ref()) else {
                return Err(());
            };
            let values = if let Value::Array(v) = input {
                v
            } else {
                vec![Value::ForeignFloat(None); *n]
            };
            let upper = 2f64.powi((dest.bits - u8::from(dest.signed)) as i32);
            let lower = if dest.signed { -upper } else { 0.0 };
            let mut out = Vec::new();
            for (i, v) in values.into_iter().enumerate() {
                let x = if let Value::ForeignFloat(Some(bits)) = v {
                    Some(if *w == 32 {
                        f32::from_bits(bits as u32) as f64
                    } else {
                        f64::from_bits(bits)
                    })
                } else {
                    None
                };
                let good = x.map(|x| x.is_finite() && x.trunc() >= lower && x.trunc() < upper);
                if good != Some(true) {
                    self.fail(
                        state,
                        "HUE-M007",
                        expr.span,
                        "Floating SIMD conversion is not proven representable",
                        good == Some(false),
                        format!("lane {i}"),
                        "finite value whose truncation fits the integer destination",
                        "Unchecked native conversion may trap or overflow outside this range.",
                        "Use exact proven values or the saturating Simd::cast.",
                        vec![],
                    );
                    return Err(());
                }
                self.prove("HUE-M007", expr.span);
                out.push(Value::Int(Number::exact(x.unwrap().trunc() as i128)));
            }
            return Ok(Value::Array(out));
        }
        if op == SimdOp::FromBits {
            let values = if let Value::Array(v) = input {
                v
            } else {
                vec![unknown(source).ok_or(())?; *n]
            };
            return Ok(Value::Array(
                values
                    .into_iter()
                    .map(|v| {
                        Value::ForeignFloat(if let Value::Int(num) = v {
                            state.narrowed(&num).singleton().map(|x| x as u64)
                        } else {
                            None
                        })
                    })
                    .collect(),
            ));
        }
        if op == SimdOp::ToBits {
            let Type::Int(dest) = target.as_ref() else {
                return Err(());
            };
            let values = if let Value::Array(v) = input {
                v
            } else {
                vec![Value::ForeignFloat(None); *n]
            };
            return Ok(Value::Array(
                values
                    .into_iter()
                    .map(|v| {
                        Value::Int(if let Value::ForeignFloat(Some(bits)) = v {
                            Number::exact(bits as i128)
                        } else {
                            Number::full(dest)
                        })
                    })
                    .collect(),
            ));
        }
        let (Type::Int(_), Type::Int(dest)) = (source.as_ref(), target.as_ref()) else {
            return unknown(&expr.ty).ok_or(());
        };
        let (min, max) = dest.limits();
        let values = if let Value::Array(v) = input {
            v
        } else {
            vec![unknown(source).ok_or(())?; *n]
        };
        let mut result = Vec::new();
        for v in values {
            let Value::Int(number) = v else {
                return Err(());
            };
            let number = state.narrowed(&number).clone();
            if op == SimdOp::ProvenCast && (number.min < min || number.max > max) {
                self.fail(
                    state,
                    "HUE-M007",
                    expr.span,
                    "SIMD lane conversion cannot be proven to preserve value",
                    number.max < min || number.min > max,
                    describe_number("source lane", &number),
                    &format!("{min} <= lane <= {max}"),
                    "Every lane of a proved cast must fit the destination.",
                    "Prove the range or use the explicit wrapping/saturating numeric cast.",
                    vec![],
                );
                return Err(());
            }
            if op == SimdOp::ProvenCast {
                self.prove("HUE-M007", expr.span);
            }
            if number.min >= min && number.max <= max {
                result.push(Value::Int(number));
            } else if let Some(v) = number.singleton() {
                let bits = (v as u128) & ((1u128 << dest.bits) - 1);
                let v = if dest.signed && bits & (1u128 << (dest.bits - 1)) != 0 {
                    bits as i128 - (1i128 << dest.bits)
                } else {
                    bits as i128
                };
                result.push(Value::Int(Number::exact(v)));
            } else {
                result.push(Value::Int(Number::full(dest)));
            }
        }
        Ok(Value::Array(result))
    }

    fn simd_proven_arithmetic(
        &mut self,
        state: &mut State,
        op: crate::ir::SimdOp,
        args: &[Expr],
        expr: &Expr,
    ) -> Checked<Value> {
        use crate::ir::SimdOp;
        let Type::Simd(l, n) = &expr.ty else {
            return Err(());
        };
        let Type::Int(int) = l.as_ref() else {
            return Err(());
        };
        let mut values = Vec::new();
        for arg in args {
            let v = self.eval(state, arg)?;
            values.push(if let Value::Array(v) = v {
                v
            } else {
                vec![unknown(l).ok_or(())?; *n]
            });
        }
        let binary = match op {
            SimdOp::ProvenAdd | SimdOp::AddOr => BinOp::Add,
            SimdOp::ProvenSub | SimdOp::SubOr => BinOp::Sub,
            SimdOp::ProvenMul | SimdOp::MulOr => BinOp::Mul,
            SimdOp::ProvenDiv | SimdOp::DivOr => BinOp::Div,
            _ => BinOp::Rem,
        };
        let mut out = Vec::new();
        for i in 0..*n {
            let Value::Int(a) = &values[0][i] else {
                return Err(());
            };
            let Value::Int(b) = &values[1][i] else {
                return Err(());
            };
            let a = state.narrowed(a).clone();
            let b = state.narrowed(b).clone();
            if matches!(op, SimdOp::IntClamp | SimdOp::ClampOr) {
                let Value::Int(c) = &values[2][i] else {
                    return Err(());
                };
                let c = state.narrowed(c).clone();
                if !state.less_or_equal(&b, &c) {
                    if op == SimdOp::ClampOr {
                        out.push(if state.strictly_less(&c, &b) {
                            values[3][i].clone()
                        } else {
                            unknown(l).ok_or(())?
                        });
                        continue;
                    }
                    self.fail(
                        state,
                        "HUE-M007",
                        expr.span,
                        "SIMD clamp bounds are not proven ordered",
                        state.strictly_less(&c, &b),
                        format!(
                            "{}; {}",
                            describe_number("lower lane", &b),
                            describe_number("upper lane", &c)
                        ),
                        "lower <= upper",
                        "Every clamp lane requires ordered limits.",
                        "Prove lower <= upper for each lane.",
                        vec![],
                    );
                    return Err(());
                }
                self.prove("HUE-M007", expr.span);
                let result = if let (Some(x), Some(lo), Some(hi)) =
                    (a.singleton(), b.singleton(), c.singleton())
                {
                    Number::exact(x.clamp(lo, hi))
                } else {
                    Number {
                        min: b.min,
                        max: c.max,
                        symbol: None,
                    }
                };
                out.push(Value::Int(result));
                continue;
            }
            if matches!(op, SimdOp::AddOr | SimdOp::SubOr | SimdOp::MulOr) {
                let (min, max) = int.limits();
                if let (Some(a), Some(b)) = (a.singleton(), b.singleton()) {
                    let result = match op {
                        SimdOp::AddOr => a.checked_add(b),
                        SimdOp::SubOr => a.checked_sub(b),
                        _ => a.checked_mul(b),
                    };
                    out.push(if let Some(v) = result.filter(|v| *v >= min && *v <= max) {
                        Value::Int(Number::exact(v))
                    } else {
                        values[2][i].clone()
                    });
                } else {
                    out.push(unknown(l).ok_or(())?);
                }
            } else if matches!(op, SimdOp::DivOr | SimdOp::RemOr) {
                let (min, _) = int.limits();
                let invalid = b.singleton() == Some(0)
                    || (int.signed && a.singleton() == Some(min) && b.singleton() == Some(-1));
                if invalid {
                    out.push(values[2][i].clone());
                    continue;
                }
                if let (Some(a), Some(b)) = (a.singleton(), b.singleton()) {
                    out.push(Value::Int(Number::exact(if binary == BinOp::Div {
                        a / b
                    } else {
                        a % b
                    })));
                } else {
                    out.push(unknown(l).ok_or(())?);
                }
            } else {
                out.push(Value::Int(
                    self.arithmetic(state, binary, &a, &b, int, expr.span, None)?,
                ));
            }
        }
        Ok(Value::Array(out))
    }

    fn simd_bit_reduce(
        &mut self,
        state: &mut State,
        op: crate::ir::SimdOp,
        args: &[Expr],
        expr: &Expr,
    ) -> Checked<Value> {
        use crate::ir::SimdOp;
        let Type::Simd(lane, n) = &args[0].ty else {
            return Err(());
        };
        let Type::Int(int) = lane.as_ref() else {
            return Err(());
        };
        let values = self.eval(state, &args[0])?;
        let source = if let Value::Array(v) = values {
            v
        } else {
            vec![unknown(lane).ok_or(())?; *n]
        };
        let width = int.bits as u32;
        let mask = if width == 64 {
            u64::MAX
        } else {
            (1u64 << width) - 1
        };
        let exact = |v: &Value| {
            if let Value::Int(v) = v {
                state.narrowed(v).singleton()
            } else {
                None
            }
        };
        if op.is_reduce_integer() {
            let Some(values) = source.iter().map(exact).collect::<Option<Vec<_>>>() else {
                return unknown(&expr.ty).ok_or(());
            };
            let result = values
                .into_iter()
                .reduce(|a, b| {
                    let x = a as u64;
                    let y = b as u64;
                    let raw = match op {
                        SimdOp::ReduceSum => x.wrapping_add(y),
                        SimdOp::ReduceProduct => x.wrapping_mul(y),
                        SimdOp::ReduceMin => return a.min(b),
                        SimdOp::ReduceMax => return a.max(b),
                        SimdOp::ReduceAnd => x & y,
                        SimdOp::ReduceOr => x | y,
                        SimdOp::ReduceXor => x ^ y,
                        _ => unreachable!(),
                    } & mask;
                    if int.signed && raw & (1u64 << (width - 1)) != 0 {
                        raw as i128 - (1i128 << width)
                    } else {
                        raw as i128
                    }
                })
                .ok_or(())?;
            return Ok(Value::Int(Number::exact(result)));
        }
        let mut out = Vec::new();
        for v in &source {
            let result = if let Some(v) = exact(v) {
                let bits = (v as u64) & mask;
                let raw = match op {
                    SimdOp::CountOnes => bits.count_ones() as u64,
                    SimdOp::CountZeros => (width - bits.count_ones()) as u64,
                    SimdOp::LeadingZeros => (bits.leading_zeros() - (64 - width)) as u64,
                    SimdOp::TrailingZeros => bits.trailing_zeros().min(width) as u64,
                    SimdOp::LeadingOnes => ((!bits & mask).leading_zeros() - (64 - width)) as u64,
                    SimdOp::TrailingOnes => (!bits & mask).trailing_zeros().min(width) as u64,
                    SimdOp::ReverseBits => bits.reverse_bits() >> (64 - width),
                    SimdOp::SwapBytes => bits.swap_bytes() >> (64 - width),
                    _ => return Err(()),
                };
                let result = if !op.is_bit_count() && int.signed && raw & (1u64 << (width - 1)) != 0
                {
                    raw as i128 - (1i128 << width)
                } else {
                    raw as i128
                };
                Value::Int(Number::exact(result))
            } else if op.is_bit_count() {
                Value::Int(Number {
                    min: 0,
                    max: width as i128,
                    symbol: None,
                })
            } else {
                unknown(lane).ok_or(())?
            };
            out.push(result);
        }
        Ok(Value::Array(out))
    }

    fn simd_integer_facts(
        &self,
        state: &State,
        op: crate::ir::SimdOp,
        a: &[Value],
        b: Option<&Vec<Value>>,
        ty: &Type,
    ) -> Checked<Value> {
        use crate::ir::SimdOp;
        let Type::Simd(lane, _) = ty else {
            return Err(());
        };
        let Type::Int(int) = lane.as_ref() else {
            return Err(());
        };
        let (min, max) = int.limits();
        let mask = (1u128 << int.bits) - 1;
        let mut result = Vec::new();
        for (i, a) in a.iter().enumerate() {
            let value = if let Value::Int(a) = a {
                state.narrowed(a).singleton()
            } else {
                None
            };
            let rhs = b.and_then(|b| match &b[i] {
                Value::Int(v) => state.narrowed(v).singleton(),
                _ => None,
            });
            let v = value
                .and_then(|a| {
                    let x = (a as u128) & mask;
                    let k = if matches!(
                        op,
                        SimdOp::WrappingShl
                            | SimdOp::WrappingShr
                            | SimdOp::BitRotateLeft
                            | SimdOp::BitRotateRight
                    ) {
                        (rhs? as u128 & (int.bits as u128 - 1)) as u32
                    } else {
                        0
                    };
                    let raw = match op {
                        SimdOp::BitNot => (!x) as i128,
                        SimdOp::WrappingNeg => -a,
                        SimdOp::WrappingAbs => a.abs(),
                        SimdOp::IntAbsDiff => (a - rhs?).abs(),
                        SimdOp::IntSignum => a.signum(),
                        SimdOp::SaturatingNeg => (-a).clamp(min, max),
                        SimdOp::SaturatingAbs => a.abs().clamp(min, max),
                        SimdOp::SaturatingAdd => (a + rhs?).clamp(min, max),
                        SimdOp::SaturatingSub => (a - rhs?).clamp(min, max),
                        SimdOp::IntMin => a.min(rhs?),
                        SimdOp::IntMax => a.max(rhs?),
                        SimdOp::WrappingShl => ((x << k) & mask) as i128,
                        SimdOp::WrappingShr => {
                            if int.signed {
                                a >> k
                            } else {
                                (x >> k) as i128
                            }
                        }
                        SimdOp::BitRotateLeft => {
                            ((x << k) | (x >> ((int.bits as u32 - k) & (int.bits as u32 - 1))))
                                as i128
                        }
                        SimdOp::BitRotateRight => {
                            ((x >> k) | (x << ((int.bits as u32 - k) & (int.bits as u32 - 1))))
                                as i128
                        }
                        _ => return None,
                    };
                    let raw = (raw as u128) & mask;
                    let signed = if int.signed && raw & (1u128 << (int.bits - 1)) != 0 {
                        raw as i128 - (1i128 << int.bits)
                    } else {
                        raw as i128
                    };
                    Some(Value::Int(Number::exact(signed)))
                })
                .unwrap_or_else(|| {
                    if op == SimdOp::IntSignum {
                        if let Value::Int(num) = a {
                            let num = state.narrowed(num);
                            return Value::Int(Number {
                                min: num.min.signum(),
                                max: num.max.signum(),
                                symbol: None,
                            });
                        }
                        return Value::Int(Number {
                            min: -1,
                            max: 1,
                            symbol: None,
                        });
                    }
                    Value::Int(Number::full(int))
                });
            result.push(v);
        }
        Ok(Value::Array(result))
    }

    fn simd_rotate(
        &mut self,
        state: &mut State,
        op: crate::ir::SimdOp,
        args: &[Expr],
        expr: &Expr,
    ) -> Checked<Value> {
        use crate::ir::SimdOp;
        let shift = matches!(op, SimdOp::ShiftLanesLeft | SimdOp::ShiftLanesRight);
        let left = matches!(op, SimdOp::RotateLanesLeft | SimdOp::ShiftLanesLeft);
        let (lane, n) = match &expr.ty {
            Type::Simd(l, n) => (l.as_ref().clone(), *n),
            Type::SimdMask(_, n) => (Type::Bool, *n),
            _ => return Err(()),
        };
        let v = self.eval(state, &args[0])?;
        let Value::Int(count) = self.eval(state, &args[1])? else {
            return Err(());
        };
        let fill = if shift {
            Some(self.eval(state, &args[2])?)
        } else {
            None
        };
        let count = state.narrowed(&count).clone();
        let source = if let Value::Array(lanes) = v {
            lanes
        } else {
            vec![unknown(&lane).ok_or(())?; n]
        };
        let count = if let Some(k) = count.singleton() {
            Some(if shift {
                k.min(n as i128) as usize
            } else {
                (k % n as i128) as usize
            })
        } else if shift && count.min >= n as i128 {
            Some(n)
        } else {
            None
        };
        let mut result = Vec::new();
        for i in 0..n {
            let v = if let Some(k) = count {
                if shift {
                    if left && i + k < n {
                        source[i + k].clone()
                    } else if !left && i >= k {
                        source[i - k].clone()
                    } else {
                        fill.as_ref().unwrap().clone()
                    }
                } else {
                    source[if left { (i + k) % n } else { (i + n - k) % n }].clone()
                }
            } else {
                unknown(&lane).ok_or(())?
            };
            result.push(v);
        }
        Ok(Value::Array(result))
    }

    fn simd_permute(
        &mut self,
        state: &mut State,
        op: crate::ir::SimdOp,
        args: &[Expr],
        expr: &Expr,
    ) -> Checked<Value> {
        use crate::ir::SimdOp;
        let two = matches!(op, SimdOp::Shuffle | SimdOp::ShuffleOr);
        let checked = matches!(op, SimdOp::SwizzleOr | SimdOp::ShuffleOr);
        let (lane, n) = match &args[0].ty {
            Type::Simd(l, n) => (l.as_ref().clone(), *n),
            Type::SimdMask(_, n) => (Type::Bool, *n),
            _ => return Err(()),
        };
        let output_n = match &expr.ty {
            Type::Simd(_, n) | Type::SimdMask(_, n) => *n,
            _ => return Err(()),
        };
        let mut source = Vec::new();
        for arg in &args[..1 + usize::from(two)] {
            let v = self.eval(state, arg)?;
            source.extend(if let Value::Array(lanes) = v {
                lanes
            } else {
                vec![unknown(&lane).ok_or(())?; n]
            });
        }
        let index = self.eval(state, &args[1 + usize::from(two)])?;
        let fallback = if checked {
            Some(self.eval(state, args.last().unwrap())?)
        } else {
            None
        };
        let bound = source.len() as i128;
        let mut lanes = Vec::new();
        for i in 0..output_n {
            let number = match &index {
                Value::Array(indices) => match &indices[i] {
                    Value::Int(n) => state.narrowed(n).clone(),
                    _ => Number {
                        min: 0,
                        max: u64::MAX as i128,
                        symbol: None,
                    },
                },
                _ => Number {
                    min: 0,
                    max: u64::MAX as i128,
                    symbol: None,
                },
            };
            let fits = number.min >= 0 && number.max < bound;
            if !checked && !fits {
                self.fail(
                    state,
                    "HUE-M001",
                    expr.span,
                    "SIMD permutation index is not proven in bounds",
                    number.min >= bound,
                    describe_number(&format!("index lane {i}"), &number),
                    &format!("0 <= index < {bound}"),
                    "Each output lane selects one source lane.",
                    "Prove every index or use the explicit fallback form.",
                    vec![],
                );
                return Err(());
            }
            if !checked {
                self.prove("HUE-M001", expr.span);
            }
            let v = if fits && let Some(j) = number.singleton() {
                source[j as usize].clone()
            } else if number.min >= bound
                && let Some(Value::Array(f)) = &fallback
            {
                f[i].clone()
            } else {
                unknown(&lane).ok_or(())?
            };
            lanes.push(v);
        }
        Ok(Value::Array(lanes))
    }

    fn simd_lane(
        &mut self,
        state: &mut State,
        op: crate::ir::SimdOp,
        args: &[Expr],
        expr: &Expr,
    ) -> Checked<Value> {
        use crate::ir::SimdOp;
        let writing = matches!(op, SimdOp::LaneSet | SimdOp::LaneSetChecked);
        let replacing = writing || matches!(op, SimdOp::LaneReplace | SimdOp::LaneReplaceChecked);
        let checked = matches!(
            op,
            SimdOp::LaneExtractOr | SimdOp::LaneReplaceChecked | SimdOp::LaneSetChecked
        );
        let vector_ty = if writing {
            let Type::Ptr { inner, .. } = &args[0].ty else {
                return Err(());
            };
            inner.as_ref()
        } else {
            &args[0].ty
        };
        let (lane, n) = match vector_ty {
            Type::Simd(lane, n) => (lane.as_ref().clone(), *n),
            Type::SimdMask(_, n) => (Type::Bool, *n),
            _ => return Err(()),
        };
        let (place, before, input) = if writing {
            let place = self.deref_place(state, &args[0], expr.span, true)?;
            let value = self.inspect_place(state, &place, vector_ty, expr.span)?;
            let before = state.roots[place.root].clone();
            (Some(place), Some(before), value)
        } else {
            (None, None, self.eval(state, &args[0])?)
        };
        let Value::Int(index) = self.eval(state, &args[1])? else {
            return Err(());
        };
        let fallback_or_replacement = if args.len() == 3 {
            Some(self.eval(state, &args[2])?)
        } else {
            None
        };
        if let Some(place) = &place {
            self.live_storage(state, place, expr.span, None)?;
            if before
                .as_ref()
                .is_some_and(|before| before != &state.roots[place.root])
            {
                self.fail(
                    state,
                    "HUE-M003",
                    expr.span,
                    "A later operand changes the selected SIMD backing",
                    false,
                    "the captured vector may have changed".into(),
                    "unchanged live vector backing",
                    "In-place lane updates use one captured destination.",
                    "Evaluate index and value before borrowing the destination.",
                    vec![],
                );
                return Err(());
            }
        }
        let index = state.narrowed(&index).clone();
        let in_bounds = index.min >= 0 && index.max < n as i128;
        let out_of_bounds = index.min >= n as i128 || index.max < 0;
        if !checked {
            if !in_bounds {
                self.fail(
                    state,
                    "HUE-M001",
                    expr.span,
                    "SIMD lane index is not proven in bounds",
                    out_of_bounds,
                    describe_number("lane index", &index),
                    &format!("0 <= index < {n}"),
                    "A proved lane operation emits no runtime guard.",
                    "Guard the index or use an explicit checked lane operation.",
                    vec![],
                );
                return Err(());
            }
            self.prove("HUE-M001", expr.span);
        }
        if !replacing {
            if out_of_bounds && checked {
                return fallback_or_replacement.ok_or(());
            }
            if in_bounds
                && let Some(i) = index.singleton()
                && let Value::Array(lanes) = &input
            {
                return Ok(lanes[i as usize].clone());
            }
            return unknown(&lane).ok_or(());
        }
        if out_of_bounds && checked {
            return if writing { Ok(Value::Unit) } else { Ok(input) };
        }
        let mut lanes = if let Value::Array(lanes) = input {
            lanes
        } else {
            vec![unknown(&lane).ok_or(())?; n]
        };
        if in_bounds && let Some(i) = index.singleton() {
            lanes[i as usize] = fallback_or_replacement.ok_or(())?;
        } else {
            let start = index.min.max(0).min(n as i128) as usize;
            let end = (index.max + 1).max(0).min(n as i128) as usize;
            for value in &mut lanes[start..end] {
                *value = unknown(&lane).ok_or(())?;
            }
        }
        let result = Value::Array(lanes);
        if let Some(place) = place {
            // Treat a vector as a single typed Copy storage object for effects.
            // Known nonselected lanes retain their value facts.
            let target = Expr {
                ty: vector_ty.clone(),
                span: expr.span,
                kind: ExprKind::Deref(Box::new(args[0].clone())),
            };
            self.store_at(state, place, &target, result, expr.span, None)?;
            Ok(Value::Unit)
        } else {
            Ok(result)
        }
    }

    fn simd_indexed(
        &mut self,
        state: &mut State,
        op: crate::ir::SimdOp,
        args: &[Expr],
        expr: &Expr,
    ) -> Checked<Value> {
        use crate::ir::SimdOp;
        let writing = matches!(
            op,
            SimdOp::Scatter
                | SimdOp::ScatterSelect
                | SimdOp::ScatterProven
                | SimdOp::ScatterSelectProven
        );
        let masked = matches!(
            op,
            SimdOp::GatherSelect
                | SimdOp::ScatterSelect
                | SimdOp::GatherSelectProven
                | SimdOp::ScatterSelectProven
        );
        let proven = matches!(
            op,
            SimdOp::GatherProven
                | SimdOp::ScatterProven
                | SimdOp::GatherSelectProven
                | SimdOp::ScatterSelectProven
        );
        let base_position = usize::from(writing);
        let vec_ty = if writing { &args[0].ty } else { &expr.ty };
        let Type::Simd(lane, n) = vec_ty else {
            return Err(());
        };
        if writing {
            self.eval(state, &args[0])?;
        }
        let base = &args[base_position];
        let (mut place, len) = self.array_place(state, base, writing)?;
        let backing_before = state.roots[place.root].clone();
        let mask = if masked {
            Some(self.eval(state, &args[base_position + 1])?)
        } else {
            None
        };
        let index_position = base_position + 1 + usize::from(masked);
        let indices = self.eval(state, &args[index_position])?;
        if index_position + 1 < args.len() {
            self.eval(state, &args[index_position + 1])?;
        }
        self.live_storage(state, &place, expr.span, None)?;
        if backing_before != state.roots[place.root] {
            self.fail(
                state,
                "HUE-M003",
                expr.span,
                "A later SIMD operand changes the selected backing",
                false,
                "the captured slice may have changed".into(),
                "a live unchanged backing",
                "Index bounds describe the captured view.",
                "Evaluate the other operands before selecting this slice.",
                vec![],
            );
            return Err(());
        }
        let len = state.narrowed(&len).clone();
        let base_offset = place
            .window
            .take()
            .map(|w| state.narrowed(&w.start).clone());
        for i in 0..*n {
            if matches!(&mask, Some(Value::Array(lanes)) if matches!(lanes.get(i), Some(Value::Bool(Some(false)))))
            {
                continue;
            }
            let relative = if let Value::Array(lanes) = &indices {
                match lanes.get(i) {
                    Some(Value::Int(index)) => state.narrowed(index).clone(),
                    _ => Number::full(&match Type::USIZE {
                        Type::Int(int) => int,
                        _ => unreachable!(),
                    }),
                }
            } else {
                Number::full(&match Type::USIZE {
                    Type::Int(int) => int,
                    _ => unreachable!(),
                })
            };
            let in_bounds = relative.min >= 0 && state.strictly_less(&relative, &len);
            if proven && !in_bounds {
                self.fail(state, "HUE-M001", expr.span, "SIMD indexed lane is not proven in bounds", false,
                    describe_number(&format!("index lane {i}"), &relative), "0 <= index < slice.len()",
                    "Every selected lane of a proven gather/scatter requires an independent bound.",
                    "Use checked gather/scatter, or prove each index before constructing the vector.", vec![]);
                return Err(());
            }
            if proven {
                self.prove("HUE-M001", expr.span);
            }
            if !proven && (len.max <= 0 || relative.min >= len.max) {
                continue;
            }
            let relative = if in_bounds {
                relative
            } else {
                Number {
                    min: relative.min.max(0),
                    max: relative.max.min(len.max - 1),
                    symbol: None,
                }
            };
            let index = base_offset
                .as_ref()
                .map_or_else(|| relative.clone(), |start| add_offsets(start, &relative));
            let mut selected = place.clone();
            selected.selectors.push(Selector::from_number(&index));
            if writing {
                let target = Expr {
                    ty: lane.as_ref().clone(),
                    span: expr.span,
                    kind: ExprKind::Index(
                        Box::new(base.clone()),
                        Box::new(Expr {
                            kind: ExprKind::Int(0),
                            ty: Type::USIZE,
                            span: expr.span,
                        }),
                    ),
                };
                self.store_at(
                    state,
                    selected,
                    &target,
                    unknown(lane).ok_or(())?,
                    expr.span,
                    Some(&index),
                )?;
            } else {
                self.take(state, &selected, lane, expr.span)?;
            }
        }
        if writing {
            Ok(Value::Unit)
        } else {
            unknown(&expr.ty).ok_or(())
        }
    }

    fn simd_ptrs_from_slice(&mut self,state:&mut State,op:crate::ir::SimdOp,args:&[Expr],expr:&Expr)->Checked<Value>{
        let Type::Simd(lane,n)=&expr.ty else{return Err(());};
        let Type::RawPtr{mutable,inner}=lane.as_ref() else{return Err(());};
        let (mut place,len)=self.array_place(state,&args[0],*mutable)?;
        let before=state.roots[place.root].clone();
        let indices=self.eval(state,&args[1])?;
        let selected=op==crate::ir::SimdOp::PtrsFromSliceSelect;
        let mask=if selected{Some(self.eval(state,&args[2])?)}else{None};
        let fallback=if selected{Some(self.eval(state,&args[3])?)}else{None};
        self.live_storage(state,&place,expr.span,None)?;
        if before!=state.roots[place.root]{
            self.fail(state,"HUE-M003",expr.span,"Pointer-vector operands change the captured backing",false,"the backing changed".into(),"live unchanged slice","Indices describe the originally captured view.","Evaluate indices and mask before taking the slice.",vec![]);
            return Err(());
        }
        let len=state.narrowed(&len).clone();
        let base=place.window.take().map(|w|state.narrowed(&w.start).clone());
        let mut values=match fallback{Some(Value::Array(values))=>values,_=>vec![Value::RawPointer(None);*n]};
        for i in 0..*n{
            let enabled=match &mask{None=>Some(true),Some(Value::Array(lanes))=>match lanes.get(i){Some(Value::Bool(v))=>*v,_=>None},_=>None};
            if enabled==Some(false){continue;}
            let index=match &indices{
                Value::Array(v)=>match v.get(i){Some(Value::Int(index))=>state.narrowed(index).clone(),_=>return Err(())},
                _=>{let Type::Int(int)=Type::USIZE else{unreachable!()};Number::full(&int)}
            };
            if index.min<0 || !state.strictly_less(&index,&len){
                self.fail(state,"HUE-M001",expr.span,"Pointer-vector index is not proven in bounds",false,describe_number(&format!("lane {i}"),&index),"every potentially enabled index < slice.len()","A raw pointer may never gain verified provenance from an out-of-range index.","Prove each active index or disable that lane.",vec![]);
                return Err(());
            }
            self.prove("HUE-M001",expr.span);
            let coordinate=base.as_ref().map_or_else(||index.clone(),|b|add_offsets(b,&index));
            let mut target=place.clone();target.selectors.push(Selector::from_number(&coordinate));
            self.inspect_place(state,&target,inner,expr.span)?;
            values[i]=if enabled==Some(true){Value::RawPointer(Some(Pointer{instance:None,place:target,mutable:*mutable,created:expr.span}))}else{Value::RawPointer(None)};
        }
        Ok(Value::Array(values))
    }

    fn simd_pointer_memory(&mut self, state: &mut State, op: crate::ir::SimdOp, args: &[Expr], expr: &Expr) -> Checked<Value> {
        use crate::ir::SimdOp;
        let writing = matches!(op,SimdOp::ScatterPointers|SimdOp::ScatterPointersSelect);
        let masked = matches!(op,SimdOp::GatherPointersSelect|SimdOp::ScatterPointersSelect);
        let source = if writing { Some(self.eval(state,&args[0])?) } else { None };
        let vector_ty = if writing { &args[0].ty } else { &expr.ty };
        let Type::Simd(lane,n) = vector_ty else {return Err(());};
        let base=&args[usize::from(writing)];
        let contiguous=matches!(&base.ty,Type::RawPtr{inner,..} if matches!(inner.as_ref(),Type::Inline(item,count) if item==lane && count==n));
        let pointers=self.eval(state,base)?;
        let mask=if masked {Some(self.eval(state,&args[usize::from(writing)+1])?)}else{None};
        let fallback=if masked && !writing {Some(self.eval(state,&args[2])?)}else{None};
        let mut values=match fallback {
            Some(Value::Array(values))=>values,
            _=>vec![unknown(lane).ok_or(())?;*n],
        };
        for i in 0..*n {
            let enabled=match &mask {
                None=>Some(true),
                Some(Value::Array(lanes))=>match lanes.get(i) {Some(Value::Bool(value))=>*value,_=>None},
                _=>None,
            };
            if enabled==Some(false){continue;}
            let pointer=match &pointers {
                Value::RawPointer(Some(pointer)) if contiguous && pointer.place.window.is_none()=>{
                    let mut pointer=pointer.clone();
                    pointer.place.selectors.push(Selector::from_number(&Number::exact(i as i128)));
                    pointer
                }
                Value::Array(values)=>match values.get(i){
                    Some(Value::Pointer(pointer)|Value::RawPointer(Some(pointer)))=>pointer.clone(),
                    _=>{
                        self.fail(state,"HUE-M021",expr.span,"SIMD pointer lane lacks verified provenance",false,
                            format!("potentially enabled lane {i}"),"live typed initialized pointee with required permission",
                            "A pointer value or non-null address does not establish a valid storage identity.",
                            "Use tracked references or raw pointers formed from verified places; mask invalid lanes off.",vec![]);
                        return Err(());
                    }
                },
                _=>{
                    self.fail(state,"HUE-M021",expr.span,"SIMD pointer lane lacks verified provenance",false,
                        format!("pointer input has no tracked lane {i}"),"a tracked pointer for every potentially enabled lane",
                        "An opaque array does not supply independent pointee identities.",
                        "Use an inline array of tracked pointers or mask all unproved lanes off.",vec![]);
                    return Err(());
                }
            };
            self.check_pointer_permission(state,&pointer,writing,expr.span)?;
            self.live_storage(state,&pointer.place,expr.span,Some(pointer.created))?;
            if writing {
                // Conditional scatter may not initialize an object on a skipped lane.
                self.inspect_place(state,&pointer.place,lane,expr.span)?;
                let value=if enabled==Some(true) {
                    match &source {Some(Value::Array(lanes))=>lanes.get(i).cloned().ok_or(())?,_=>unknown(lane).ok_or(())?}
                }else{unknown(lane).ok_or(())?};
                let target=Expr{ty:lane.as_ref().clone(),span:expr.span,kind:ExprKind::Deref(Box::new(base.clone()))};
                self.store_at(state,pointer.place,&target,value,expr.span,None)?;
            }else{
                let value=self.take(state,&pointer.place,lane,expr.span)?;
                values[i]=if enabled==Some(true){value}else{unknown(lane).ok_or(())?};
            }
            self.prove("HUE-M021",expr.span);
        }
        if writing{Ok(Value::Unit)}else{Ok(Value::Array(values))}
    }

    fn simd_chunk_memory(&mut self, state: &mut State, op: crate::ir::SimdOp, args: &[Expr], expr: &Expr) -> Checked<Value> {
        use crate::ir::SimdOp;
        let writing = matches!(op, SimdOp::StoreChunkProven | SimdOp::StoreChunkIfPresent);
        let guarded = matches!(op, SimdOp::LoadChunkOr | SimdOp::StoreChunkIfPresent);
        let vector_ty = if writing {
            self.eval(state, &args[0])?;
            &args[0].ty
        } else { &expr.ty };
        let Type::Simd(lane, n) = vector_ty else { return Err(()); };
        let base = &args[usize::from(writing)];
        let (mut place, len) = self.array_place(state, base, writing)?;
        let before = state.roots[place.root].clone();
        let Value::Int(index) = self.eval(state, &args[usize::from(writing)+1])? else { return Err(()); };
        let fallback = if op == SimdOp::LoadChunkOr { Some(self.eval(state, &args[2])?) } else { None };
        self.live_storage(state, &place, expr.span, None)?;
        if before != state.roots[place.root] {
            self.fail(state, "HUE-M003", expr.span, "Chunk operand evaluation changes the selected backing", false,
                "captured slice backing changed".into(), "live unchanged captured view", "Chunk selection uses the original slice.", "Evaluate the index before selecting the slice.", vec![]);
            return Err(());
        }
        let len = state.narrowed(&len).clone();
        let index = state.narrowed(&index).clone();
        let divisor = Number::exact(*n as i128);
        let Type::Int(int) = Type::USIZE else { unreachable!() };
        let chunks = self.arithmetic(state, BinOp::Div, &len, &divisor, &int, expr.span, None)?;
        let guaranteed = state.strictly_less(&index, &chunks);
        if !guarded && !guaranteed {
            self.fail(state, "HUE-M001", expr.span, "SIMD chunk is not proven in bounds", false,
                describe_number("chunk", &index), &format!("chunk < slice.len() / {n}"),
                "Only complete vectors may be transferred; the trailing scalar lanes remain untouched.",
                "Guard or require the chunk index against the number of complete chunks.", vec![]);
            return Err(());
        }
        if guarded && state.less_or_equal(&chunks, &index) {
            return if writing { Ok(Value::Unit) } else { fallback.ok_or(()) };
        }
        if guaranteed { self.prove("HUE-M001", expr.span); }
        let max = index.max.min(len.max / *n as i128 - 1);
        let start = Number { min: index.min * *n as i128, max: max * *n as i128, symbol: None };
        let offset = place.window.take().map(|w| state.narrowed(&w.start).clone());
        for i in 0..*n {
            let relative = add_offsets(&start, &Number::exact(i as i128));
            let position = offset.as_ref().map_or_else(|| relative.clone(), |o| add_offsets(o, &relative));
            let mut selected = place.clone();
            selected.selectors.push(Selector::from_number(&position));
            if writing {
                // A conditional store cannot establish initialization on the
                // branch where no write happens. Require the possibly touched
                // lanes already live, without recording a runtime read.
                if guarded && !guaranteed { self.inspect_place(state, &selected, lane, expr.span)?; }
                let target = Expr { ty: lane.as_ref().clone(), span: expr.span, kind: ExprKind::Index(Box::new(base.clone()), Box::new(Expr { kind: ExprKind::Int(i as u128), ty: Type::USIZE, span: expr.span })) };
                self.store_at(state, selected, &target, unknown(lane).ok_or(())?, expr.span, Some(&position))?;
            } else { self.take(state, &selected, lane, expr.span)?; }
        }
        if writing { Ok(Value::Unit) } else { unknown(&expr.ty).ok_or(()) }
    }

    fn simd_slice(
        &mut self,
        state: &mut State,
        op: crate::ir::SimdOp,
        args: &[Expr],
        expr: &Expr,
    ) -> Checked<Value> {
        use crate::ir::SimdOp;
        let (base, lane, n, writing) = match (op, args) {
            (SimdOp::FromSlice | SimdOp::LoadOrDefault, [base])
            | (SimdOp::LoadOr | SimdOp::LoadSelect | SimdOp::LoadSelectProven, [base, ..]) => {
                let Type::Simd(lane, n) = &expr.ty else {
                    return Err(());
                };
                (base, lane.as_ref(), *n, false)
            }
            (SimdOp::CopyToSlice, [vector, base])
            | (SimdOp::StoreSelect | SimdOp::StoreSelectProven, [vector, base, _]) => {
                // Snapshot the source vector before evaluating the destination.
                self.eval(state, vector)?;
                let Type::Simd(lane, n) = &vector.ty else {
                    return Err(());
                };
                (base, lane.as_ref(), *n, true)
            }
            _ => return Err(()),
        };
        let (mut place, len) = self.array_place(state, base, writing)?;
        let guarded = matches!(
            op,
            SimdOp::LoadOrDefault | SimdOp::LoadOr | SimdOp::LoadSelect | SimdOp::StoreSelect
        );
        let proven_mask = matches!(op, SimdOp::LoadSelectProven | SimdOp::StoreSelectProven);
        let mut known_mask = None;
        if guarded || proven_mask {
            let start = if writing { 2 } else { 1 };
            // Snapshot the selected backing as well as its extent. The runtime
            // has already captured the slice data/length at this point. A later
            // operand may modify unrelated storage, but cannot silently replace
            // this backing, shorten its initialized prefix or invalidate it.
            let backing_before = if start < args.len() {
                Some(state.roots[place.root].clone())
            } else {
                None
            };
            for (i, arg) in args[start..].iter().enumerate() {
                let value = self.eval(state, arg)?;
                if i == 0
                    && matches!(
                        op,
                        SimdOp::LoadSelect
                            | SimdOp::StoreSelect
                            | SimdOp::LoadSelectProven
                            | SimdOp::StoreSelectProven
                    )
                {
                    known_mask = Some(value);
                }
            }
            self.live_storage(state, &place, expr.span, None)?;
            if backing_before
                .as_ref()
                .is_some_and(|before| before != &state.roots[place.root])
            {
                self.fail(
                    state, "HUE-M003", expr.span,
                    "A later SIMD operand changes the selected backing",
                    false, "the captured slice may no longer describe the same initialized storage".into(),
                    "a live, unchanged backing through all SIMD operand evaluation",
                    "Checked lane bounds describe the captured view, not a replacement or resized backing.",
                    "Evaluate the mask and fallback before selecting the slice, or modify unrelated storage.",
                    vec![],
                );
                return Err(());
            }
            // The checked operation guards every actual access with the captured
            // slice extent. Its abstract footprint includes every potentially
            // enabled, in-range lane, excluding independently known false bits.
        }
        let required = Number::exact(n as i128);
        let len = state.narrowed(&len).clone();
        if !guarded && !proven_mask && !state.less_or_equal(&required, &len) {
            let name = expression_name(base, self.locals);
            self.fail(
                state,
                "HUE-M001",
                expr.span,
                "SIMD lane range is not proven in bounds",
                state.strictly_less(&len, &required),
                describe_number(&format!("{name}.len()"), &len),
                &format!("{name}.len() >= {n}"),
                "The full vector payload must fit within the selected live slice.",
                "Guard the slice length or require the complete lane count from the caller.",
                vec![],
            );
            return Err(());
        }
        if !guarded && !proven_mask {
            self.prove("HUE-M001", expr.span);
        }
        let base_offset = place
            .window
            .take()
            .map(|window| state.narrowed(&window.start).clone());
        for i in 0..n {
            if guarded && i as i128 >= len.max {
                break;
            }
            if matches!(&known_mask, Some(Value::Array(lanes)) if matches!(lanes.get(i), Some(Value::Bool(Some(false)))))
            {
                continue;
            }
            let relative = Number::exact(i as i128);
            if proven_mask {
                if !state.strictly_less(&relative, &len) {
                    self.fail(
                        state,
                        "HUE-M001",
                        expr.span,
                        "Selected SIMD lane is not proven in bounds",
                        false,
                        format!("potentially enabled lane {i}"),
                        "lane < slice.len()",
                        "Every potentially enabled lane needs an independent bound.",
                        "Prove the selected lanes fit, or use checked load_select/store_select.",
                        vec![],
                    );
                    return Err(());
                }
                self.prove("HUE-M001", expr.span);
            }
            let index = base_offset
                .as_ref()
                .map_or_else(|| relative.clone(), |start| add_offsets(start, &relative));
            let mut selected = place.clone();
            selected.selectors.push(Selector::from_number(&index));
            if writing {
                let target = Expr {
                    ty: lane.clone(),
                    span: expr.span,
                    kind: ExprKind::Index(
                        Box::new(base.clone()),
                        Box::new(Expr {
                            kind: ExprKind::Int(i as u128),
                            ty: Type::USIZE,
                            span: expr.span,
                        }),
                    ),
                };
                let value = unknown(lane).ok_or(())?;
                self.store_at(state, selected, &target, value, expr.span, Some(&index))?;
            } else {
                self.take(state, &selected, lane, expr.span)?;
            }
        }
        if writing {
            Ok(Value::Unit)
        } else {
            unknown(&expr.ty).ok_or(())
        }
    }

    fn subslice(
        &mut self,
        state: &mut State,
        expr: &Expr,
        base: &Expr,
        start: &Expr,
        end: &Expr,
    ) -> Checked<Value> {
        let Type::Ptr { mutable, .. } = expr.ty else {
            unreachable!("subslice has a view type");
        };
        let partial = prefix::view(state, base);
        let needs_prefix = partial.is_some() || inline_prefix::data(base).is_some();
        let (mut place, len) = match partial {
            Some(view) => view,
            None => self.array_place(state, base, mutable)?,
        };
        let Value::Int(first) = self.eval(state, start)? else {
            unreachable!()
        };
        let Value::Int(last) = self.eval(state, end)? else {
            unreachable!()
        };
        // Endpoints may have effects. The view targets the backing selected
        // before evaluating them, which must still be live.
        self.live_storage(state, &place, expr.span, None)?;
        let first = state.narrowed(&first).clone();
        let last = state.narrowed(&last).clone();
        let len = state.narrowed(&len).clone();
        let nonnegative = first.min >= 0;
        let ordered = state.less_or_equal(&first, &last);
        let fits = state.less_or_equal(&last, &len);
        if !nonnegative || !ordered || !fits {
            let definite = first.max < 0
                || state.strictly_less(&last, &first)
                || state.strictly_less(&len, &last);
            let array = expression_name(base, self.locals);
            let lower = expression_name(start, self.locals);
            let upper = expression_name(end, self.locals);
            let length = if needs_prefix {
                format!("initialized elements of {array}")
            } else {
                format!("{array}.len()")
            };
            self.fail(
                state,
                "HUE-M001",
                expr.span,
                if needs_prefix { "Slice is not proven inside the initialized prefix" }
                else if definite { "Slice range is outside the view's bounds" }
                else { "Slice range cannot be proven in bounds" },
                definite,
                format!("{}; {}; {}", describe_number(&lower, &first),
                    describe_number(&upper, &last), describe_number(&length, &len)),
                &[
                    (!nonnegative).then(|| format!("0 <= {lower}")),
                    (!ordered).then(|| format!("{lower} <= {upper}")),
                    (!fits).then(|| format!("{upper} <= {length}")),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" && "),
                if definite { "The known endpoints contradict the backing bounds or their required order." }
                else { "The current facts do not establish that the entire half-open range fits." },
                if definite { "Correct the endpoints, or use backing storage that includes the intended range." }
                else { "Bind the endpoints once and guard their order and upper bound, or require those bounds from the caller." },
                vec![Related { span: state.roots[place.root].created, message: "Backing storage originated here".into() }],
            );
            return Err(());
        }
        self.prove("HUE-M001", expr.span);
        // Slice bounds established a nonnegative, representable end-start.
        // Reuse only an existing identity for that checked subtraction (for
        // example a caller's a.len()-1); do not create new arithmetic terms.
        let checked_length = if first.singleton().is_some_and(|n| n > 0)
            && let Type::Int(int) = Type::USIZE
        {
            ArithmeticKey::from_numbers(BinOp::Sub, int, &last, &first)
                .and_then(|key| state.arithmetic_result(&key))
        } else {
            None
        };
        let mut length = if first.singleton() == Some(0) {
            last
        } else if first.symbol.is_some() && first.symbol == last.symbol {
            Number::exact(0)
        } else {
            Number {
                min: (last.min - first.max).max(i128::from(state.strictly_less(&first, &last))),
                max: (last.max - first.min).max(0),
                symbol: None,
            }
        };
        // The three checked endpoint facts imply 0 <= end - start <=
        // len. Keep this value relation rather than making every caller
        // recheck that a view cannot be larger than its backing.
        length.max = length.max.min(len.max);
        if length.symbol.is_none() && length.singleton().is_none() {
            length.symbol = checked_length;
        }
        let offset = place.window.take().map_or_else(
            || first.clone(),
            |window| add_offsets(state.narrowed(&window.start), &first),
        );
        let mut length = Value::Int(length);
        state.track_number(expr.span, &mut length);
        let Value::Int(length) = length else {
            unreachable!()
        };
        if let (Some(left),Some(right)) = (&length.symbol,&len.symbol)
            && left != right
        {
            state.add_bounds([Relation {left:left.clone(),right:right.clone(),strict:false}]);
        }
        place.window = Some(Box::new(SliceWindow {
            start: offset,
            len: length,
        }));
        Ok(Value::Pointer(Pointer {
            instance: None,
            place,
            mutable,
            created: expr.span,
        }))
    }

    fn take(&mut self, state: &mut State, place: &Place, ty: &Type, span: Span) -> Checked<Value> {
        let value = self.inspect_place(state, place, ty, span)?;
        self.record_read(state, place, span, None)?;
        if !ty.is_copy() {
            if native_loan_root(state, &value).is_some()
                || state.roots[place.root].handle.as_deref().is_some_and(|h|h.loan) {
                self.unsupported(state, span, "An owned native loan field cannot be moved or destroyed; the lender retains its complete graph.");
                return Err(());
            }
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
            Value::Shared(root) => self.release_shared(state, root, true, span),
            Value::Watch(root) => self.release_shared(state, root, false, span),
            Value::Owned(root) => {
                let has_allocation =
                    state.roots[root].heap && state.roots[root].capacity() != Some(0);
                if has_allocation {
                    self.report.reached_deallocation = true;
                    let _ =
                        self.resource_permission(state, span, ResourcePermission::Deallocate, None);
                }
                if state.roots[root].may_alias_external {
                    let owner_parameter = state.roots[root].entry_parameter
                        .and_then(|parameter| self.locals.get(parameter.get() - 1))
                        .is_some_and(|parameter| parameter.ty.is_opaque_owner_transfer());
                    if owner_parameter || state.roots[root].owned_parameter.is_some() {
                        let _ = self.record_write(state, &Place::root(root), span, None);
                    } else {
                        let _ = self.opaque_write(
                            state,
                            span,
                            "Cleanup releases storage that existed at function entry.",
                            None,
                        );
                    }
                }
                let storage = &mut state.roots[root];
                let created = storage.created;
                let reason = if storage.heap {
                    "Allocation destroyed here"
                } else {
                    "Data-stack backing lifetime ended here"
                };
                let prior =
                    std::mem::replace(&mut storage.contents, Contents::Invalid(span, reason));
                match prior {
                    Contents::Live(value) => self.drop_value(state, value, span),
                    Contents::Invalid(at, _) | Contents::Uninitialized(at) => {
                        let event = match prior {
                            Contents::Invalid(_, reason) => reason,
                            _ => "Storage has no initialized owner here",
                        };
                        self.fail(
                            state,
                            "HUE-M008",
                            span,
                            "Destruction requires a live owned allocation",
                            true,
                            "the allocation has no live value left to destroy".into(),
                            "one live allocation owned by the value being destroyed",
                            "An earlier operation ended this allocation's lifetime.",
                            "Move the sole owner or remove the repeated destruction.",
                            vec![
                                Related {
                                    span: created,
                                    message: "Allocation originated here".into(),
                                },
                                Related {
                                    span: at,
                                    message: event.into(),
                                },
                            ],
                        );
                    }
                }
            }
            Value::Array(elements) | Value::Record(elements) => {
                for value in elements.into_iter().rev() {
                    self.drop_value(state, value, span);
                }
            }
            Value::Some(value) => self.drop_value(state, *value, span),
            Value::Maybe(Some(payload)) => self.drop_value(state, payload.value, span),
            _ => {}
        }
    }

    fn store(
        &mut self,
        state: &mut State,
        place: Place,
        target: &Expr,
        value: Value,
        span: Span,
    ) -> Checked<()> {
        self.store_at(state, place, target, value, span, None)
    }

    fn store_at(
        &mut self,
        state: &mut State,
        place: Place,
        target: &Expr,
        mut value: Value,
        span: Span,
        index: Option<&Number>,
    ) -> Checked<()> {
        self.check_handle_local(state, &value, span)?;
        if !target.ty.is_copy() && state.roots[place.root].handle.as_deref().is_some_and(|h| h.loan) {
            self.unsupported(state, span, "Replacing an owned field of a native lender requires ownership-preserving mutation support.");
            return Err(());
        }
        self.check_record_transfer(state, &target.ty, &value, span)?;
        // A captured native-loan array destination can become stale while
        // evaluating the RHS (including EndLoan in a call argument).
        // Diagnose the original lifetime before any opaque-write invalidation
        // can overwrite its provenance. The direct array bound was checked
        // before RHS; no supported Loan operation can resize this owner.
        if index.is_some() && matches!(&target.kind, ExprKind::Index(base, _) if matches!(base.ty, Type::HeapArray(_)))
            && native_loan_root(state, &Value::Owned(place.root)).is_some()
        {
            self.live_storage(state, &place, span, None)?;
        }
        if let Some(index) = index
            && let Some(origin) = loan_array_element_origin(state, &place, target)
        {
            // The exact current lender descriptor must still identify this
            // same backing; the captured index cannot authorize a new owner.
            self.record_loan_array_element_write(state, &place, &origin, span, index)?;
        } else {
            self.record_write_at(state, &place, span, None, index)?;
        }
        state.forget_instances(&place);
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
            state.roots[root].initialization = prefix::Initialization::Ordinary;
            let prior = std::mem::replace(&mut state.roots[root].contents, Contents::Live(value));
            if let Contents::Live(old) = prior {
                self.drop_value(state, old, span);
            }
            return Ok(());
        }
        self.live_storage(state, &place, span, None)?;
        if place
            .selectors
            .iter()
            .any(|selector| selector.exact().is_none())
            && !target.ty.is_copy()
        {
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

    fn instruction_inner(
        &mut self,
        state: &mut State,
        instruction: &Instr,
        pending: &mut Vec<invariants::Pending>,
    ) -> Checked<()> {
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
                if inline_prefix::data(target).is_some() || inline_prefix::in_place(&target.ty) {
                    self.unsupported(state,span,"Update initialized elements or append one slot. A whole replacement could overwrite storage behind a live prefix view.");
                    return Err(());
                }
                // Capture the evaluated backing index before the RHS. It may
                // have a different value by the time we commit the write.
                let (place, coordinate) = if let ExprKind::Index(base, index) = &target.kind {
                    let (place, index) = self.index_place(state, target, base, index, true)?;
                    (place, Some(index))
                } else {
                    (self.place(state, target, true)?, None)
                };
                if target.owner_unbox(*op,value) {
                    if !matches!(state.roots[place.root].contents,Contents::Uninitialized(_)|Contents::Invalid(..)) {
                        self.unsupported(state,span,"take_owned requires a vacant local destination.");
                        return Err(());
                    }
                    let ExprKind::Deref(boxed)=&value.kind else {unreachable!()};
                    let Value::Owned(root)=self.eval(state,boxed)? else {return Err(())};
                    if !state.roots[root].heap || state.roots[root].handle.is_some() {
                        self.unsupported(state,span,"take_owned requires the exact live unique boxed allocation.");return Err(());
                    }
                    self.live_storage(state,&Place::root(root),span,None)?;
                    self.record_read(state,&Place::root(root),span,None)?;
                    let Contents::Live(payload)=std::mem::replace(&mut state.roots[root].contents,Contents::Live(Value::Unit)) else {unreachable!()};
                    self.drop_value(state,Value::Owned(root),span);
                    self.store(state,place,target,payload,span)?;
                    return Ok(());
                }
                if target.owner_projection_replace(*op,value) {
                    if !state.roots[place.root].heap || place.selectors.is_empty()
                        || place.selectors.iter().any(|selector|selector.exact().is_none())
                        || state.roots[place.root].handle.as_deref().is_some_and(|h|h.loan) {
                        self.unsupported(state,span,"Replacing an owner requires the exact live storage of a unique boxed record.");
                        return Err(());
                    }
                    self.inspect_place(state,&place,&target.ty,target.span)?;
                }
                // Do not turn this into replacement or an implicit drop. Check
                // before evaluating the move, including a self-assignment.
                if target.owner_refill(*op, value) {
                    let storage = &state.roots[place.root];
                    if let Contents::Live(old) = &storage.contents
                        && !matches!(old, Value::None)
                    {
                        let definite = matches!(old, Value::Owned(_) | Value::Some(_));
                        self.fail(
                            state, "HUE-M008", target.span, "Owner slot is not proven empty",
                            definite, if definite { "this slot still owns a value" } else { "this slot may still own a value" }.into(),
                            "a moved, destroyed or uninitialized local, or an option proven None",
                            "Refilling an occupied slot would lose its existing release obligation.",
                            "Move the previous owner out first, or guard an optional slot with a None check.",
                            vec![Related { span: storage.last_write.unwrap_or(storage.created), message: "Slot last bound here".into() }],
                        );
                        return Err(());
                    }
                    self.prove("HUE-M008", target.span);
                }
                let prior = match op {
                    AssignOp::Set => None,
                    _ => {
                        let prior = self.inspect_place(state, &place, &target.ty, target.span)?;
                        self.record_read(state, &place, target.span, None)?;
                        Some(prior)
                    }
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
                        Some((target, value)),
                    )?;
                }
                self.check_length_store(state, &place, target, &result)?;
                invariants::record_write(pending, &place, target, span);
                self.store_element(state, place, target, result, span, coordinate.as_ref())?;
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
                    // A dead local buffer cannot be read through a retained
                    // view. Release its samples before CFG compaction.
                    if state.roots[root].track_elements {
                        state.reads.retain(|read| read.array != root);
                    }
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
            InstrKind::AssertMethodCoverage(method) => {
                self.fail(
                    state, "HUE-M100", span,
                    &format!("Method '{method}' is unavailable on a possible active variant"),
                    true, String::new(), "a visible, compatible method for every reachable variant",
                    "At least one variant can reach this call without a suitable implementation.",
                    "Guard the call with an 'is' test, match the variants, or add a compatible method for the uncovered variant.",
                    vec![],
                );
                return Err(());
            }
            InstrKind::UncheckedRead(id, read, _) => {
                if self.stage.is_some() {
                    self.stage_error(
                        "HUE-C002",
                        "compile-time evaluation cannot skip bounds verification",
                        span,
                    );
                    return Err(());
                }
                self.report.unchecked_bounds.push(span);
                let Some((base, index, length)) = read.unchecked_array_read() else {
                    self.unsupported(
                        state,
                        span,
                        "Unchecked reads require fixed integer arrays and a local usize index.",
                    );
                    return Err(());
                };
                let (place, extent) = self.array_place(state, base, false)?;
                if state.roots[place.root].initialization != prefix::Initialization::Ordinary
                    || place.window.is_some()
                    || extent.singleton() != Some(length as i128)
                {
                    self.unsupported(
                        state,
                        span,
                        "Unchecked bounds cannot bypass full array initialization or extent.",
                    );
                    return Err(());
                }
                // Evaluate the index normally and charge an access to the
                // whole array. Never insert an inequality, narrow the index,
                // attach an element identity or infer a value from storage.
                self.eval(state, index)?;
                self.record_read(state, &place, read.span, None)?;
                state.bind(
                    *id,
                    span,
                    Contents::Live(unknown(&read.ty).expect("integer load")),
                );
            }
            InstrKind::Trust(condition, _) => {
                if self.stage.is_some() {
                    self.stage_error(
                        "HUE-C002",
                        "compile-time evaluation cannot introduce a trust premise",
                        span,
                    );
                    return Err(());
                }
                self.report.local_trust.push(span);
                // Check every operand against the incoming state. A premise
                // never discharges the safety of evaluating itself.
                let Value::Bool(known) = self.eval_proof(state, condition)? else {
                    unreachable!("trust conditions are comparisons")
                };
                if known == Some(false) || !self.assume(state, condition, true) {
                    self.fail(
                        state,
                        "HUE-M101",
                        span,
                        "Trusted premise contradicts the current path",
                        true,
                        "the premise cannot hold on this path".into(),
                        &expression_name(condition, self.locals),
                        "The established scalar facts contradict this assumption.",
                        "Correct the premise or handle the failing case before this statement.",
                        vec![],
                    );
                    return Err(());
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
            InstrKind::ApplyContract {
                callee,
                arguments,
                guarantees,
            } => {
                let previous = std::mem::replace(&mut self.proving_assertion, true);
                let result = self.apply_verified_contract(
                    state,
                    *callee,
                    arguments,
                    guarantees,
                    instruction.span,
                );
                self.proving_assertion = previous;
                result?;
            }
        }
        Ok(())
    }

    fn apply_verified_contract(
        &mut self,
        state: &mut State,
        callee: usize,
        arguments: &[Expr],
        guarantees: &[Expr],
        span: Span,
    ) -> Checked<()> {
        if arguments
            .iter()
            .chain(guarantees)
            .any(|expression| !is_read_only(expression) || !expression_has_no_calls(expression))
        {
            self.unsupported(state, span, "Contract applications need pure arguments and guarantees without runtime calls or storage changes.");
            return Err(());
        }
        if self.stage.is_some() {
            self.stage_error("HUE-C002", "symbolic contract applications require completed verification after concrete compile-time evaluation", span);
            return Err(());
        }
        let signature = &self.signatures[callee];
        let declaration = signature.declaration;
        let related = |message: &str| {
            vec![Related {
                span: declaration,
                message: message.into(),
            }]
        };
        if !self.verified_callees[callee] || signature.call_permissions.is_none() {
            self.reached_calls
                .insert((span.file, span.start, span.end, callee));
            self.fail(
                state,
                "HUE-M098",
                span,
                "Contract application has no completed proof",
                false,
                signature.name.clone(),
                "an independently verified, unconditional contract",
                "The proof is circular, failed verification, or has an unresolved premise.",
                "Verify the named contract independently and break any cycle in the proof calls.",
                related("Contract declared here"),
            );
            return Err(());
        }
        self.call(state, callee, arguments, AllocationEffect::Free, &[], span, false)?;
        for guarantee in guarantees {
            if matches!(self.eval_proof(state, guarantee)?, Value::Bool(Some(false)))
                || !self.assume(state, guarantee, true)
            {
                self.fail(
                    state,
                    "HUE-M098",
                    span,
                    "Verified guarantee conflicts with facts at this application",
                    false,
                    expression_name(guarantee, self.locals),
                    "a guarantee consistent with the current memory and values",
                    "The guarantee could not be transferred to this call state.",
                    "Check the arguments and the contract's guarantee for this storage.",
                    related("Guarantee declared by this contract"),
                );
                return Err(());
            }
        }
        self.prove("HUE-M098", span);
        Ok(())
    }
}

// A scoped native loan has a precise synthetic nonowning root for each
// closed owned leaf. Only an actual direct indexed Copy store into a
// still-live HeapArray field carries this special provenance. An optional
// or otherwise ambiguous origin, pointer-based write, owner transfer,
// resize, or stale/replaced field follows the original conservative path.
fn loan_array_element_origin(state: &State, place: &Place, target: &Expr) -> Option<Place> {
    let ExprKind::Index(base, _) = &target.kind else { return None; };
    let Type::HeapArray(item) = &base.ty else { return None; };
    if item.as_ref() != &target.ty || !item.is_copy() || !item.heap_payload()
        || unknown(item).is_none() || place.window.is_some()
        || place.selectors.len() != 1 || place.variant_guard().is_some()
        || !state.native_loan_active
    { return None; }
    let leaf = &state.roots[place.root];
    if leaf.heap || !leaf.may_alias_external || leaf.entry_parameter.is_some()
        || leaf.owned_parameter.is_some() || leaf.handle.is_some()
        || leaf.text_origin_only || state.statics.definition(place.root).is_some()
        || leaf.initialization != prefix::Initialization::Ordinary
        || !matches!(leaf.contents, Contents::Live(Value::AbstractArray(_) | Value::Array(_)))
    { return None; }
    let [origin] = leaf.text_backing.as_deref()? else { return None; };
    if origin.window.is_some() || origin.selectors.is_empty()
        || origin.selectors.iter().any(|s| s.tag.is_some() || s.exact().is_none())
        || origin.root == place.root
    { return None; }
    let parent = &state.roots[origin.root];
    if parent.heap || parent.may_alias_external || parent.entry_parameter.is_some()
        || parent.owned_parameter.is_some() || state.statics.definition(origin.root).is_some()
        || !parent.handle.as_deref().is_some_and(|h| h.loan && !h.borrowed && h.status == HandleStatus::Live)
        || !matches!(peek_place(state, origin), Some(Value::Owned(id)) if *id == place.root)
    { return None; }
    Some(origin.clone())
}

fn write_projected(
    parent: &mut Value,
    selectors: &[Selector],
    ty: &Type,
    value: Value,
    replaced: &mut Vec<Value>,
) -> bool {
    let Some((selector, rest)) = selectors.split_first() else {
        replaced.push(std::mem::replace(parent, value));
        return true;
    };
    let (Value::Array(items) | Value::Record(items)) = parent else {
        return matches!(parent, Value::AbstractArray(_)) && ty.is_copy() && unknown(ty).is_some();
    };
    if let Some(index) = selector.exact() {
        return items
            .get_mut(index)
            .is_some_and(|item| write_projected(item, rest, ty, value, replaced));
    }
    let Some(value) = unknown(ty) else {
        return false;
    };
    let range = selector.within(items.len());
    items[range]
        .iter_mut()
        .all(|item| write_projected(item, rest, ty, value.clone(), replaced))
}

fn array_kind(ty: &Type, heap: bool) -> &'static str {
    match ty {
        Type::Inline(..) => "fixed array",
        Type::HeapArray(_) => "growable array",
        Type::DataArray(..) => "data-stack array",
        Type::Ptr { inner, .. } => array_kind(inner, heap),
        Type::Slice(_) if heap => "growable array",
        _ => "slice",
    }
}

fn valid_indices(length: i128) -> String {
    match length {
        0 => "The array has no valid indices".into(),
        1 => "The only valid index is 0".into(),
        2 => "Valid indices are 0, 1".into(),
        3 => "Valid indices are 0, 1, 2".into(),
        _ => format!("Valid indices are 0 through {}", length - 1),
    }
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
    let width = len.singleton().filter(|length| *length <= int.limits().1)?;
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
        ExprKind::Bool(value) => value.to_string(),
        ExprKind::None => "None".into(),
        ExprKind::Local(usize::MAX) => "result".into(),
        ExprKind::Local(id) => locals
            .get(*id)
            .map_or_else(|| "binding".into(), |local| local.name.clone()),
        ExprKind::Static(definition) => definition.name.clone(),
        ExprKind::OldStatic(definition) => format!("old({})", definition.name),
        ExprKind::Old {
            element: Some(item),
            fields,
            ..
        } => {
            let mut name = expression_name(item, locals);
            if let ([field], Type::Record(row)) = (fields.as_slice(), &item.ty) {
                name.push('.');
                name.push_str(&row.fields[*field].name);
            }
            format!("old({name})")
        }
        ExprKind::Old {
            parameter,
            deref,
            fields,
            ..
        } => ghost::old_name(locals, *parameter, *deref, fields),
        ExprKind::MemoryPredicate(op, operands) => {
            let names: Vec<_> = operands
                .iter()
                .map(|arg| expression_name(arg, locals))
                .collect();
            format!("{}({})", op.name(), names.join(", "))
        }
        ExprKind::Borrow {
            place,
            raw: false,
            mutable,
        } => format!(
            "&{}{}",
            if *mutable { "mut " } else { "" },
            expression_name(place, locals)
        ),
        ExprKind::Deref(inner) => format!("*{}", expression_name(inner, locals)),
        ExprKind::Neg(inner) => format!("-{}", expression_name(inner, locals)),
        ExprKind::IntCast(inner)|ExprKind::EnumRetype(inner) => format!("{}({})", expr.ty, expression_name(inner, locals)),
        ExprKind::Inner(inner) => format!("{}.inner()", expression_name(inner, locals)),
        ExprKind::Len(inner) => format!("{}.len()", expression_name(inner, locals)),
        ExprKind::DataCapacity(inner) => format!("{}.capacity()", expression_name(inner, locals)),
        ExprKind::Field(base, field) => match &base.ty {
            Type::Record(layout) => format!(
                "{}.{}",
                if matches!(base.kind, ExprKind::Deref(_)) {
                    format!("({})", expression_name(base, locals))
                } else {
                    expression_name(base, locals)
                },
                layout.fields[*field].name
            ),
            _ => "field".into(),
        },
        ExprKind::Index(base, index) => format!(
            "{}[{}]",
            expression_name(base, locals),
            expression_name(index, locals)
        ),
        ExprKind::Subslice { base, start, end } => format!(
            "{}[{}..{}]",
            expression_name(base, locals),
            expression_name(start, locals),
            expression_name(end, locals),
        ),
        ExprKind::Binary(
            op @ (BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem),
            left,
            right,
        ) => {
            let operator = match op {
                BinOp::Add => "+",
                BinOp::Sub => "-",
                BinOp::Mul => "*",
                BinOp::Div => "/",
                BinOp::Rem => "%",
                _ => unreachable!(),
            };
            format!(
                "({} {operator} {})",
                expression_name(left, locals),
                expression_name(right, locals)
            )
        }
        _ => "expression".into(),
    }
}
impl Checker<'_> {
    // A call has no stable place to peek at when refining the two successors.
    // Save the actual comparison operands, never replay the call or substitute
    // its arguments after evaluation. The caller preserves the state on
    // the corresponding short-circuit edge.
    fn eval_branch(
        &mut self,
        state: &mut State,
        expr: &Expr,
        comparison: &mut Option<(BinOp, Number, Number)>,
    ) -> Checked<Value> {
        // Indexed operands have already been evaluated against a particular
        // backing. A second lookup through peek_value can lose their identity.
        let indexed = |e: &Expr| {
            matches!(&e.kind, ExprKind::Index(..))
                || matches!(&e.kind, ExprKind::Field(base, _) if matches!(base.kind, ExprKind::Index(..)))
        };
        if self.stage.is_none()
            && let ExprKind::Binary(
                op @ (BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne),
                left,
                right,
            ) = &expr.kind
            && matches!(left.ty, Type::Int(_))
            && (indexed(left)
                || indexed(right)
                || !matches!(op, BinOp::Eq | BinOp::Ne) && !expression_has_no_calls(expr))
        {
            let Value::Int(left) = self.eval(state, left)? else {
                unreachable!()
            };
            let Value::Int(right) = self.eval(state, right)? else {
                unreachable!()
            };
            let known = compare_numbers(state, *op, &left, &right).expect("integer order");
            *comparison = Some((*op, left, right));
            return Ok(Value::Bool(known));
        }
        self.eval(state, expr)
    }

    // Keep SIMD-specific temporaries off recursive scalar/CTFE evaluation frames.
    #[inline(never)]
    fn eval_simd(&mut self, state: &mut State, expr: &Expr) -> Checked<Value> {
        let at = expr.span;
        match &expr.kind {
            ExprKind::Simd(op,args) if args.len()==1 && matches!(expr.ty,Type::CFloat(_) | Type::Bool) && matches!(args[0].ty,Type::CFloat(_)) => {
                use crate::ir::SimdOp::*;
                let Type::CFloat(width)=args[0].ty else {unreachable!()};
                let Value::ForeignFloat(raw)=self.eval(state,&args[0])? else {return Err(());};
                let sign=1u64<<(width-1);
                let magnitude=if width==32 {0x7fffffffu64} else {0x7fffffffffffffffu64};
                let exponent=if width==32 {0x7f800000u64} else {0x7ff0000000000000u64};
                match op {
                    FloatAbs=>Ok(Value::ForeignFloat(raw.map(|v|v&magnitude))),
                    // Ordinary runtime proofs still do not infer hardware floating results.
                    FloatSqrt|FloatFract if self.stage.is_some()=>{
                        if let Some(bits)=raw.and_then(|r|ctfe::float_sqrt_fract(width,r,*op==FloatSqrt)){Ok(Value::ForeignFloat(Some(bits)))}else{
                            self.stage_error("HUE-C003","compile-time floating operation requires an exact non-NaN result",expr.span);Err(())
                        }
                    }
                    FloatSqrt|FloatFract=>Ok(Value::ForeignFloat(None)),
                    FloatTrunc|FloatFloor|FloatCeil|FloatRound|FloatRoundTiesEven=>Ok(Value::ForeignFloat(raw.map(|v|{
                        if v&magnitude>=exponent{return v;}
                        if width==32 {
                            let x=f32::from_bits(v as u32);
                            let y=match op{FloatTrunc=>x.trunc(),FloatFloor=>x.floor(),FloatCeil=>x.ceil(),FloatRound=>x.round(),_=>x.round_ties_even()};
                            y.to_bits() as u64
                        } else {
                            let x=f64::from_bits(v);
                            let y=match op{FloatTrunc=>x.trunc(),FloatFloor=>x.floor(),FloatCeil=>x.ceil(),FloatRound=>x.round(),_=>x.round_ties_even()};
                            y.to_bits()
                        }
                    }))),
                    FloatIsNan=>Ok(Value::Bool(raw.map(|v|v&magnitude>exponent))),
                    FloatIsFinite=>Ok(Value::Bool(raw.map(|v|v&magnitude<exponent))),
                    FloatIsInfinite=>Ok(Value::Bool(raw.map(|v|v&magnitude==exponent))),
                    FloatIsSignPositive=>Ok(Value::Bool(raw.map(|v|v&sign==0))),
                    FloatIsSignNegative=>Ok(Value::Bool(raw.map(|v|v&sign!=0))),
                    _=>Err(()),
                }
            }
            ExprKind::Simd(op @ (crate::ir::SimdOp::PtrsFromSlice | crate::ir::SimdOp::PtrsFromSliceSelect),args)=>self.simd_ptrs_from_slice(state,*op,args,expr),
            ExprKind::Simd(op @ (crate::ir::SimdOp::GatherPointers | crate::ir::SimdOp::GatherPointersSelect | crate::ir::SimdOp::ScatterPointers | crate::ir::SimdOp::ScatterPointersSelect),args)=>self.simd_pointer_memory(state,*op,args,expr),
            ExprKind::Simd(op @ (crate::ir::SimdOp::LoadChunkProven | crate::ir::SimdOp::StoreChunkProven | crate::ir::SimdOp::LoadChunkOr | crate::ir::SimdOp::StoreChunkIfPresent), args) => self.simd_chunk_memory(state, *op, args, expr),
            ExprKind::Simd(
                op @ (crate::ir::SimdOp::FromSlice
                | crate::ir::SimdOp::CopyToSlice
                | crate::ir::SimdOp::LoadOr
                | crate::ir::SimdOp::LoadOrDefault
                | crate::ir::SimdOp::LoadSelect
                | crate::ir::SimdOp::StoreSelect
                | crate::ir::SimdOp::LoadSelectProven
                | crate::ir::SimdOp::StoreSelectProven),
                args,
            ) => self.simd_slice(state, *op, args, expr),
            ExprKind::Simd(
                op @ (crate::ir::SimdOp::GatherOr
                | crate::ir::SimdOp::GatherOrDefault
                | crate::ir::SimdOp::GatherSelect
                | crate::ir::SimdOp::GatherProven
                | crate::ir::SimdOp::Scatter
                | crate::ir::SimdOp::ScatterSelect
                | crate::ir::SimdOp::ScatterProven
                | crate::ir::SimdOp::GatherSelectProven
                | crate::ir::SimdOp::ScatterSelectProven),
                args,
            ) => self.simd_indexed(state, *op, args, expr),
            ExprKind::Simd(
                op @ (crate::ir::SimdOp::LaneExtract
                | crate::ir::SimdOp::LaneExtractOr
                | crate::ir::SimdOp::LaneReplace
                | crate::ir::SimdOp::LaneReplaceChecked
                | crate::ir::SimdOp::LaneSet
                | crate::ir::SimdOp::LaneSetChecked),
                args,
            ) => self.simd_lane(state, *op, args, expr),
            ExprKind::Simd(
                op @ (crate::ir::SimdOp::Swizzle
                | crate::ir::SimdOp::SwizzleOr
                | crate::ir::SimdOp::Shuffle
                | crate::ir::SimdOp::ShuffleOr),
                args,
            ) => self.simd_permute(state, *op, args, expr),
            ExprKind::Simd(
                op @ (crate::ir::SimdOp::RotateLanesLeft
                | crate::ir::SimdOp::RotateLanesRight
                | crate::ir::SimdOp::ShiftLanesLeft
                | crate::ir::SimdOp::ShiftLanesRight),
                args,
            ) => self.simd_rotate(state, *op, args, expr),
            ExprKind::Simd(
                op @ (crate::ir::SimdOp::ProvenAdd
                | crate::ir::SimdOp::ProvenSub
                | crate::ir::SimdOp::ProvenMul
                | crate::ir::SimdOp::ProvenDiv
                | crate::ir::SimdOp::ProvenRem
                | crate::ir::SimdOp::DivOr
                | crate::ir::SimdOp::RemOr
                | crate::ir::SimdOp::IntClamp
                | crate::ir::SimdOp::AddOr
                | crate::ir::SimdOp::SubOr
                | crate::ir::SimdOp::MulOr
                | crate::ir::SimdOp::ClampOr),
                args,
            ) => self.simd_proven_arithmetic(state, *op, args, expr),
            ExprKind::Simd(crate::ir::SimdOp::ByteReshape{encode,order},args)=>self.simd_bytes(state,*encode,*order,args,expr),
            ExprKind::Simd(
                op @ (crate::ir::SimdOp::NumericCast
                | crate::ir::SimdOp::ProvenCast
                | crate::ir::SimdOp::FloatToIntProven
                | crate::ir::SimdOp::ToBits
                | crate::ir::SimdOp::FromBits
                | crate::ir::SimdOp::MaskCast
                | crate::ir::SimdOp::MaskToSimd
                | crate::ir::SimdOp::MaskFromSimd
                | crate::ir::SimdOp::MaskFromNonzero),
                args,
            ) => self.simd_cast(state, *op, args, expr),
            ExprKind::Simd(op @ (crate::ir::SimdOp::MaskClamp|crate::ir::SimdOp::MaskClampOr),args)=>{
                use crate::ir::SimdOp;
                let Type::SimdMask(_,n)=expr.ty else{return Err(());};
                let mut values=Vec::new();
                for arg in args { values.push(self.eval(state,arg)?); }
                // A repeated direct local cannot change between the two reads.
                if matches!((&args[1].kind,&args[2].kind),(ExprKind::Local(a),ExprKind::Local(b)) if a==b){
                    if *op==SimdOp::MaskClamp {for _ in 0..n {self.prove("HUE-M007",expr.span);}}
                    return Ok(values[1].clone());
                }
                let at=|j:usize,i:usize|match &values[j]{
                    Value::Array(lanes)=>match lanes.get(i){Some(Value::Bool(b))=>*b,_=>None},
                    _=>None
                };
                let mut lanes=Vec::new();
                for i in 0..n {
                    let (x,lo,hi)=(at(0,i),at(1,i),at(2,i));
                    let ordered=lo==Some(false)||hi==Some(true);
                    let invalid=lo==Some(true)&&hi==Some(false);
                    if *op==SimdOp::MaskClamp {
                        if !ordered{
                            self.fail(state,"HUE-M007",expr.span,"SIMD mask clamp bounds are not proven ordered",invalid,format!("lane {i}"),"lower <= upper","Every mask clamp lane must have ordered false/true limits.","Use proven bounds or Mask::clamp_or with an explicit fallback.",vec![]);
                            return Err(());
                        }
                        self.prove("HUE-M007",expr.span);
                    }
                    let mut results=[false;2];
                    for a in [false,true] {for b in [false,true] {for c in [false,true] {
                        if x.is_some_and(|v|v!=a)||lo.is_some_and(|v|v!=b)||hi.is_some_and(|v|v!=c){continue;}
                        if b&&!c {
                            match at(3,i){Some(v)=>results[v as usize]=true,None=>results=[true,true]}
                        }else{results[((a||b)&&c) as usize]=true;}
                    }}}
                    lanes.push(Value::Bool(match results{[true,false]=>Some(false),[false,true]=>Some(true),_=>None}));
                }
                Ok(Value::Array(lanes))
            }
            ExprKind::Simd(crate::ir::SimdOp::FloatClamp, args) => {
                let Type::Simd(l, n) = &expr.ty else {
                    return Err(());
                };
                let Type::CFloat(width) = l.as_ref() else {
                    return Err(());
                };
                self.eval(state, &args[0])?;
                let low = self.eval(state, &args[1])?;
                let high = self.eval(state, &args[2])?;
                let value = |v: &Value, i: usize| match v {
                    Value::Array(lanes) => match lanes.get(i) {
                        Some(Value::ForeignFloat(Some(bits))) => Some(*bits),
                        _ => None,
                    },
                    _ => None,
                };
                for i in 0..*n {
                    let ordered = match (value(&low, i), value(&high, i)) {
                        (Some(a), Some(b)) => Some(if *width == 32 {
                            f32::from_bits(a as u32) <= f32::from_bits(b as u32)
                        } else {
                            f64::from_bits(a) <= f64::from_bits(b)
                        }),
                        _ => None,
                    };
                    if ordered != Some(true) {
                        self.fail(state,"HUE-M007",expr.span,"Floating SIMD clamp bounds are not proven ordered",ordered==Some(false),format!("lane {i}"),"lower <= upper and neither bound NaN","The compiler cannot establish an ordered range for every floating lane.","Use exact known bounds or clamp_or with an explicit fallback.",vec![]);
                        return Err(());
                    }
                    self.prove("HUE-M007", expr.span);
                }
                unknown(&expr.ty).ok_or(())
            }
            ExprKind::Simd(op, args) if op.is_bit_transform() || op.is_reduce_integer() => {
                self.simd_bit_reduce(state, *op, args, expr)
            }
            ExprKind::Simd(crate::ir::SimdOp::ExtractRange, args) => {
                let Type::Simd(l, n) = &args[0].ty else {
                    return Err(());
                };
                let Type::Simd(_, m) = &expr.ty else {
                    return Err(());
                };
                let input = self.eval(state, &args[0])?;
                let Value::Int(start) = self.eval(state, &args[1])? else {
                    return Err(());
                };
                let bound = Number::exact((*n - *m) as i128);
                let start = state.narrowed(&start).clone();
                if start.min < 0 || !state.less_or_equal(&start, &bound) {
                    self.fail(
                        state,
                        "HUE-M001",
                        at,
                        "SIMD extraction range is not proven in bounds",
                        start.min > bound.max,
                        describe_number("first lane", &start),
                        &format!("first lane <= {}", bound.max),
                        "The entire output payload must fit inside the input vector.",
                        "Prove the start is within the allowed range.",
                        vec![],
                    );
                    return Err(());
                }
                self.prove("HUE-M001", at);
                if let (Some(i), Value::Array(lanes)) = (start.singleton(), input) {
                    Ok(Value::Array(lanes[i as usize..i as usize + *m].to_vec()))
                } else {
                    Ok(Value::Array(vec![unknown(l).ok_or(())?; *m]))
                }
            }
            ExprKind::Simd(crate::ir::SimdOp::BorrowArray, args) => {
                let Type::Ptr { inner: vector, .. } = &args[0].ty else {
                    return Err(());
                };
                let Type::Simd(l, n) = vector.as_ref() else {
                    return Err(());
                };
                let Type::Ptr { mutable, .. } = expr.ty else {
                    return Err(());
                };
                let Value::Pointer(pointer) = self.eval(state, &args[0])? else {
                    return Err(());
                };
                self.simd_borrow(state, pointer, l, *n, mutable, at)
            }
            ExprKind::Simd(op, args) => {
                use crate::ir::SimdOp;
                let mut values = Vec::new();
                for arg in args {
                    values.push(self.eval(state, arg)?);
                }
                match (op, values.as_slice()) {
                    (SimdOp::InterleavePair | SimdOp::DeinterleavePair, [a, b]) => {
                        let (lane, n) = match &args[0].ty {
                            Type::Simd(l, n) => (l.as_ref().clone(), *n),
                            Type::SimdMask(_, n) => (Type::Bool, *n),
                            _ => return Err(()),
                        };
                        let materialize = |v: &Value| -> Checked<Vec<Value>> {
                            if let Value::Array(lanes) = v {
                                Ok(lanes.clone())
                            } else {
                                Ok(vec![unknown(&lane).ok_or(())?; n])
                            }
                        };
                        let a = materialize(a)?;
                        let b = materialize(b)?;
                        let mut halves = Vec::new();
                        for half in 0..2 {
                            let mut result = Vec::new();
                            for i in 0..n {
                                let index = if *op == SimdOp::InterleavePair {
                                    half * n + i
                                } else {
                                    i * 2 + half
                                };
                                let (which, idx) = if *op == SimdOp::InterleavePair {
                                    (index % 2, index / 2)
                                } else {
                                    (index / n, index % n)
                                };
                                result.push(if which == 0 {
                                    a[idx].clone()
                                } else {
                                    b[idx].clone()
                                });
                            }
                            halves.push(Value::Array(result));
                        }
                        Ok(Value::Array(halves))
                    }
                    (SimdOp::LaneCount, [_]) => {
                        let (Type::Simd(_, n) | Type::SimdMask(_, n)) = args[0].ty else {
                            return Err(());
                        };
                        Ok(Value::Int(Number::exact(n as i128)))
                    }
                    (op, [Value::Array(a)]) if op.is_extended_integer() => {
                        self.simd_integer_facts(state, *op, a, None, &expr.ty)
                    }
                    (op, [Value::Array(a), Value::Array(b)]) if op.is_extended_integer() => {
                        self.simd_integer_facts(state, *op, a, Some(b), &expr.ty)
                    }
                    (SimdOp::FromArray | SimdOp::ToArray, [Value::Array(lanes)]) => {
                        Ok(Value::Array(lanes.clone()))
                    }
                    (SimdOp::MaskFromArray | SimdOp::MaskToArray, [Value::Array(lanes)]) => {
                        Ok(Value::Array(lanes.clone()))
                    }
                    (SimdOp::MaskSplat, [value]) => {
                        let Type::SimdMask(_, n) = expr.ty else {
                            unreachable!()
                        };
                        Ok(Value::Array(vec![value.clone(); n]))
                    }
                    (SimdOp::MaskFromBitmask, [Value::Int(bits)]) => {
                        let Type::SimdMask(_, n) = expr.ty else {
                            unreachable!()
                        };
                        let known = state.narrowed(bits).singleton();
                        Ok(Value::Array(
                            (0..n)
                                .map(|i| Value::Bool(known.map(|bits| bits & (1i128 << i) != 0)))
                                .collect(),
                        ))
                    }
                    (SimdOp::MaskFirstSet | SimdOp::MaskLastSet, [mask]) => {
                        let Type::SimdMask(_, n) = args[0].ty else {
                            return Err(());
                        };
                        let lanes = if let Value::Array(lanes) = mask {
                            lanes.clone()
                        } else {
                            vec![Value::Bool(None); n]
                        };
                        let indices = if *op == SimdOp::MaskFirstSet {
                            (0..n).collect::<Vec<_>>()
                        } else {
                            (0..n).rev().collect::<Vec<_>>()
                        };
                        let mut possible = Vec::new();
                        let mut guaranteed = false;
                        for i in indices {
                            if !matches!(lanes[i], Value::Bool(Some(false))) {
                                possible.push(i);
                            }
                            if matches!(lanes[i], Value::Bool(Some(true))) {
                                guaranteed = true;
                                break;
                            }
                        }
                        if possible.is_empty() {
                            Ok(Value::None)
                        } else {
                            let value = Value::Int(Number {
                                min: *possible.iter().min().unwrap() as i128,
                                max: *possible.iter().max().unwrap() as i128,
                                symbol: None,
                            });
                            if guaranteed {
                                Ok(Value::Some(Box::new(value)))
                            } else {
                                Ok(Value::Maybe(Some(Box::new(PresentPayload {
                                    value,
                                    bounds: vec![],
                                    absent_bounds: vec![],
                                    present_key: None,
                                    outcome_token: None,
                                }))))
                            }
                        }
                    }
                    (SimdOp::MaskSelect, [Value::Array(m), Value::Array(a), Value::Array(b)]) => {
                        let lane = match &expr.ty {
                            Type::Simd(l, _) => l.as_ref().clone(),
                            Type::SimdMask(..) => Type::Bool,
                            _ => return Err(()),
                        };
                        Ok(Value::Array(
                            m.iter()
                                .zip(a)
                                .zip(b)
                                .map(|((m, a), b)| match m {
                                    Value::Bool(Some(true)) => Ok(a.clone()),
                                    Value::Bool(Some(false)) => Ok(b.clone()),
                                    _ => unknown(&lane).ok_or(()),
                                })
                                .collect::<Checked<Vec<_>>>()?,
                        ))
                    }
                    (SimdOp::MaskToBitmask, [Value::Array(lanes)]) => {
                        let mut low = 0i128;
                        let mut high = 0i128;
                        for (i, lane) in lanes.iter().enumerate() {
                            if !matches!(lane, Value::Bool(Some(false))) {
                                high |= 1i128 << i;
                            }
                            if matches!(lane, Value::Bool(Some(true))) {
                                low |= 1i128 << i;
                            }
                        }
                        Ok(Value::Int(Number {
                            min: low,
                            max: high,
                            symbol: None,
                        }))
                    }
                    (SimdOp::MaskAny | SimdOp::MaskAll, [Value::Array(lanes)]) => {
                        let all = *op == SimdOp::MaskAll;
                        let decisive = lanes
                            .iter()
                            .any(|v| matches!(v,Value::Bool(Some(value)) if *value != all));
                        let complete = lanes.iter().all(|v| matches!(v, Value::Bool(Some(_))));
                        Ok(Value::Bool(if decisive {
                            Some(!all)
                        } else if complete {
                            Some(all)
                        } else {
                            None
                        }))
                    }
                    (SimdOp::MaskNot, [Value::Array(lanes)]) => Ok(Value::Array(
                        lanes
                            .iter()
                            .map(|v| {
                                Value::Bool(if let Value::Bool(b) = v {
                                    b.map(|b| !b)
                                } else {
                                    None
                                })
                            })
                            .collect(),
                    )),
                    (
                        SimdOp::MaskAnd | SimdOp::MaskOr | SimdOp::MaskXor,
                        [Value::Array(a), Value::Array(b)],
                    ) => Ok(Value::Array(
                        a.iter()
                            .zip(b)
                            .map(|(a, b)| {
                                let a = if let Value::Bool(a) = a { *a } else { None };
                                let b = if let Value::Bool(b) = b { *b } else { None };
                                let v = match (op, a, b) {
                                    (SimdOp::MaskAnd, Some(false), _)
                                    | (SimdOp::MaskAnd, _, Some(false)) => Some(false),
                                    (SimdOp::MaskOr, Some(true), _)
                                    | (SimdOp::MaskOr, _, Some(true)) => Some(true),
                                    (SimdOp::MaskAnd, Some(a), Some(b)) => Some(a && b),
                                    (SimdOp::MaskOr, Some(a), Some(b)) => Some(a || b),
                                    (SimdOp::MaskXor, Some(a), Some(b)) => Some(a ^ b),
                                    _ => None,
                                };
                                Value::Bool(v)
                            })
                            .collect(),
                    )),
                    (SimdOp::Splat, [value]) if matches!(expr.ty, Type::Simd(..)) => {
                        self.check_handle_local(state,value,at)?;
                        let Type::Simd(_, n) = expr.ty else {
                            unreachable!()
                        };
                        Ok(Value::Array(vec![value.clone(); n]))
                    }
                    (SimdOp::PtrAddr|SimdOp::PtrFromAddrUnproven,[_])=>unknown(&expr.ty).ok_or(()),
                    (SimdOp::PtrWithAddrUnproven,[_,_])=>unknown(&expr.ty).ok_or(()),
                    (SimdOp::PtrCast,[Value::Array(values)])=>{
                        let Type::Simd(src,_)=&args[0].ty else{return Err(());};
                        let Type::Simd(dst,_)=&expr.ty else{return Err(());};
                        let (Type::RawPtr{inner:src,..},Type::RawPtr{inner:dst,mutable})=(src.as_ref(),dst.as_ref()) else{return Err(());};
                        if src!=dst{return unknown(&expr.ty).ok_or(());}
                        Ok(Value::Array(values.iter().map(|value|match value{
                            Value::RawPointer(Some(pointer))=>{let mut pointer=pointer.clone();pointer.mutable &= *mutable;Value::RawPointer(Some(pointer))},
                            _=>Value::RawPointer(None)
                        }).collect()))
                    }
                    (SimdOp::PtrWrappingOffset{..},[Value::Array(pointers),Value::Array(offsets)])=>{
                        Ok(Value::Array(pointers.iter().zip(offsets).map(|(p,o)|{
                            if matches!(o,Value::Int(n) if state.narrowed(n).singleton()==Some(0)){p.clone()}else{Value::RawPointer(None)}
                        }).collect()))
                    }
                    (SimdOp::PtrIsNull,[Value::Array(lanes)])=>Ok(Value::Array(lanes.iter().map(|v|Value::Bool(if matches!(v,Value::RawPointer(Some(_))){Some(false)}else{None})).collect())),
                    (SimdOp::Compare(op), [Value::Array(a), Value::Array(b)]) => Ok(Value::Array(
                        a.iter()
                            .zip(b)
                            .map(|(a, b)| {
                                let known = if let (Value::Int(a), Value::Int(b)) = (a, b) {
                                    compare_numbers(
                                        state,
                                        *op,
                                        state.narrowed(a),
                                        state.narrowed(b),
                                    )
                                    .flatten()
                                } else {
                                    None
                                };
                                Value::Bool(known)
                            })
                            .collect(),
                    )),
                    _ => unknown(&expr.ty).ok_or(()),
                }
            }
            _ => unreachable!("SIMD evaluator receives SIMD expressions"),
        }
    }
    fn eval(&mut self, state: &mut State, expr: &Expr) -> Checked<Value> {
        if expr.ty.contains_subset_reference()&&expr.ty.shared_copy_subset_pointee().is_none(){
            self.unsupported(state,expr.span,"Shared enum subset references cannot be stored or embedded");return Err(());
        }
        let mut value=self.eval_inner(state,expr)?;
        // A valid statically typed subset at a by-value boundary supplies
        // its exact discriminant domain. The only new nontrivial conversion
        // is EnumRetype, which independently proves membership below.
        // Stored scalar snapshots, not locations, own these facts.
        if let Type::Record(record)=&expr.ty && let Some(set)=record.enum_subset(){
            let Value::Record(fields)=&mut value else{
                self.unsupported(state,expr.span,"Enum subset must carry its parent record");return Err(());
            };
            let Some(tag@Value::Int(_))=fields.first_mut() else{
                self.unsupported(state,expr.span,"Enum subset must carry its numeric discriminant");return Err(());
            };
            state.track_number(expr.span,tag);
            let Value::Int(number)=tag else{unreachable!()};
            let Some(possible)=state.variant_facts.possible(state.narrowed(number)) else{
                self.unsupported(state,expr.span,"Enum subset discriminant exceeded its bounded proof domain");return Err(());
            };
            let mask=possible&set.mask;
            if mask==0{
                self.unsupported(state,expr.span,"Enum subset value conflicts with its declared domain");return Err(());
            }
            if let Some(symbol)=&number.symbol{state.variant_facts.set(symbol,mask);}
            let (min,max)=variant_facts::bounds(mask);
            if !state.narrow(number,min,max){return Err(());}
            let narrowed=state.narrowed(number).clone();
            // A previously unsymbolized exact number needs no state fact.
            *number=Number{min,max,symbol:narrowed.symbol};
        }
        Ok(value)
    }

    fn eval_inner(&mut self, state: &mut State, expr: &Expr) -> Checked<Value> {
        let at = expr.span;
        if inline_prefix::in_place(&expr.ty) || inline_prefix::data(expr).is_some() {
            self.unsupported(state, at, "The uninitialized tail of an inline buffer cannot be copied. Borrow the record or use a proven prefix view.");
            return Err(());
        }
        if self.stage.is_some() {
            self.check_staged_expression(state, expr)?;
        }
        match &expr.kind {
            ExprKind::Int(bits) if matches!(expr.ty, Type::CFloat(_)) => {
                Ok(Value::ForeignFloat(Some(*bits as u64)))
            }
            ExprKind::Int(value) => {
                let Type::Int(int) = &expr.ty else {
                    unreachable!()
                };
                if *value > int.limits().1 as u128 {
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
            ExprKind::AssetBytes(bytes) => {
                // Static file data is not a mutable or owning allocation. A single
                // abstract buffer carries its exact extent regardless of file size.
                // Pooled read-only literals can alias each other, including across calls.
                let root = state.allocate(at, Contents::Live(Value::AbstractArray(Number::exact(bytes.len() as i128))));
                state.roots[root].text_backing = Some(Box::default());
                state.roots[root].may_be_literal = true;
                Ok(Value::Pointer(Pointer { instance: None, place: Place::root(root), mutable: false, created: at }))
            }
            ExprKind::Text(value) if expr.ty == Type::String => Ok(text::literal(state, value, at)),
            ExprKind::Text(value) => {
                let terminator = usize::from(
                    matches!(&expr.ty, Type::Ptr { inner, .. } if **inner == Type::CStr),
                );
                let root = state.allocate(
                    at,
                    Contents::Live(Value::Text(Some(value.len() - terminator))),
                );
                state.roots[root].may_alias_external = true;
                Ok(Value::Pointer(Pointer {
                    instance: None,
                    place: Place::root(root),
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
            ExprKind::Some(value) => {
                let value = self.eval(state, value)?;
                self.check_handle_local(state, &value, at)?;
                Ok(Value::Some(Box::new(value)))
            }
            ExprKind::Unit => Ok(Value::Unit),
            ExprKind::Static(definition) => {
                let place = self.static_place(state, definition, at)?;
                self.record_read(state, &place, at, None)?;
                let value = self.live_storage(state, &place, at, None)?.clone();
                Ok(state.with_range(value))
            }
            ExprKind::OldStatic(definition) => {
                self.static_place(state, definition, at)?;
                let value = state.statics.old(definition.id).expect("registered static");
                Ok(state.with_range(value.clone()))
            }
            ExprKind::Old {
                parameter,
                deref,
                fields,
                element,
            } => {
                if let Some(value) =
                    ghost::peek_old(state, *parameter, *deref, fields, element.as_deref())
                {
                    return Ok(state.with_range(value.clone()));
                }
                self.unsupported(
                    state,
                    at,
                    "The pre-state value is unavailable in this proof.",
                );
                Err(())
            }
            ExprKind::MemoryPredicate(op, operands) => {
                self.memory_predicate(state, *op, operands, at)
            }
            ExprKind::Slots(op, args) => self.slots(state, *op, args, at),
            ExprKind::Simd(..) => self.eval_simd(state, expr),
            ExprKind::HashMap(op, args) => self.hash_map(state, *op, args, at),
            ExprKind::FillArray(count,initializer) => {
                self.require_allocation_effect(state,at,"Filling owned storage may allocate",None)?;
                let Value::Int(length)=self.eval(state,count)? else {unreachable!("usize count checked")};
                let _=self.eval(state,initializer)?;
                let length=state.narrowed(&length).clone();
                self.new_copy_array(state,&expr.ty,length,at)
            }
            ExprKind::CopySlice(source) => {
                self.require_allocation_effect(state, at, "Copying into owned storage may allocate", None)?;
                let Value::Pointer(pointer) = self.eval(state, source)? else {
                    unreachable!("slice checked by sema")
                };
                let place = pointer.place;
                if state.roots[place.root].initialization == prefix::Initialization::Output {
                    self.unsupported(state, at, "Cannot copy from an uninitialized output view");
                    return Err(());
                }
                self.live_storage(state, &place, at, Some(pointer.created))?;
                self.record_read(state, &place, at, None)?;
                let Some(length) = place.array_len(state) else {
                    self.unsupported(state, at, "Copy needs an initialized slice with a known extent");
                    return Err(());
                };
                self.new_copy_array(state,&expr.ty,length,at)
            }
            ExprKind::OwnedString(op, args) => self.owned_string(state, *op, args, at),
            ExprKind::Shared(op, operand) => self.shared(state, *op, operand, at),
            ExprKind::InlineC(block) => {
                self.declared_c_call(state, None, &block.contract, &block.arguments, at)
            }
            ExprKind::PackTraitRef { reference, methods } => {
                self.pack_trait_ref(state, expr, reference, methods)
            }
            ExprKind::PackTraitOwner { owner, methods } => {
                self.pack_trait_owner(state, expr, owner, methods)
            }
            ExprKind::BorrowTraitOwner(owner) => self.borrow_trait_owner(state, expr, owner),
            ExprKind::PackTraitInline { value, methods } => {
                self.pack_trait_inline(state, expr, value, methods)
            }
            ExprKind::BorrowTraitInline(value) => self.borrow_trait_inline(state, expr, value),
            ExprKind::TraitOwnerData(_) => {
                unreachable!("concrete trait owner projection is introduced after verification")
            }
            ExprKind::CallTrait {
                receiver,
                slot,
                args,
            } => self.call_trait_ref(state, expr, receiver, *slot, args),
            ExprKind::RawToRef { pointer, mutable } => {
                let mut pointer = self.pointer_value(state, pointer, at, false)?;
                self.check_pointer_permission(state, &pointer, *mutable, at)?;
                self.live_storage(state, &pointer.place, at, Some(pointer.created))?;
                pointer.mutable = *mutable;
                pointer.created = at;
                Ok(Value::Pointer(pointer))
            }
            ExprKind::RawInit { pointer, value } => {
                let pointer = self.pointer_value(state, pointer, at, true)?;
                let initial = self.eval(state, value)?;
                self.check_record_transfer(state, &value.ty, &initial, at)?;
                self.initialize_place(state, &pointer, initial, at, None)?;
                Ok(Value::Unit)
            }
            ExprKind::RawIsNull(value) => match self.eval(state, value)? {
                Value::RawPointer(Some(_)) => Ok(Value::Bool(Some(false))),
                Value::RawPointer(None) => Ok(Value::Bool(None)),
                Value::ForeignHandle(root) => Ok(Value::Bool(
                    match state.roots[root].handle.as_ref().unwrap().status {
                        HandleStatus::MaybeNull => None,
                        HandleStatus::Null => Some(true),
                        HandleStatus::Live | HandleStatus::Released(_) => Some(false),
                    },
                )),
                _ => unreachable!("null test requires a raw pointer"),
            },
            ExprKind::Subslice { base, start, end } => self.subslice(state, expr, base, start, end),
            ExprKind::Index(base, index)
                if matches!(
                    expr.ty,
                    Type::Int(_) | Type::Bool | Type::Unit | Type::TypeParam(_)
                ) || matches!(&expr.ty, Type::Record(_) if expr.ty.is_copy()) =>
            {
                let (place, index) = self.index_place(state, expr, base, index, false)?;
                let mut value = self.take(state, &place, &expr.ty, at)?;
                if let Some(key) = element_copies::key(state, &place, &index) {
                    return Ok(state.sample_element(place.root, key, value, at));
                }
                if let Value::Int(number) = &mut value
                    && place.selectors.len() == 1
                    && matches!(&state.roots[place.root].contents, Contents::Live(Value::AbstractArray(Number { symbol: Some(Symbol::Length(root)), .. })) if *root == place.root)
                    && state.roots[place.root].stable_reads
                {
                    let key = index
                        .singleton()
                        .map(ReadPosition::Exact)
                        .or_else(|| index.symbol.map(ReadPosition::Symbol))
                        .map(|position| ReadIndex {
                            column: None,
                            position,
                        });
                    if let Some(key) = key {
                        let sample = state
                            .reads
                            .iter()
                            .find(|sample| sample.array == place.root && sample.index == key);
                        let id = if let Some(sample) = sample {
                            sample.value
                        } else {
                            let id = state.allocate(at, Contents::Live(Value::Unit));
                            state.reads.push(SliceRead {
                                array: place.root,
                                index: key,
                                value: id,
                                pending_outcome: None,
                            });
                            id
                        };
                        number.symbol = Some(Symbol::Snapshot(id));
                    }
                }
                Ok(state.with_range(value))
            }
            ExprKind::Index(base, index) if matches!(expr.ty, Type::TraitRef(_)) => {
                let (place, backing_index) = self.index_place(state, expr, base, index, false)?;
                if matches!(place.selectors.as_slice(), [selector] if selector.exact().is_none()) {
                    let array = self.live_storage(state, &place, at, None)?;
                    let descriptor = self.inspect_trait_selection(
                        state,
                        &place,
                        array,
                        Some(&backing_index),
                        at,
                    )?;
                    self.record_read(state, &place, at, None)?;
                    Ok(descriptor)
                } else {
                    self.take(state, &place, &expr.ty, at)
                }
            }
            ExprKind::Field(row, field)
                if matches!(row.kind, ExprKind::Index(..)) && lookup::key_type(&row.ty) =>
            {
                let ExprKind::Index(base, index) = &row.kind else {
                    unreachable!()
                };
                let (place, coordinate) = self.index_place(state, row, base, index, false)?;
                let mut selected = place.clone();
                selected.selectors.push(Selector::at(*field));
                // Keep the actual field's read permission and footprint. A
                // sample never substitutes for checking the current access.
                let observed = self.take(state, &selected, &expr.ty, at)?;
                let Some(key) = element_copies::key(state, &place, &coordinate) else {
                    return Ok(observed);
                };
                let record = self.inspect_place(state, &place, &row.ty, at)?;
                let Value::Record(fields) = state.sample_element(place.root, key, record, at)
                else {
                    unreachable!("sampled integer record")
                };
                Ok(state.with_range(fields.into_iter().nth(*field).expect("valid key field")))
            }
            ExprKind::Field(base, field) if matches!(&base.ty, Type::Record(record) if record.enum_payloads.is_some() || builtin_option_variant_record(record) || record.enum_variant.is_some() && record.fields[0].name == "<discriminant>") =>
            {
                // Inspect the discriminant of a stored owning enum without
                // consuming its active payload. Variant extraction still
                // requires an explicit ownership transfer.
                let value = if *field == 0 && base.ty.needs_drop() {
                    let place = self.place(state, base, false)?;
                    let value=self.inspect_place(state,&place,&base.ty,at)?;
                    self.record_read(state,&place,at,None)?;
                    value
                } else {
                    self.eval(state,base)?
                };
                let Value::Record(values) = value else {
                    unreachable!("enum has record storage")
                };
                let Type::Record(record) = &base.ty else {
                    unreachable!()
                };
                if *field != 0 {
                    let tag = record
                        .enum_payloads
                        .as_ref()
                        .unwrap()
                        .iter()
                        .position(|index| *index == Some(*field))
                        .expect("payload field");
                    let Value::Int(discriminant) = &values[0] else {
                        unreachable!("enum tag is numeric")
                    };
                    self.require_variant(state, discriminant, tag, &expr.ty, at)?;
                    if base.ty.needs_drop() {
                        // A boundary sum carries hypothetical roots for every
                        // potential owning payload. Consuming a proven variant
                        // removes inactive identities, which never owned real
                        // storage along this path. This is not a free effect.
                        for index in record.enum_payloads.as_ref().unwrap().iter().flatten() {
                            if index == field { continue; }
                            let mut absent = Vec::new();
                            if !owned_roots(state, &values[*index], &mut absent) {
                                self.unsupported(state, at, "Inactive enum payload carries invalid ownership");
                                return Err(());
                            }
                            for root in absent {
                                state.roots[root].contents = Contents::Invalid(at, "Enum variant was not active");
                            }
                        }
                    }
                }
                Ok(state.with_range(values.into_iter().nth(*field).expect("valid enum field")))
            }
            ExprKind::Field(base, field) if expr.ty.needs_drop()
                && matches!(base.kind, ExprKind::Local(_))
                && matches!(&base.ty, Type::Record(record) if record.enum_payloads.is_none()
                    && record.fields[*field].ty.needs_drop()
                    && record.fields.iter().enumerate().all(|(i,f)| i==*field || f.ty.is_copy() && unknown(&f.ty).is_some())) => {
                // The sole owning field can consume the whole product. All
                // remaining fields are Copy, so there is no other release
                // obligation to abandon. Existing aliases to the parent end.
                let Value::Record(fields) = self.eval(state, base)? else { unreachable!() };
                Ok(fields.into_iter().nth(*field).expect("valid owning field"))
            }
            ExprKind::Local(_)
            | ExprKind::Deref(_)
            | ExprKind::Index(_, _)
            | ExprKind::Field(..) => {
                if matches!(expr.ty, Type::DataArray(..)) {
                    self.unsupported(state, at, "A data-stack owner cannot move out of its assigned region. Borrow its initialized prefix instead.");
                    return Err(());
                }
                if !expr.ty.is_copy() && !matches!(expr.kind, ExprKind::Local(_)) {
                    self.unsupported(state, at, "Moving an owner out of an array or record field requires partial-move tracking. Move the whole aggregate or borrow the field.");
                    return Err(());
                }
                let place = self.place(state, expr, false)?;
                self.take(state, &place, &expr.ty, at)
            }
            ExprKind::Record(fields) => {
                let Type::Record(record) = &expr.ty else {
                    unreachable!("typed record expression")
                };
                let mut values = vec![Value::Unit; record.fields.len()];
                for (index, field) in fields {
                    let value = self.eval(state, field)?;
                    self.check_handle_local(state, &value, field.span)?;
                    values[*index] = value;
                }
                if let Some((_, tag)) = &record.enum_variant
                    && record.fields[0].name == "<discriminant>"
                {
                    let Value::Int(discriminant) = &values[0] else {
                        unreachable!("unit variant has a tag")
                    };
                    self.require_variant(state, discriminant, *tag, &expr.ty, at)?;
                }
                if absent_option_record(record) {
                    // Exact None keeps the original Option for its ABI
                    // representation. Only an established absent value can
                    // enter the exact type.
                    let discriminant = match &values[0] {
                        Value::None => Number::exact(0),
                        Value::Some(_) => Number::exact(1),
                        Value::Maybe(_) => Number {
                            min: 0,
                            max: 1,
                            symbol: None,
                        },
                        _ => unreachable!("exact None carries an Option field"),
                    };
                    self.require_variant(state, &discriminant, 0, &expr.ty, at)?;
                }
                if let Some(set)=record.enum_subset(){
                    let Some(Value::Int(tag))=values.first() else{self.unsupported(state,at,"Enum subset construction requires a discriminant");return Err(());};
                    self.require_enum_subset(state,tag,set,at)?;
                }
                let constructed = Value::Record(values);
                self.check_record_transfer(state, &expr.ty, &constructed, at)?;
                Ok(constructed)
            }
            ExprKind::Array(elements) | ExprKind::HeapArray(elements) => {
                let elements = elements
                    .iter()
                    .map(|item| {
                        let value = self.eval(state, item)?;
                        self.check_handle_local(state, &value, item.span)?;
                        Ok(value)
                    })
                    .collect::<Checked<Vec<_>>>()?;
                if matches!(expr.kind, ExprKind::HeapArray(_)) {
                    let capacity = elements.len();
                    if capacity != 0 {
                        self.allocation(state, at, false)?;
                    }
                    return Ok(Value::Owned(state.heap_array(at, elements, capacity)));
                }
                Ok(Value::Array(elements))
            }
            ExprKind::DataArray(elements) => self.data_array(state, expr, elements),
            ExprKind::Alloc(inner) => {
                let mut value = self.eval(state, inner)?;
                if expr.ty.optional_boxed_payload().is_some() {
                    if !self.allocation_provider(
                        state,
                        at,
                        false,
                        !inner.ty.needs_drop() && crate::layout::value(&inner.ty).is_some_and(|layout| {
                            layout.size <= crate::ir::CUSTOM_SLOT_BYTES && layout.align <= 16
                        }),
                    )? {
                        return Err(());
                    }
                    if matches!(self.allocation_policy(), HeapPolicy::Refuse) {
                        if inner.ty.needs_drop() {
                            self.drop_value(state, value, at);
                        }
                        return Ok(Value::None);
                    }
                    // The initialized input has moved into the allocation operation.
                    // If outer allocation fails, the backends destroy the input.
                    // Check/report that failure effect without invalidating the
                    // successful branch's nested allocations.
                    if inner.ty.needs_drop() {
                        let mut failure = state.clone();
                        self.drop_value(&mut failure, value.clone(), at);
                    }
                    return Ok(maybe_owner(state.heap(at, value)));
                }
                self.check_handle_local(state, &value, inner.span)?;
                if matches!(&expr.ty, Type::Owner(inner) if matches!(inner.as_ref(), Type::Str | Type::CStr))
                {
                    let Value::Pointer(pointer) = value else {
                        unreachable!()
                    };
                    self.record_read(state, &pointer.place, at, None)?;
                    value = self
                        .live_storage(state, &pointer.place, at, Some(pointer.created))?
                        .clone();
                }
                self.allocation(state, at, false)?;
                Ok(Value::Owned(state.heap(at, value)))
            }
            ExprKind::Borrow {
                mutable,
                raw,
                place,
            } => {
                if inline_prefix::data(place).is_some()
                    || *raw && inline_prefix::in_place(&place.ty)
                {
                    self.unsupported(
                        state,
                        at,
                        "Use a typed buffer reference or a slice of its initialized prefix.",
                    );
                    return Err(());
                }
                if (*mutable || *raw) && invariants::protected_projection(place) {
                    self.unsupported(state, at,
                        "An address of an invariant field could bypass restoration. Borrow the whole record and update its fields directly.");
                    return Err(());
                }
                let place_ty = &place.ty;
                // A reborrow of the same target cannot renew a stale reference.
                let reborrow = match &place.kind {
                    ExprKind::Deref(base)
                        if matches!(base.ty, Type::Ptr { .. } | Type::RawPtr { .. }) =>
                    {
                        Some(
                            peek_value(state, base)
                                .and_then(c_pointer)
                                .and_then(|p| p.instance),
                        )
                    }
                    _ => None,
                };
                let subset_local=if let ExprKind::Local(id)=place.kind{
                    self.locals.get(id).filter(|local|local.ty==*place_ty).map(|_|id)
                }else{None};
                let subset_reborrow=matches!(&place.kind,ExprKind::Deref(base) if base.ty.shared_copy_subset_pointee()==Some(place_ty));
                let mut place = self.place(state, place, *mutable)?;
                if let Some(ty)=expr.ty.shared_copy_subset_pointee(){
                    let local=subset_local.is_some_and(|id|state.locals.get(id)==Some(&Some(place.root)));
                    if *raw||*mutable||!place.selectors.is_empty()||place.window.is_some()||!(local||subset_reborrow)
                        ||ty!=place_ty||local&&!register_subset_reference_root(state,place.root,ty)
                        ||!subset_reference_root(state,&place,ty){
                        self.unsupported(state,at,"Shared enum subset borrow needs its live exact storage and current allowed tag");return Err(());
                    }
                }
                if place.variant_guard().is_some() && (*raw || *mutable) {
                    self.unsupported(state, at, "An active-variant projection supports shared typed references only.");
                    return Err(());
                }
                if !raw
                    && !mutable
                    && matches!(place_ty, Type::Owner(inner) if matches!(inner.as_ref(), Type::Str | Type::CStr))
                {
                    let Value::Owned(root) = self.inspect_place(state, &place, place_ty, at)?
                    else {
                        unreachable!()
                    };
                    place = Place::root(root);
                }
                // Forming a raw address of uninitialized local storage does not read it.
                let uninitialized_local = *raw
                    && place.selectors.is_empty()
                    && matches!(state.roots[place.root].contents, Contents::Uninitialized(_));
                if !uninitialized_local {
                    let value = self.live_storage(state, &place, at, None)?;
                    // A shared projection remains tied to the same scoped lender.
                    // The pointer's provenance is checked on subsequent use,
                    // calls, and returns. No raw or mutable projection escapes.
                    let local_loan_projection = !*raw && !*mutable &&
                        state.roots[place.root].handle.as_deref().is_some_and(|h|
                            h.loan && h.status == HandleStatus::Live);
                    if !local_loan_projection {
                        self.check_handle_local(state, value, at)?;
                    }
                    self.prove("HUE-M003", at);
                }
                let pointer = Pointer {
                    instance: if *raw || matches!(place_ty, Type::Slice(_) | Type::Str | Type::CStr)
                    {
                        None
                    } else {
                        reborrow.unwrap_or_else(|| state.capture_instance(&place, at))
                    },
                    place,
                    mutable: *mutable,
                    created: at,
                };
                Ok(if *raw {
                    Value::RawPointer(Some(pointer))
                } else {
                    Value::Pointer(pointer)
                })
            }
            ExprKind::Neg(inner) => {
                if let Type::CFloat(width) = expr.ty {
                    let value = self.eval(state, inner)?;
                    return Ok(Value::ForeignFloat(
                        if let Value::ForeignFloat(bits) = value {
                            bits.map(|x| x ^ (1u64 << (width - 1)))
                        } else {
                            None
                        },
                    ));
                }
                if let ExprKind::Int(value) = inner.kind
                    && let Type::Int(int) = &expr.ty
                {
                    let (min, _) = int.limits();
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
                    None,
                )
            }
            ExprKind::IntBits(op, left, right) => {
                let Value::Int(left) = self.eval(state, left)? else {
                    unreachable!("typed integer bit operand")
                };
                let Value::Int(right) = self.eval(state, right)? else {
                    unreachable!("typed integer bit operand")
                };
                let Type::Int(int) = &expr.ty else {
                    unreachable!("typed integer bit result")
                };
                if let Some((min, max)) = int_bits_range(*op, &left, &right, int) {
                    if max <= int.limits().1 {
                        self.prove("HUE-M007", at);
                        return Ok(Value::Int(Number {
                            min,
                            max,
                            symbol: None,
                        }));
                    }
                    self.fail(
                        state, "HUE-M007", at, "Left shift could overflow the result type",
                        min > int.limits().1,
                        format!("{}; {}", describe_number("value", &left), describe_number("count", &right)),
                        "a representable shifted result",
                        "Left shift requires the mathematical product to fit the unsigned result type.",
                        "Guard the value or shift amount, or widen the value before shifting.", vec![],
                    );
                } else {
                    self.fail(
                        state,
                        "HUE-M007",
                        at,
                        "Shift count is outside the proven range",
                        right.min >= i128::from(int.bits),
                        describe_number("shift count", &right),
                        &format!("shift count < {}", int.bits),
                        "A shift must stay below the bit width of its operand type.",
                        "Check the shift count before shifting.",
                        vec![],
                    );
                }
                Err(())
            }
            ExprKind::EnumRetype(inner) => {
                let (Type::Record(source),Type::Record(target))=(&inner.ty,&expr.ty) else{
                    self.unsupported(state,at,"Enum refinement requires matching parent records");return Err(());
                };
                let owner=inner.ty.needs_drop();
                if !source.same_enum_representation(target)
                    ||(source.enum_subset().is_none()&&target.enum_subset().is_none())
                    ||if owner{!can_transfer_owner(&inner.ty)||!can_transfer_owner(&expr.ty)}
                        else{!inner.ty.is_copy()||!expr.ty.is_copy()}{
                    self.unsupported(state,at,"Enum refinement requires identical supported parent layout and ownership");return Err(());
                }
                // Existing evaluation takes a non-Copy operand exactly once;
                // failure cannot publish the resulting move or proof.
                let mut value=self.eval(state,inner)?;
                let Value::Record(fields)=&mut value else{
                    self.unsupported(state,at,"Enum refinement requires its parent's discriminant");return Err(());
                };
                let Some(Value::Int(tag))=fields.first() else{
                    self.unsupported(state,at,"Enum refinement requires a numeric discriminant");return Err(());
                };
                if let Some(set)=target.enum_subset(){
                    self.require_enum_subset(state,tag,set,at)?;
                    if owner&&!retire_excluded_enum_payloads(state,target,set,fields,at){
                        self.unsupported(state,at,"Owning enum refinement requires unique live payloads and exact inactive boundary provenance");
                        return Err(());
                    }
                }
                Ok(value)
            }
            ExprKind::IntCast(inner) => {
                let number = match self.eval(state, inner)? {
                    Value::Int(number) => number,
                    Value::Char(Some(ch)) => Number::exact(ch as u32 as i128),
                    Value::Char(None) => Number {min:0,max:0x10ffff,symbol:None},
                    _ => unreachable!("verified integer conversion operand"),
                };
                let Type::Int(int) = &expr.ty else {
                    unreachable!("verified integer conversion result")
                };
                let (min, max) = int.limits();
                if number.min < min || number.max > max {
                    let invalid = number.max < min || number.min > max;
                    self.fail(
                        state,
                        "HUE-M007",
                        at,
                        "Integer conversion cannot be proven to preserve the value",
                        invalid,
                        describe_number("operand", &number),
                        &format!("{min} <= operand <= {max}"),
                        "The destination type must represent every reachable operand value.",
                        "Guard the conversion with a range check or use a type that holds the full range.",
                        vec![],
                    );
                    return Err(());
                }
                self.prove("HUE-M007", at);
                Ok(Value::Int(number))
            }
            ExprKind::Not(inner) => {
                let Value::Bool(value) = self.eval(state, inner)? else {
                    unreachable!()
                };
                Ok(Value::Bool(value.map(|value| !value)))
            }
            ExprKind::Binary(op, left, right) => {
                if matches!(expr.ty, Type::Simd(..)) {
                    self.eval(state, left)?;
                    self.eval(state, right)?;
                    return Ok(Value::OpaqueCopy(None));
                }
                if let Some(option) = owning_option_tag_test(*op, left, right) {
                    let present = self.option_presence(state, option)?;
                    return Ok(Value::Bool(
                        present.map(|present| present == (*op == BinOp::Ne)),
                    ));
                }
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
                        if is_read_only(left) && (!self.track_statics || !expression_may_write_statics(left,self.signatures)) && !self.assume(&mut conditional, left, needed) {
                            return Ok(Value::Bool(Some(!needed)));
                        }
                        let Value::Bool(value) = self.eval(&mut conditional, right)? else {
                            unreachable!()
                        };
                        if !is_read_only(right) {
                            self.unsupported(state, at, "The lazy Boolean operand changes state on only one control-flow edge.");
                            return Err(());
                        }
                        // The lazy RHS executed only in the conditional state.
                        // An allocation-free call may still write a mutable static.
                        if self.track_statics {forget_conditional_static_writes(state, right, self.signatures, at);}
                        Ok(Value::Bool(value.filter(|value| *value != needed)))
                    }
                    (BinOp::Coalesce, Value::Some(value)) => Ok(*value),
                    (BinOp::Coalesce, Value::None) => self.eval(state, right),
                    (BinOp::Coalesce, Value::Maybe(Some(payload))) if expr.ty == Type::String => {
                        self.coalesce_string(state, left, payload, right, at)
                    }
                    (BinOp::Coalesce, Value::Maybe(_)) => {
                        if !is_read_only(right) {
                            self.unsupported(state, at, "An unresolved optional fallback must preserve ownership and storage.");
                            return Err(());
                        }
                        // For a tracked optional, validate the present and
                        // fallback records independently. Keep only the
                        // nominal invariant on the fresh joined value.
                        let join_record = matches!(left.kind, ExprKind::Local(_))
                            && matches!(&expr.ty, Type::Record(r) if invariants::carries(r));
                        let mut conditional = state.clone();
                        conditional.feasible = false;
                        if self.assume_absence(&mut conditional, left, true) {
                            let fallback = self.eval(&mut conditional, right)?;
                            if self.track_statics {forget_conditional_static_writes(state, right, self.signatures, at);}
                            if join_record {
                                self.check_record_transfer(
                                    &conditional,
                                    &expr.ty,
                                    &fallback,
                                    right.span,
                                )?;
                            }
                        }
                        let mut joined = unknown(&expr.ty).ok_or_else(|| {
                            self.unsupported(
                                state,
                                at,
                                "The optional payload has no common abstract value.",
                            );
                        })?;
                        if join_record {
                            let mut present = state.clone();
                            if self.assume_absence(&mut present, left, false)
                                && let Some(Value::Some(payload)) = peek_value(&present, left)
                            {
                                self.check_record_transfer(&present, &expr.ty, payload, left.span)?;
                                invariants::result(state, &expr.ty, &mut joined, at);
                            }
                        }
                        Ok(joined)
                    }
                    (op, left_value) => {
                        let right_value = self.eval(state, right)?;
                        if matches!(op, BinOp::Eq | BinOp::Ne) && left.ty == Type::String {
                            // Evaluate both operands before checking the live backing:
                            // the right operand could invalidate the left view.
                            let a=self.check_string(state,&left_value,left.span)?.place.clone();
                            let b=self.check_string(state,&right_value,right.span)?.place.clone();
                            self.record_read(state,&a,at,None)?;
                            self.record_read(state,&b,at,None)?;
                            let equal=text::known_bytes(state,&a).zip(text::known_bytes(state,&b)).map(|(a,b)|a==b);
                            self.prove("HUE-M003",at);
                            return Ok(Value::Bool(equal.map(|equal|equal==(*op==BinOp::Eq))));
                        }
                        if matches!(op, BinOp::Eq | BinOp::Ne) && matches!(left.ty, Type::Record(_))
                        {
                            let equal = equal_product(state, &left.ty, &left_value, &right_value);
                            return Ok(Value::Bool(equal.map(|equal| equal == (*op == BinOp::Eq))));
                        }
                        if self.stage.is_none() && !self.proving_assertion
                            && let (Value::Int(l), Value::Int(r), Type::Int(int)) = (&left_value, &right_value, &expr.ty)
                            && let Some(observer) = &mut self.range_observer
                        {
                            observer.observe(at, *op, *int, l, r);
                        }
                        self.binary(
                            state,
                            *op,
                            left_value,
                            right_value,
                            &expr.ty,
                            at,
                            Some((left, right)),
                        )
                    }
                }
            }
            ExprKind::ArithmeticFits(op, left, right) => {
                let Type::Int(int) = left.ty else {
                    unreachable!("integer fit predicate")
                };
                let Value::Int(left) = self.eval(state, left)? else {
                    unreachable!()
                };
                let Value::Int(right) = self.eval(state, right)? else {
                    unreachable!()
                };
                let left = state.narrowed(&left);
                let right = state.narrowed(&right);
                let (min, max) = int.limits();
                let (lo, hi, _) = state
                    .bounded_arithmetic(*op, left, right, &int)
                    .expect("add and subtract use widened bounds");
                let result = if lo >= min && hi <= max
                    || state
                        .arithmetic_guard
                        .as_ref()
                        .is_some_and(|guard| guard.matches(*op, left, right))
                {
                    Some(true)
                } else if lo > max || hi < min {
                    Some(false)
                } else {
                    None
                };
                Ok(Value::Bool(result))
            }
            ExprKind::Len(array) => {
                if array.ty == Type::String {
                    let value = self.eval(state, array)?;
                    let pointer = self.check_string(state, &value, at)?;
                    return Ok(Value::Int(
                        pointer.place.array_len(state).expect("text length"),
                    ));
                }
                if matches!(&array.ty, Type::Ptr { inner, .. } | Type::Owner(inner) if matches!(inner.as_ref(), Type::Str | Type::CStr))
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
                if let Type::Inline(_, n) = array.ty
                    && prefix::view(state, array).is_some()
                {
                    return Ok(Value::Int(Number::exact(n as i128)));
                }
                let (_, len) = self.array_place(state, array, false)?;
                if let Some(p) = inline_prefix::data(array) {
                    return Ok(Value::Int(Number::exact(p.capacity as i128)));
                }
                Ok(Value::Int(len))
            }
            ExprKind::Inner(option) => {
                let value = self.eval(state, option)?;
                if let Value::Some(value) = value {
                    self.prove("HUE-M006", at);
                    return Ok(state.with_range(*value));
                }
                let absent = matches!(value, Value::None);
                let mut related: Vec<_> =
                    write_history(state, option, "This optional value was last written here")
                        .into_iter()
                        .collect();
                let mut reason = if absent {
                    "The current facts establish that the option is None."
                } else {
                    "The option may be absent on this execution path."
                };
                if absent
                    && let ExprKind::Shared(SharedOp::Upgrade, receiver) = &option.kind
                    && let Some(Value::Watch(root)) = peek_value(state, receiver)
                    && let Contents::Invalid(released, event) = state.roots[*root].contents
                {
                    reason =
                        "The observer keeps the control block, but the shared payload is gone.";
                    related.push(Related {
                        span: state.roots[*root].created,
                        message: "Shared storage originated here".into(),
                    });
                    related.push(Related {
                        span: released,
                        message: event.into(),
                    });
                }
                self.fail(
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
                    reason,
                    if absent {
                        "Supply a present value or use ?? to handle the absent case instead of extracting it."
                    } else {
                        "Guard extraction with if option != None or use ?? to supply a fallback."
                    },
                    related,
                );
                if !absent {
                    self.record_requirement_gap(
                        inference::presence_condition(option, at),
                        vec![at],
                    );
                }
                Err(())
            }
            ExprKind::FunctionRef(id) => Ok(Value::Function(*id)),
            ExprKind::CallIndirect(target, args, allocation) => {
                let Value::Function(id) = self.eval(state, target)? else {
                    unreachable!("verified function value has a known named target");
                };
                self.call(state, id, args, *allocation, &[], at, false)
            }
            ExprKind::Call(id, args, allocation, types) => {
                if self.stage.is_some() {
                    self.call_staged(state, *id, args, types, at)
                } else {
                    self.call(state, *id, args, *allocation, types, at, true)
                }
            }
            ExprKind::Push(array, element) => self.push(state, array, element, at),
            ExprKind::DataPush {
                array,
                item,
                fallible,
            } => self.data_push(state, array, item, *fallible, at),
            ExprKind::DataPop(array) => self.data_pop(state, array, at),
            ExprKind::DataClear(array) => self.data_clear(state, array, at),
            ExprKind::DataTruncate(array,length)=>self.data_truncate(state,array,length,at),
            ExprKind::DataRemove(array,index)=>self.data_remove(state,array,index,at),
            ExprKind::DataCapacity(array) => self.data_capacity(state, array),
            ExprKind::PushWithinCapacity(..) => {
                unreachable!("spare capacity is lowered after verification")
            }
            ExprKind::TryPush(..) => {
                self.unsupported(
                    state, at,
                    "Recoverable growth needs a direct branch condition so both outcomes can be verified.",
                );
                Err(())
            }
            ExprKind::StringFromBytes(bytes) => {
                let Value::Pointer(pointer) = self.eval(state, bytes)? else {
                    unreachable!("typed checked UTF-8 input")
                };
                self.checked_string(state, pointer, at)
            }
            ExprKind::Slice(inner) if inner.ty == Type::String => {
                let value = self.eval(state, inner)?;
                self.check_string(state, &value, at)?;
                Ok(value)
            }
            ExprKind::Slice(inner) => {
                let Value::Pointer(mut pointer) = self.eval(state, inner)? else {
                    unreachable!()
                };
                let Type::Ptr { mutable, .. } = &expr.ty else {
                    unreachable!()
                };
                pointer.mutable = pointer.mutable && *mutable;
                if let Type::Ptr { inner: vector, .. } = &inner.ty
                    && let Type::Simd(l, n) = vector.as_ref()
                {
                    return self.simd_borrow(state, pointer, l, *n, *mutable, at);
                }
                if pointer.place.window.is_some() {
                    self.live_storage(state, &pointer.place, at, Some(pointer.created))?;
                    return Ok(Value::Pointer(pointer));
                }
                let value = self.inspect_place(state, &pointer.place, &inner.ty, at)?;
                match value {
                    Value::Owned(root) => {
                        pointer.place = Place::root(root);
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
            ExprKind::Ghost {
                bindings,
                condition,
            } => self.ghost(state, bindings, condition),
            ExprKind::GpuKernelArtifact(_) | ExprKind::Error => {
                self.unsupported(state, at, "Typed IR contains an unresolved expression.");
                Err(())
            }
        }
    }

    fn option_presence(&mut self, state: &mut State, option: &Expr) -> Checked<Option<bool>> {
        let is_place = matches!(
            option.kind,
            ExprKind::Local(_) | ExprKind::Deref(_) | ExprKind::Index(_, _) | ExprKind::Field(..)
        );
        let value = if is_place {
            let place = self.place(state, option, false)?;
            self.record_read(state, &place, option.span, None)?;
            self.inspect_place(state, &place, &option.ty, option.span)?
        } else {
            self.eval(state, option)?
        };
        let present = match value {
            Value::Some(_) => Some(true),
            Value::None => Some(false),
            Value::Maybe(_) => None,
            _ => unreachable!("the tag test operand is an option"),
        };
        if !is_place {
            self.drop_value(state, value, option.span);
        }
        Ok(present)
    }

    fn binary(
        &mut self,
        state: &mut State,
        op: BinOp,
        left: Value,
        right: Value,
        ty: &Type,
        span: Span,
        operands: Option<(&Expr, &Expr)>,
    ) -> Checked<Value> {
        if matches!(
            (&left, &right),
            (Value::ForeignFloat(_), Value::ForeignFloat(_))
        ) {
            if self.stage.is_some(){
                let width=match operands.map(|(lhs,_)|&lhs.ty).unwrap_or(ty){Type::CFloat(w)=>Some(*w),_=>None};
                if let (Some(width),Value::ForeignFloat(Some(a)),Value::ForeignFloat(Some(b)))=(width,&left,&right)
                    && let Some(value)=ctfe::float_binary(op,width,*a,*b){return Ok(value);}
                self.stage_error("HUE-C003","compile-time floating operation requires exact operands and a non-NaN arithmetic result",span);
                return Err(());
            }
            return Ok(
                if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div) {
                    Value::ForeignFloat(None)
                } else {
                    Value::Bool(None)
                },
            );
        }
        if let (Value::Int(left), Value::Int(right)) = (&left, &right) {
            if let Some(result) = compare_numbers(state, op, left, right) {
                return Ok(Value::Bool(result));
            }
            let Type::Int(int) = ty else { unreachable!() };
            return self
                .arithmetic(state, op, left, right, int, span, operands)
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
        operands: Option<(&Expr, &Expr)>,
    ) -> Checked<Number> {
        let (minimum, maximum) = int.limits();
        if matches!(op, BinOp::Div | BinOp::Rem) && right.min <= 0 && right.max >= 0 {
            let zero = right.singleton() == Some(0);
            self.fail(
                state,
                "HUE-M007",
                span,
                if zero { "Divisor is zero" } else { "Divisor cannot be proven nonzero" },
                zero,
                describe_number("divisor", right),
                "divisor != 0",
                if zero { "The evaluated divisor is exactly zero." } else { "The divisor range still includes zero." },
                if zero {
                    "Correct the divisor calculation or handle the zero case without evaluating this operation."
                } else if right.min < 0 && right.max > 0 {
                    "Separate the positive and negative divisor cases with guards, and handle zero explicitly."
                } else {
                    "Guard the division with a nonzero check and handle the zero case explicitly."
                },
                vec![],
            );
            return Err(());
        }
        if matches!(op, BinOp::Div | BinOp::Rem)
            && int.signed
            && left.min <= minimum
            && right.min <= -1
            && right.max >= -1
        {
            let invalid = left.singleton() == Some(minimum) && right.singleton() == Some(-1);
            self.fail(
                state,
                "HUE-M007",
                span,
                if invalid { "Signed division operands overflow" } else { "Signed division may overflow" },
                invalid,
                format!(
                    "{}; {}",
                    describe_number("left operand", left),
                    describe_number("divisor", right)
                ),
                "operands other than the minimum signed integer and -1",
                "The minimum negative integer has no positive counterpart in this type.",
                if invalid {
                    "Use a representable operand pair or handle the overflow case explicitly."
                } else {
                    "Guard the minimum value, select a wider signed type where available, or provide an explicit overflow path."
                },
                vec![],
            );
            return Err(());
        }

        let range = state.bounded_arithmetic(op, left, right, int);
        if let Some((min, max, _)) = &range
            && state
                .arithmetic_guard
                .as_ref()
                .is_some_and(|guard| guard.matches(op, left, right))
        {
            self.prove("HUE-M007", span);
            return Ok(Number {
                min: (*min).max(minimum),
                max: (*max).min(maximum),
                symbol: None,
            });
        }

        if let Some((min, max, ref bounds)) = range
            && minimum <= min
            && min <= max
            && max <= maximum
        {
            self.prove("HUE-M007", span);
            let mut result = Number {
                min,
                max,
                symbol: None,
            };
            // Stable constant-divisor counts support relational chunk proofs.
            if op == BinOp::Div && !int.signed
                && (right.singleton().is_some() && left.symbol.is_some()
                    || left.singleton().is_some() && right.symbol.is_some()) {
                state.arithmetic_terms.get_or_insert_with(Vec::new);
            }
            let key = if state.arithmetic_terms.is_some() || op == BinOp::Sub && !int.signed {
                ArithmeticKey::from_numbers(op, *int, left, right)
            } else {
                None
            };
            // Preserve the original identity across mathematical no-ops.
            let identity = identity_operand(op, left, right);
            let existing = key.as_ref().and_then(|key| state.arithmetic_result(key));
            let reused = existing.is_some();
            result.symbol = identity
                .and_then(|operand| operand.symbol.clone())
                .or(existing);
            if let Some(key) = &key {
                state.apply_sum_bounds(key, &mut result, bounds, span);
            }
            if identity.is_some() || result.singleton().is_some() {
                return Ok(result);
            }
            // Even a reused identity can gain order facts on this path.
            let ordered_operand = match op {
                // For unsigned division by positive b, a % b < b.
                BinOp::Rem if !int.signed && right.min > 0 => right
                    .symbol.as_ref().map(|symbol| (symbol, true, true)),
                BinOp::Sub if right.min >= 0 => left
                    .symbol
                    .as_ref()
                    .map(|symbol| (symbol, true, right.min > 0)),
                BinOp::Add if right.min > 0 && left.symbol.is_some() => {
                    left.symbol.as_ref().map(|symbol| (symbol, false, true))
                }
                BinOp::Add if left.min > 0 => {
                    right.symbol.as_ref().map(|symbol| (symbol, false, true))
                }
                _ => None,
            };
            if let Some((operand, result_first, strict)) = ordered_operand
                && result.singleton().is_none()
            {
                let symbol = result.symbol.get_or_insert_with(|| {
                    Symbol::Snapshot(state.allocate(span, Contents::Live(Value::Unit)))
                });
                let (left, right) = if result_first {
                    (symbol.clone(), operand.clone())
                } else {
                    (operand.clone(), symbol.clone())
                };
                state.add_bounds([Relation {
                    left,
                    right,
                    strict,
                }]);
            }
            // Dual rule for a checked integer predecessor, x < n implies
            // x <= n - 1. Preserve only bounds on the exact old operand.
            if op == BinOp::Sub
                && right.singleton() == Some(1)
                && let (Some(bound), Some(previous)) = (&left.symbol, &result.symbol)
            {
                let prior: Vec<_> = state
                    .upper_bounds
                    .iter()
                    .filter(|edge| edge.strict && &edge.right == bound && &edge.left != previous)
                    .map(|edge| Relation {
                        left: edge.left.clone(),
                        right: previous.clone(),
                        strict: false,
                    })
                    .collect();
                state.add_bounds(prior);
            }
            // For integers, x < bound implies x + 1 <= bound. Relate
            // evaluated values only, after ruling out wrapping arithmetic.
            if op == BinOp::Add
                && let Some(next) = &result.symbol
            {
                let operand = if right.singleton() == Some(1) {
                    left.symbol.as_ref()
                } else if left.singleton() == Some(1) {
                    right.symbol.as_ref()
                } else {
                    None
                };
                if let Some(operand) = operand {
                    let successors: Vec<_> = state
                        .upper_bounds
                        .iter()
                        .filter(|edge| edge.strict && &edge.left == operand)
                        .map(|edge| Relation {
                            left: next.clone(),
                            right: edge.right.clone(),
                            strict: false,
                        })
                        .collect();
                    state.add_bounds(successors);
                }
            }
            if !reused && let Some(key) = key {
                state.record_new_term(key, &mut result, span);
            }
            return Ok(result);
        }
        let definitely_overflows = range
            .as_ref()
            .is_some_and(|(min, max, _)| *min > maximum || *max < minimum)
            || (range.is_none() && left.singleton().is_some() && right.singleton().is_some());
        let mut known = format!(
            "{}; {}",
            describe_number("left operand", left),
            describe_number("right operand", right)
        );
        if let Some((min, max, _)) = range
            && min == max
        {
            known.push_str(&format!("; mathematical result = {min}"));
        }
        // Use source names only in the current function. During contract
        // evaluation the local IDs may belong to a different signature.
        let mut required = format!("{minimum} <= result <= {maximum}");
        let mut repair =
            "Narrow the operand ranges with guards or requires, or select a wider type.";
        if !int.signed
            && !definitely_overflows
            && !self.proving_assertion
            && let Some((lhs, rhs)) = operands
        {
            let a = expression_name(lhs, self.locals);
            let b = expression_name(rhs, self.locals);
            match op {
                BinOp::Sub => {
                    required = format!("{b} <= {a}");
                    repair = "Check this order before evaluating the unsigned subtraction.";
                }
                BinOp::Add => {
                    required = format!("{b} <= {maximum} - {a}");
                    repair = "Check that the first offset fits the limit, then compare the second with the remaining space. Use a strict bound for an index.";
                }
                _ => {}
            }
        }
        self.fail(
            state,
            "HUE-M007",
            span,
            if definitely_overflows {
                "Integer result is outside the type's range"
            } else {
                "Integer result cannot be proven representable"
            },
            definitely_overflows,
            known,
            &required,
            if definitely_overflows {
                "No value in the inferred result range fits the selected integer type."
            } else {
                "The inferred operand ranges allow a result outside the integer type."
            },
            if definitely_overflows {
                "Correct the operands or choose a type that can represent the result."
            } else {
                repair
            },
            vec![],
        );
        Err(())
    }

    fn eval_proof(&mut self, state: &mut State, condition: &Expr) -> Checked<Value> {
        let previous = std::mem::replace(&mut self.proving_assertion, true);
        let result = self.eval(state, condition);
        self.proving_assertion = previous;
        result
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
        let prior_counterexample = self.quantified_counterexample.take();
        let value = self.eval_proof(state, condition);
        let counterexample =
            std::mem::replace(&mut self.quantified_counterexample, prior_counterexample);
        match value {
            Ok(Value::Bool(Some(true))) => {
                self.prove("HUE-M009", condition.span);
                self.assume(state, condition, true)
            }
            Ok(Value::Bool(known)) => {
                let mut known_facts = match (known, counterexample) {
                    (Some(false), Some((span, index))) if span == condition.span => {
                        format!("the condition is false at quantified index {index}")
                    }
                    (Some(false), _) => "the condition is false".into(),
                    _ => "the condition is unresolved".into(),
                };
                let write = |expr| write_history(state, expr, "Storage was last written here");
                let history = match &condition.kind {
                    ExprKind::Binary(_, left, right) => write(left).or_else(|| write(right)),
                    _ => write(condition),
                };
                let mut related: Vec<_> = history.into_iter().collect();
                let mut required = "the declared condition must hold on this path".to_string();
                let repair = if let Some((facts, observations)) =
                    memory_predicates::describe(state, condition, self.locals)
                {
                    if !facts.is_empty() {
                        known_facts = facts;
                    }
                    related.extend(observations);
                    required = expression_name(condition, self.locals);
                    if matches!(
                        condition.kind,
                        ExprKind::MemoryPredicate(MemoryPredicate::CopiedFrom, _)
                    ) {
                        "Save the selected entry value before an overlapping write. Check the return and the source and destination indices."
                    } else {
                        "Keep a live pointer derived from typed storage, establish the element bounds, and check the required initialization or write permission. For disjointness, use distinct backing storage or provably separate ranges."
                    }
                } else if known == Some(false) {
                    "Correct the computation that falsifies the predicate. If the predicate expresses the wrong property, correct it and recheck dependent code."
                } else {
                    "Establish the missing fact with preceding guards or a verified contract."
                };
                self.fail(
                    state,
                    "HUE-M009",
                    condition.span,
                    message,
                    known == Some(false),
                    known_facts,
                    &required,
                    if known == Some(false) {
                        "The evaluated predicate is false on this path."
                    } else {
                        "The current facts do not imply the asserted condition."
                    },
                    repair,
                    related,
                );
                false
            }
            Err(()) => false,
            _ => unreachable!(),
        }
    }
}

fn identity_operand<'a>(op: BinOp, left: &'a Number, right: &'a Number) -> Option<&'a Number> {
    match op {
        BinOp::Add | BinOp::Sub if right.singleton() == Some(0) => Some(left),
        BinOp::Add if left.singleton() == Some(0) => Some(right),
        BinOp::Mul | BinOp::Div if right.singleton() == Some(1) => Some(left),
        BinOp::Mul if left.singleton() == Some(1) => Some(right),
        _ => None,
    }
}

// Remember checked arithmetic identities when the equality is guarded,
// too. This only requests tracking. Evaluation still short-circuits and
// checks representability on each path that reaches the expression.
fn needs_arithmetic_terms(clause: &Expr) -> bool {
    match &clause.kind {
        ExprKind::Binary(BinOp::And | BinOp::Or, left, right) => {
            needs_arithmetic_terms(left) || needs_arithmetic_terms(right)
        }
        ExprKind::Binary(BinOp::Eq, left, right) => [left, right].into_iter().any(|expr| {
            matches!(
                expr.kind,
                ExprKind::Binary(
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem,
                    ..
                )
            )
        }),
        _ => false,
    }
}

/// A pure mathematical interval used by both expression checking and branch
/// refinement. The caller must establish representability before reusing it.
fn arithmetic_range(op: BinOp, left: &Number, right: &Number, int: &Int) -> Option<(i128, i128)> {
    let range = match op {
        BinOp::Add => (left.min + right.min, left.max + right.max),
        BinOp::Sub if left.symbol.is_some() && left.symbol == right.symbol => (0, 0),
        BinOp::Sub => (left.min - right.max, left.max - right.min),
        BinOp::Mul => return cross_range(left, right, i128::checked_mul),
        BinOp::Div | BinOp::Rem => {
            if right.min <= 0 && right.max >= 0
                || int.signed && left.min <= int.limits().0 && right.min <= -1 && right.max >= -1
            {
                return None;
            }
            if op == BinOp::Div {
                return cross_range(left, right, i128::checked_div);
            }
            if let (Some(left), Some(right)) = (left.singleton(), right.singleton()) {
                let remainder = left % right;
                (remainder, remainder)
            } else {
                let magnitude = (right.min.abs().max(right.max.abs()) - 1).max(0);
                (
                    left.min.min(0).max(-magnitude),
                    left.max.max(0).min(magnitude),
                )
            }
        }
        _ => return None,
    };
    Some(range)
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

fn int_bits_range(
    op: crate::ir::IntBitsOp,
    left: &Number,
    right: &Number,
    int: &Int,
) -> Option<(i128, i128)> {
    use crate::ir::IntBitsOp::*;
    if op.is_wrapping() {
        if int.signed {return None;}
        if let (Some(a), Some(b)) = (left.singleton(), right.singleton()) {
            let value = op.wrapped(a,b,int.bits)?;
            return Some((value,value));
        }
        return Some(int.limits());
    }
    let range = match op {
        Shl | Shr if right.max >= i128::from(int.bits) => return None,
        Shl => (left.min << right.min, left.max << right.max),
        Shr => (left.min >> right.max, left.max >> right.min),
        _ if let (Some(left), Some(right)) = (left.singleton(), right.singleton()) => {
            let value = match op {
                And => left & right,
                Or => left | right,
                Xor => left ^ right,
                _ => unreachable!(),
            };
            (value, value)
        }
        And => (0, left.max.min(right.max)),
        Or | Xor => {
            let bits = i128::BITS - left.max.max(right.max).leading_zeros();
            (0, (1_i128 << bits) - 1)
        }
        WrapAdd | WrapSub | WrapMul => unreachable!("handled wrapping"),
    };
    Some(range)
}

fn equal_product(state: &State, ty: &Type, left: &Value, right: &Value) -> Option<bool> {
    match (ty, left, right) {
        (Type::Record(record), Value::Record(left), Value::Record(right)) => {
            if let Some(variants) = &record.enum_payloads {
                let (Value::Int(a), Value::Int(b)) = (&left[0], &right[0]) else {
                    return None;
                };
                if !compare_numbers(state, BinOp::Eq, a, b)?? {
                    return Some(false);
                }
                let tag = usize::try_from(state.narrowed(a).singleton()?).ok()?;
                return match *variants.get(tag)? {
                    Some(field) => {
                        equal_product(state, &record.fields[field].ty, &left[field], &right[field])
                    }
                    None => Some(true),
                };
            }
            let mut result = Some(true);
            for ((field, left), right) in record.fields.iter().zip(left).zip(right) {
                match equal_product(state, &field.ty, left, right) {
                    Some(false) => return Some(false),
                    Some(true) => {}
                    None => result = None,
                }
            }
            result
        }
        (Type::Unit, Value::Unit, Value::Unit) => Some(true),
        (Type::Int(_), Value::Int(left), Value::Int(right)) => {
            compare_numbers(state, BinOp::Eq, left, right)?
        }
        (Type::Bool, Value::Bool(Some(left)), Value::Bool(Some(right))) => Some(left == right),
        (Type::Char, Value::Char(Some(left)), Value::Char(Some(right))) => Some(left == right),
        _ => None,
    }
}

fn compare_numbers(
    state: &State,
    op: BinOp,
    left: &Number,
    right: &Number,
) -> Option<Option<bool>> {
    let ordered = |left: &Number, right: &Number, strict| {
        let proven = if strict {
            state.strictly_less(left, right)
        } else {
            state.less_or_equal(left, right)
        };
        if proven {
            return Some(true);
        }
        let contradicted = if strict {
            state.less_or_equal(right, left)
        } else {
            state.strictly_less(right, left)
        };
        contradicted.then_some(false)
    };
    Some(match op {
        BinOp::Lt => ordered(left, right, true),
        BinOp::Le => ordered(left, right, false),
        BinOp::Gt => ordered(right, left, true),
        BinOp::Ge => ordered(right, left, false),
        BinOp::Eq | BinOp::Ne => {
            let equality = if let (Some(left), Some(right)) = (left.singleton(), right.singleton())
            {
                Some(left == right)
            } else if left.symbol.is_some() && left.symbol == right.symbol {
                Some(true)
            } else if state.strictly_less(left, right)
                || state.strictly_less(right, left)
                || state.variant_facts.disjoint(left, right)
                || state.known_distinct(left, right)
            {
                Some(false)
            } else if state.less_or_equal(left, right) && state.less_or_equal(right, left) {
                Some(true)
            } else {
                None
            };
            equality.map(|equal| equal == (op == BinOp::Eq))
        }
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

fn owning_option_tag_test<'a>(op: BinOp, left: &'a Expr, right: &'a Expr) -> Option<&'a Expr> {
    if !matches!(op, BinOp::Eq | BinOp::Ne) {
        return None;
    }
    let option = match (&left.kind, &right.kind) {
        (ExprKind::None, _) => right,
        (_, ExprKind::None) => left,
        _ => return None,
    };
    (matches!(option.ty, Type::Option(_)) && !option.ty.is_copy()).then_some(option)
}

pub(crate) fn is_read_only(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Int(_)
        | ExprKind::Bool(_)
        | ExprKind::Char(_)
        | ExprKind::Text(_) | ExprKind::AssetBytes(_)
        | ExprKind::Unit
        | ExprKind::None
        | ExprKind::Static(_)
        | ExprKind::OldStatic(_)
        | ExprKind::Old { .. }
        | ExprKind::FunctionRef(_) => true,
        ExprKind::Len(array) | ExprKind::DataCapacity(array) => is_read_only_array(array),
        ExprKind::OwnedString(
            crate::ir::OwnedStringOp::Len
            | crate::ir::OwnedStringOp::Capacity
            | crate::ir::OwnedStringOp::View,
            args,
        ) => args.iter().all(is_read_only_place),
        ExprKind::Local(_) => expr.ty.is_copy(),
        ExprKind::Borrow { place, .. } => is_read_only_place(place),
        ExprKind::RawToRef { pointer, .. } => is_read_only(pointer),
        ExprKind::Some(value)
        | ExprKind::Comptime(value)
        | ExprKind::Neg(value)
        | ExprKind::IntCast(value)
        | ExprKind::EnumRetype(value)
        | ExprKind::Not(value)
        | ExprKind::Inner(value)
        | ExprKind::RawIsNull(value)
        | ExprKind::Slice(value)
        | ExprKind::StringFromBytes(value) => expr.ty.is_copy() && is_read_only(value),
        ExprKind::Deref(value) => {
            expr.ty.is_copy()
                && if matches!(value.ty, Type::Owner(_)) {
                    is_read_only_place(value)
                } else {
                    is_read_only(value)
                }
        }
        ExprKind::Slots(crate::ir::SlotOp::Capacity | crate::ir::SlotOp::Get, args)
        | ExprKind::HashMap(
            crate::ir::HashMapOp::Len
            | crate::ir::HashMapOp::Get
            | crate::ir::HashMapOp::ContainsKey,
            args,
        ) => is_read_only_place(&args[0]) && args[1..].iter().all(is_read_only),
        ExprKind::Simd(
            crate::ir::SimdOp::CopyToSlice
            | crate::ir::SimdOp::StoreChunkProven
            | crate::ir::SimdOp::StoreChunkIfPresent
            | crate::ir::SimdOp::ScatterPointers
            | crate::ir::SimdOp::ScatterPointersSelect
            | crate::ir::SimdOp::StoreSelect
            | crate::ir::SimdOp::StoreSelectProven
            | crate::ir::SimdOp::Scatter
            | crate::ir::SimdOp::ScatterSelect
            | crate::ir::SimdOp::ScatterProven
            | crate::ir::SimdOp::ScatterSelectProven
            | crate::ir::SimdOp::LaneSet
            | crate::ir::SimdOp::LaneSetChecked,
            _,
        ) => false,
        ExprKind::Array(items) | ExprKind::MemoryPredicate(_, items) | ExprKind::Simd(_, items) => {
            items.iter().all(is_read_only)
        }
        ExprKind::Record(fields) => fields.iter().all(|(_, value)| is_read_only(value)),
        ExprKind::Field(base, 0) if base.ty.needs_drop() && matches!(&base.ty, Type::Record(record) if record.enum_payloads.is_some()) => {
            is_read_only_place(base)
        }
        ExprKind::Field(base, _) if matches!(&base.ty, Type::Record(record) if record.enum_payloads.is_some() || builtin_option_variant_record(record) || record.enum_variant.is_some() && record.fields[0].name == "<discriminant>") => {
            is_read_only(base)
        }
        ExprKind::Field(base, _) => expr.ty.is_copy() && is_read_only_place(base),
        ExprKind::Call(_, items, AllocationEffect::Free, _) => items
            .iter()
            .all(|item| !is_writable_pointer(&item.ty) && is_read_only(item)),
        ExprKind::PackTraitRef { reference, .. } => is_read_only(reference),
        ExprKind::PackTraitOwner { .. }
        | ExprKind::BorrowTraitOwner(_)
        | ExprKind::PackTraitInline { .. }
        | ExprKind::BorrowTraitInline(_)
        | ExprKind::TraitOwnerData(_) => false,
        ExprKind::CallTrait { receiver, args, .. } => {
            is_read_only(receiver) && args.iter().all(is_read_only)
        }
        ExprKind::Index(base, index) => {
            expr.ty.is_copy() && is_read_only_array(base) && is_read_only(index)
        }
        ExprKind::Subslice { base, start, end } => {
            is_read_only_array(base) && is_read_only(start) && is_read_only(end)
        }
        ExprKind::ArithmeticFits(_, left, right) | ExprKind::IntBits(_, left, right) => {
            is_read_only(left) && is_read_only(right)
        }
        ExprKind::Binary(op, left, right) => match owning_option_tag_test(*op, left, right) {
            Some(option) => is_read_only_place(option),
            None => is_read_only(left) && is_read_only(right),
        },
        ExprKind::Quantified {
            start,
            end,
            predicate,
            ..
        } => is_read_only(start) && is_read_only(end) && is_read_only(predicate),
        ExprKind::Ghost {
            bindings,
            condition,
        } => {
            bindings
                .iter()
                .all(|(_, initializer)| is_read_only(initializer))
                && is_read_only(condition)
        }
        _ => false,
    }
}

fn is_read_only_place(place: &Expr) -> bool {
    match &place.kind {
        ExprKind::Local(_) => true,
        ExprKind::Deref(value) => is_read_only(value) || matches!(value.kind, ExprKind::Local(_)),
        ExprKind::Index(base, index) => is_read_only_array(base) && is_read_only(index),
        ExprKind::Field(base, _) => is_read_only_place(base),
        _ => false,
    }
}

fn is_read_only_array(array: &Expr) -> bool {
    // Array operations can resolve a computed reference to its checked
    // backing place. Other shapes still need a non-moving place read.
    is_read_only_place(array)
        || matches!(array.ty, Type::Ptr { .. } | Type::String) && is_read_only(array)
}

impl Checker<'_> {
    fn assume(&mut self, state: &mut State, condition: &Expr, truth: bool) -> bool {
        if let Some(possible) = variant_facts::assume(state, condition, truth) {
            return possible;
        }
        match &condition.kind {
            ExprKind::RawIsNull(operand) => {
                if let Some(Value::ForeignHandle(root)) = peek_value(state, operand) {
                    let root = *root;
                    let handle = state.roots[root].handle.as_mut().unwrap();
                    match handle.status {
                        HandleStatus::MaybeNull => {
                            if truth && handle.loan { state.native_loan_active = false; }
                            handle.status = if truth {
                                HandleStatus::Null
                            } else {
                                HandleStatus::Live
                            };
                        }
                        HandleStatus::Null => return truth,
                        HandleStatus::Live | HandleStatus::Released(_) => return !truth,
                    }
                }
                true
            }
            ExprKind::MemoryPredicate(
                MemoryPredicate::Readable
                | MemoryPredicate::Writable
                | MemoryPredicate::Initialized,
                operands,
            ) if truth => memory_predicates::assume_range(state, &operands[0], &operands[1]),
            ExprKind::ArithmeticFits(op, left, right) if truth => {
                if let (Some(left), Some(right)) =
                    (peek_number(state, left), peek_number(state, right))
                {
                    state.arithmetic_guard = Some(Box::new(ArithmeticGuard {
                        op: *op,
                        left,
                        right,
                    }));
                }
                true
            }
            ExprKind::Bool(value) => *value == truth,
            ExprKind::Local(_)
            | ExprKind::Static(_)
            | ExprKind::Inner(_)
            | ExprKind::Simd(crate::ir::SimdOp::LaneExtract, _)
                if condition.ty == Type::Bool =>
            {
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
                let Some(a) = comparison_number(state, left) else {
                    return true;
                };
                let Some(b) = comparison_number(state, right) else {
                    return true;
                };
                if !assume_order(state, *op, &a, &b, truth) {
                    return false;
                }
                if matches!((*op, truth), (BinOp::Eq, true) | (BinOp::Ne, false)) {
                    record_snapshot_order(state, &a, right, &b);
                    record_snapshot_order(state, &b, left, &a);
                }
                true
            }
            _ => true,
        }
    }

    fn assume_absence(&mut self, state: &mut State, option: &Expr, absent: bool) -> bool {
        let Type::Option(inner) = &option.ty else {
            return true;
        };
        let Some(place) = (match &option.kind {
            ExprKind::Local(id) => local_root(state, *id).map(Place::root),
            ExprKind::Deref(pointer) if option.ty.is_copy() || borrowable_owning_value(&option.ty) => match peek_value(state, pointer) {
                Some(Value::Pointer(pointer)) if option.ty.is_copy() || (!pointer.mutable
                    && pointer.place.variant_guard().is_none() && pointer.place.selectors.iter().all(|s| s.exact().is_some())
                    && pointer.place.window.is_none()) => Some(pointer.place.clone()),
                _ => None,
            },
            _ => None,
        }) else {
            return true;
        };
        let Some(value) = peek_place_mut(state, &place) else {
            return true;
        };
        match value {
            Value::Some(_) => !absent,
            Value::None => absent,
            Value::Maybe(payload) => {
                let payload = payload.take();
                let replacement = if absent {
                    if let Some(payload) = payload {
                        state.add_bounds(payload.absent_bounds);
                        if let Some(token) = payload.outcome_token {
                            state.activate_outcome(token, false);
                        }
                        let mut absent_roots = Vec::new();
                        if let Value::Shared(heap) = payload.value {
                            absent_roots.push(heap);
                        } else {
                            owned_roots(state, &payload.value, &mut absent_roots);
                        }
                        // The absent path owns no object. Remove each hypothetical
                        // identity without recording a free effect.
                        for root in absent_roots {
                            state.roots[root].contents = Contents::Invalid(
                                option.span,
                                "Allocation did not succeed on this path",
                            );
                            state.roots[root].shared = None;
                        }
                    }
                    Value::None
                } else {
                    match payload.map(|payload| *payload) {
                        Some(PresentPayload {
                            mut value,
                            bounds,
                            present_key,
                            outcome_token,
                            ..
                        }) => {
                            state.add_bounds(bounds);
                            if let Some(key) = present_key {
                                remember_present_term(state, *key, &mut value, option.span);
                            }
                            if let Some(token) = outcome_token {
                                state.activate_outcome(token, true);
                            }
                            if !state.activate_lookup(&value) {
                                return false;
                            }
                            invariants::result(state, inner, &mut value, option.span);
                            Value::Some(Box::new(value))
                        }
                        None => {
                            let mut value = unknown(inner).unwrap();
                            state.track_number(option.span, &mut value);
                            invariants::result(state, inner, &mut value, option.span);
                            Value::Some(Box::new(value))
                        }
                    }
                };
                *peek_place_mut(state, &place)
                    .expect("the option slot stays live during refinement") = replacement;
                true
            }
            _ => true,
        }
    }

    fn call(
        &mut self,
        state: &mut State,
        id: usize,
        args: &[Expr],
        allocation: AllocationEffect,
        types: &[Type],
        span: Span,
        direct:bool,
    ) -> Checked<Value> {
        let signature = &self.signatures[id];
        let subset_call=signature.params.iter().any(|p|p.ty.contains_subset_reference());
        if (self.subset_read_helper||subset_call)
            && (!direct||!types.is_empty()||signature.type_params!=0||signature.foreign.is_some()||signature.ffi.is_some()
                ||!self.verified_callees.get(id).copied().unwrap_or(false)||!signature.dispatch_ready
                ||signature.call_write_footprint.as_ref().is_none_or(|w|!w.is_empty())
                ||signature.call_permissions.as_ref().is_none_or(|p|p.deallocates||p.reads.unknown)
                ||self.subset_read_helper&&!subset_call
                ||subset_call&&!subset_reference_interface(signature)){
            self.reached_calls.insert((span.file,span.start,span.end,id));
            self.unsupported(state,span,"Shared enum subset calls need a completed independent direct read-only callee");return Err(());
        }
        if let Some(foreign) = signature.foreign {
            if state.active_native_loan().is_some_and(|h| h.closer != id) {
                self.unsupported(state, span, "A scoped native loan must end before invoking another foreign function.");
                return Err(());
            }
            return self.foreign_call(state, id, foreign, args, span);
        }
        let instantiated;
        let signature = if types.is_empty() {
            signature
        } else {
            instantiated = crate::generics::instantiate(signature, types);
            &instantiated
        };
        if (signature.ret.contains_mixed_owner_enum()
            ||signature.params.iter().any(|p|p.ty.contains_mixed_owner_enum()))
            && (!direct||!types.is_empty()||signature.type_params!=0||signature.ffi.is_some()){
            self.unsupported(state,span,"Mixed owning enum transfers require direct concrete ordinary calls");
            return Err(());
        }
        if signature.params.iter().any(|p|p.ty.contains_subset_reference())&&!types.is_empty(){
            self.unsupported(state,span,"Shared enum subset references cannot cross generic calls");return Err(());
        }
        // A generic proof can rely on the selected method's interface. Extra
        // facts proved for this particular implementation would not hold for
        // every implementation of that interface.
        let declared = signature
            .declared_ensures
            .filter(|_| self.declared_interfaces);
        // The declared interface can supply only its explicit empty
        // external-memory guarantee. Require the current selected ordinary
        // method's ephemeral certificate plus its matching typed frame and
        // completed proof, never a concrete callee footprint as authority.
        let declared_empty_memory=declared.is_some()&&direct&&types.is_empty()
            && allocation==AllocationEffect::Free
            && signature.trait_memory_contract==crate::ir::TraitMemoryContract::Verified
            && self.verified_callees.get(id)==Some(&true)
            && signature.empty_trait_memory_shape()
            && signature.call_write_footprint.as_ref().is_some_and(|f|f.as_ref()==&WriteFootprint::default())
            && signature.call_permissions.as_ref().is_some_and(|p|!p.deallocates&&p.reads.is_empty())
            && signature.static_effects.as_ref().is_some_and(|effects|effects.is_empty());
        let (ensures, call_memory) = if let Some(count) = declared {
            (&signature.ensures[..count], None)
        } else {
            (signature.ensures.as_slice(), signature.call_memory.as_ref())
        };
        let footprint = signature
            .call_write_footprint
            .as_deref()
            .filter(|footprint| {
                !footprint.unknown
                    && declared.is_none()
                    && self.verified_callees.get(id) == Some(&true)
            });
        // The static function-value type can widen the target's effect.
        // The target's own interface remains a lower bound.
        let allocation = if signature.allocation == AllocationEffect::MayAllocate {
            signature.allocation
        } else {
            allocation
        };
        let raw = raw_entries(signature);
        let handle_borrows = signature.permission_frame.as_ref()
            .map(|frame| frame.handle_borrows.as_slice()).unwrap_or_default();
        // The interface pass may use only a completed exact declared
        // BorrowHandle obligation of a direct monomorphic trait method.
        // Keep declared mode for all postconditions and memory effects.
        let declared_handle_verified = declared.is_some() && direct
            && types.is_empty() && signature.type_params == 0
            && signature.trait_handle_contract == crate::ir::TraitHandleContract::Verified
            && signature.unavailable_effect_closers.is_empty();
        if !handle_borrows.is_empty() && ((declared.is_some() && !declared_handle_verified)
            || self.verified_callees.get(id) != Some(&true)) {
            self.reached_calls.insert((span.file, span.start, span.end, id));
            self.unsupported(state, span, "A borrowed native handle requires a completed verified ordinary callee.");
            return Err(());
        }
        let writes = raw.as_ref().is_some_and(|entries| entries.iter().any(|entry| matches!(entry, RawEntry::Initialize(_) | RawEntry::Write(_))))
            || signature
                .params
                .iter()
                .any(|param| is_writable_pointer(&param.ty));
        if !supported_pointer_parameters(signature) {
            self.unsupported(state, span,
                "A writable call needs one writable Copy view, two Copy slices or closed C-layout objects, or a closed object and a Copy slice, with a Disjoint precondition for their full extents, one writer with two plain scalar or supported flat float-record readers each proved disjoint from the writer, or a SamePlace or SameInstance precondition tying a writable view to one read-only view.");
            return Err(());
        }
        if raw.is_some() && self.verified_callees.get(id) != Some(&true) {
            self.reached_calls
                .insert((span.file, span.start, span.end, id));
            self.unsupported(state, span,
                "A raw memory contract requires a completed verified callee before the call can use it.");
            return Err(());
        }
        if writes && self.verified_callees.get(id) != Some(&true) {
            self.unsupported(state, span,
                "A call through a writable pointer needs a completed verified callee. Recursive and conditional writable calls are outside the supported subset.");
            return Err(());
        }
        let output = prefix::output_parameter(signature);
        let mut pending = None;
        let mut arguments = Vec::with_capacity(args.len());
        for (position, argument) in args.iter().enumerate() {
            if output == Some(position) {
                if footprint.is_none() || self.stage.is_some() {
                    self.unsupported(
                        state,
                        span,
                        "The output slice needs a completed write proof.",
                    );
                    return Err(());
                }
                let (view, initialization) = self.output_argument(state, argument)?;
                pending = Some(initialization);
                arguments.push(view);
            } else {
                arguments.push(self.eval(state, argument)?);
            }
        }
        let within_loan = state.active_native_loan().is_some();
        // A completed direct ordinary body may use the additional closed
        // Hue value shape. The original C-object reference gate stays exact.
        let ordinary_verified = within_loan && direct
            && self.verified_callees.get(id) == Some(&true)
            && signature.foreign.is_none() && signature.ffi.is_none()
            && signature.unavailable_effect_closers.is_empty()
            && signature.body_allocation == AllocationEffect::Free;
        let hue_values = ordinary_verified && types.is_empty() && signature.type_params == 0;
        // A non-staged generic body is proved once for its pure Copy domain.
        // Require that its original runtime interface already has closed
        // by-value shapes: substitution must change only nominal identity,
        // never admit a runtime TypeParam or reference. Staged generics
        // instead lower to a distinct concrete function ID before this pass.
        let phantom = ordinary_verified && !types.is_empty() && signature.dispatch_ready
            && loan_phantom_interface(&self.signatures[id], signature, types);
        if within_loan && !(declared.is_none() && allocation == AllocationEffect::Free
            && ((types.is_empty() && loan_local_helper(signature, hue_values))
                || (phantom && loan_local_helper(signature, true))))
        {
            self.reached_calls.insert((span.file, span.start, span.end, id));
            self.unsupported(state, span, "A scoped native loan may call only independently verified allocation-free local helpers with closed arguments and result.");
            return Err(());
        }
        let raw_initializer = if let Some(&RawEntry::Initialize(parameter)) = raw.as_ref().and_then(|entries| entries.iter().find(|entry| matches!(entry, RawEntry::Initialize(_))))
            && let Value::RawPointer(Some(pointer)) = &arguments[parameter]
        {
            let Type::RawPtr { inner, .. } = &signature.params[parameter].ty else {
                unreachable!()
            };
            Some((pointer.clone(), inner.as_ref()))
        } else {
            None
        };
        // Arguments are checked together after evaluation. A later argument
        // may have changed the storage referenced by an earlier one.
        for ((arg, value), param) in args.iter().zip(&arguments).zip(&signature.params) {
            self.check_record_transfer(state, &param.ty, value, arg.span)?;
        }
        if allocation == AllocationEffect::MayAllocate {
            // The syntactic permission remains MayAllocate even when this
            // particular target supplies a proved allocation-free body.
            // Only a direct concrete call can use the completed target fact.
            let proved_provider_free=direct && types.is_empty() && self.concrete_body
                && !self.declared_interfaces && self.verified_callees.get(id)==Some(&true)
                && signature.provider_allocation==crate::ir::ProviderAllocation::VerifiedFree
                && signature.body_allocation==AllocationEffect::Free;
            if !proved_provider_free {self.report.reached_allocating_call = true;}
            if self
                .require_allocation_effect(
                    state,
                    span,
                    "This invocation has a potentially allocating interface",
                    (signature.allocation == allocation).then_some(signature.declaration),
                )
                .is_err()
            {
                self.reached_calls
                    .insert((span.file, span.start, span.end, id));
                return Err(());
            }
            self.resource_permission(
                state,
                span,
                ResourcePermission::Allocate,
                Some(signature.declaration),
            )?;
        }
        let takes_owner = signature
            .params
            .iter()
            .any(|param| can_transfer_owner(&param.ty));
        let returns_owner = can_transfer_owner(&signature.ret);
        if (takes_owner || returns_owner) && self.verified_callees.get(id) != Some(&true) {
            // Retain this dependency so a repaired callee can unblock the call.
            self.reached_calls
                .insert((span.file, span.start, span.end, id));
            let diagnostics_before = self.report.diagnostics.len();
            self.unsupported(
                state,
                span,
                "Transferring heap ownership at a call requires a completed verified callee.",
            );
            if self.report.diagnostics.len() != diagnostics_before {
                self.report.unverified_owner_calls.push(ReachedCall { callee: id, span });
            }
            return Err(());
        }
        if takes_owner && !owner_interface_supported(signature)
        {
            self.unsupported(state, span, "A call transferring heap ownership accepts only one independent plain Copy reference and independent immutable text.");
            return Err(());
        }
        let mut transferring = Vec::new();
        let mut writable_targets = [None, None];
        let mut target_count = 0;
        for (parameter_id, ((argument, parameter), value)) in args
            .iter()
            .zip(&signature.params)
            .zip(&arguments)
            .enumerate()
        {
            if let Some(borrow) = handle_borrows.iter().find(|borrow| borrow.parameter == parameter_id) {
                self.verify_c_handle_use(state, value, borrow.closer, argument.span, signature.declaration).ok_or(())?;
                self.prove("HUE-F014", argument.span);
                continue;
            }
            let lent_reference = within_loan && matches!(parameter.ty, Type::Ptr { .. })
                && matches!(value, Value::Pointer(p) if state.roots[p.place.root].handle.as_ref().is_some_and(|h| h.loan && h.status == HandleStatus::Live));
            if !lent_reference { self.check_handle_local(state, value, argument.span)?; }
            if existential::uses_descriptor_parameter(&parameter.ty) {
                self.check_trait_argument(state, value, &parameter.ty, argument.span)?;
                continue;
            }
            if text::is_text(&parameter.ty) {
                if let Some(value) = text::present(value) {
                    self.check_string(state, value, argument.span)?;
                }
                continue;
            }
            if let Type::Ptr { mutable, inner } = &parameter.ty {
                if match inner.as_ref() {
                    Type::Slice(element) => unknown(element).is_none(),
                    ty => unknown(ty).is_none() && !(!*mutable && borrowable_owning_value(ty)),
                } {
                    self.unsupported(
                        state,
                        argument.span,
                        "Pointers crossing a call boundary must refer to initialized Copy data.",
                    );
                    return Err(());
                }
                let Value::Pointer(pointer) = value else {
                    unreachable!()
                };
                if pending.as_ref().is_some_and(|out| out.overlaps(pointer)) {
                    self.unsupported(
                        state,
                        argument.span,
                        "An initialized input cannot share the fresh output array's backing.",
                    );
                    return Err(());
                }
                if *mutable && !pointer.mutable {
                    self.fail(
                        state,
                        "HUE-M005",
                        argument.span,
                        "Writable argument needs write permission",
                        true,
                        "the pointer grants read access".into(),
                        "a writable pointer",
                        "The supplied pointer cannot authorize the callee's writes.",
                        "Pass a writable view of the live initialized storage.",
                        vec![Related {
                            span: pointer.created,
                            message: "Pointer created here".into(),
                        }],
                    );
                    return Err(());
                }
                self.live_storage(state, &pointer.place, argument.span, Some(pointer.created))?;
                if parameter.ty.shared_copy_subset_pointee().is_some()
                    && (argument.ty!=parameter.ty||pointer.mutable||!subset_reference_root(state,&pointer.place,inner)){
                    self.unsupported(state,argument.span,"Shared enum subset call needs its live exact storage and current allowed tag");return Err(());
                }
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
                if *mutable {
                    writable_targets[target_count] =
                        Some((parameter_id, pointer.place.clone(), inner.as_ref()));
                    target_count += 1;
                }
            } else if raw.as_ref().is_some_and(|entries| entries.contains(&RawEntry::Write(parameter_id)))
                && let (Type::RawPtr { inner, .. }, Value::RawPointer(Some(pointer))) =
                    (&parameter.ty, value)
            {
                // The caller requirements below establish permission and live initialization.
                // Join the initialized raw write into the ordinary call footprint.
                writable_targets[target_count] =
                    Some((parameter_id, pointer.place.clone(), inner.as_ref()));
                target_count += 1;
            } else if can_transfer_owner(&parameter.ty) {
                if !owned_roots(state, value, &mut transferring) {
                    self.fail(
                        state, "HUE-M008", argument.span, "Ownership transfer needs unique live storage", true,
                        "an owner has an invalid or repeated allocation identity".into(),
                        "one live allocation per transferred owner",
                        "A transfer cannot pass released storage or duplicate release responsibility.",
                        "Pass only the live owning value, once.", vec![],
                    );
                    return Err(());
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

        // A caller may supply validated text or a plain reference alongside an
        // owner only when it is provably independent of every transferred backing.
        // Argument evaluation already rejects a view into moved inline storage.
        if takes_owner {
            for (parameter, value) in signature.params.iter().zip(&arguments) {
                if parameter.ty != Type::String && !matches!(parameter.ty, Type::Ptr { .. }) { continue; }
                let Value::Pointer(pointer) = value else { unreachable!("verified reference argument") };
                if transferring.iter().any(|&root| !text::separate_backing(state, &pointer.place, &Place::root(root))) {
                    self.unsupported(state, span, "A reference argument may alias storage transferred to this call. Pass independently live storage.");
                    return Err(());
                }
            }
        }
        if writes && footprint.is_none_or(|effects| !effects.is_empty()) {
            self.check_text_call_alias(state, signature, &arguments, &writable_targets, span)?;
        }
        let text_arguments = text::is_text(&signature.ret).then(|| arguments.clone());
        let slice_result = call_memory.and_then(|m| m.slice_result)
            .filter(|_| self.verified_callees.get(id) == Some(&true) && footprint.is_some())
            .and_then(|summary| {
                let Value::Pointer(pointer) = arguments.get(summary.parameter)? else { return None; };
                let mut pointer = pointer.clone();
                let mut prefix_field = false;
                if let Some(field) = summary.field {
                    // A direct field return must not write through any argument.
                    // Recover the exact caller backing while preserving authority.
                    let Type::Ptr { mutable: result_mutable, .. } = &signature.ret else { return None; };
                    if pointer.mutable != *result_mutable || pointer.place.window.is_some()
                        || !footprint.is_some_and(|f| f.is_empty()) { return None; }
                    pointer.place.selectors.push(Selector::at(field));
                    let Type::Ptr { mutable: parameter_mutable, inner } = &signature.params.get(summary.parameter)?.ty else { return None; };
                    if *parameter_mutable != *result_mutable { return None; }
                    let Type::Record(record) = inner.as_ref() else { return None; };
                    match &record.fields.get(field)?.ty {
                        Type::HeapArray(_) if !*result_mutable => {
                            let Some(Value::Owned(root))=peek_place(state,&pointer.place) else{return None;};
                            pointer.place=Place::root(*root);
                            prefix_field=true;
                        }
                        Type::Inline(_,_) => prefix_field=true,
                        _ => return None,
                    }
                    pointer.instance = None;
                }
                let resolve = |m: crate::ir::SliceMeasure| -> Option<Number> {
                    match m {
                        crate::ir::SliceMeasure::Constant(value) => Some(Number::exact(i128::from(value))),
                        crate::ir::SliceMeasure::Argument(index) => match arguments.get(index)? {
                            Value::Int(number) => {
                                let number = state.narrowed(number);
                                (number.min >= 0 && number.max <= u64::MAX as i128).then(|| number.clone())
                            }
                            _ => None,
                        },
                        crate::ir::SliceMeasure::RecordField(index, field) => {
                            let Value::Pointer(record) = arguments.get(index)? else { return None; };
                            if record.place.window.is_some() ||
                                (record.mutable && !footprint.is_some_and(|f| f.is_empty())) { return None; }
                            let mut place = record.place.clone();
                            place.selectors.push(Selector::at(field));
                            let Value::Int(number) = peek_place(state, &place)? else { return None; };
                            let number = state.narrowed(number);
                            (number.min >= 0 && number.max <= u64::MAX as i128).then(|| number.clone())
                        }
                        crate::ir::SliceMeasure::ActualPrefix if prefix_field => {
                            let len = pointer.place.array_len(state)?;
                            Some(Number { min: 0, max: state.narrowed(&len).max, symbol: None })
                        }
                        crate::ir::SliceMeasure::ActualPrefix => None,
                    }
                };
                let window = match summary.window {
                    None => None,
                    Some((start, length)) => Some((resolve(start)?, resolve(length)?)),
                };
                Some((pointer, window))
            });
        if let Some(paths) = &mut self.write_paths
            && writes
            && footprint.is_none_or(|f| !f.is_empty())
        {
            paths.delegation(
                state,
                self.locals,
                signature,
                &arguments,
                footprint.is_some() && signature.dispatch_ready && raw.is_none(),
            );
        }
        let mut forwarded = Vec::new();
        let mut refused = false;
        let preserved = if signature.dispatch_ready
            && target_count == 1
            && raw.is_none()
            && let Some(summary) = footprint.filter(|f| !f.indexed.is_empty())
            && let Some((0, place, _)) = &writable_targets[0]
        {
            refused = option_writes::forwarding::contradicted(
                state,
                place,
                &signature.params,
                &arguments,
                summary,
            );
            if !refused {
                forwarded = option_writes::forwarding::pending(
                    state,
                    place,
                    &arguments,
                    &summary.forwarded,
                );
                option_writes::preserved(state, place, &arguments, &summary.indexed)
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        if !declared_empty_memory {
            self.record_call_reads(state, signature, &arguments, declared.is_some(), span)?;
        }
        let scalar_update = call_memory.and_then(|summary| summary.scalar_update);
        let update_operand = scalar_update.map(|update| arguments[update.operand].clone());
        let mut result = unknown(&signature.ret);
        let post_write_ensures =
            writes && raw.is_none() && footprint.is_some_and(|effects| !effects.is_empty());
        let copies = declared.is_none()
            && raw.is_none()
            && footprint.is_some()
            && ensures.iter().any(element_copies::copy_clause);
        let use_postconditions = self.verified_callees.get(id) == Some(&true)
            && !ensures.is_empty()
            && !ensures.iter().any(statics::mentions_static)
            && (matches!(
                result,
                Some(Value::Int(_) | Value::Bool(_) | Value::Maybe(_) | Value::Record(_))
            ) || post_write_ensures && matches!(result, Some(Value::Unit))
                || copies)
            && (!writes || raw.is_none() && footprint.is_some());
        let mut post_parameters = None;
        let mut update = lookup::Update::default();
        let mut transfers = Vec::new();
        let mut stable_copy = None;
        let mut write_limits = Vec::new();
        // A verified footprint can restrict the writes of a callee even
        // when its return type has no supported scalar refinement.
        let has_limits = post_write_ensures
            && ensures.iter().any(|clause| {
                matches!(
                    clause.kind,
                    ExprKind::MemoryPredicate(MemoryPredicate::WritesOnly, _)
                )
            });
        // Separation follows from the caller's current observations.
        // Prove requirements independently of any callee guarantees.
        if !signature.requires.is_empty() || has_limits {
            state.separate_observed_rows(None);
        }
        if !signature.requires.is_empty() || use_postconditions || has_limits {
            let lookups: Vec<_> = if use_postconditions
                && !writes
                && raw.is_none()
                && declared.is_none()
                && allocation == AllocationEffect::Free
                && footprint.is_some_and(WriteFootprint::is_empty)
                && signature
                    .static_effects
                    .as_ref()
                    .map_or(!signature.mutable_statics, |effects| effects.is_empty())
                && matches!(&signature.ret, Type::Option(inner) if **inner == Type::USIZE)
            {
                ensures
                    .iter()
                    .filter_map(|clause| lookup::Sample::capture(state, clause, &arguments))
                    .take(8)
                    .collect()
            } else {
                Vec::new()
            };
            let mut call_state = state.clone();
            call_state.locals = vec![None; arguments.len()];
            let post_arguments =
                (use_postconditions && post_write_ensures).then(|| arguments.clone());
            // Capture only caller value identities, before binding the proof's
            // temporary locals. A conditional native wrapper keeps its trust
            // dependency even when its verified Hue interface is effect-free.
            let term = if use_postconditions
                && allocation == AllocationEffect::Free
                && footprint.is_some_and(WriteFootprint::is_empty)
                && signature
                    .call_permissions
                    .as_ref()
                    .is_some_and(|permissions| {
                        permissions.reads.is_empty() && !permissions.deallocates
                    })
                && signature
                    .static_effects
                    .as_ref()
                    .map_or(!signature.mutable_statics, |effects| effects.is_empty())
            {
                result_term(state, ensures, &arguments, ResultOrigin::PureHue)
            } else {
                None
            };
            for (index, argument) in arguments.into_iter().enumerate() {
                call_state.bind(index, args[index].span, Contents::Live(argument));
            }
            for (requirement_id, requirement) in signature.requires.iter().enumerate() {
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
                let Value::Bool(known) = self.eval_proof(&mut call_state, requirement)? else {
                    unreachable!()
                };
                if known != Some(true) {
                    let (facts, condition, mut related) =
                        describe_call_requirement(signature, &call_state, requirement);
                    let causes = signature
                        .inferred_origins
                        .get(requirement_id)
                        .filter(|chain| !chain.is_empty())
                        .map_or(std::slice::from_ref(&requirement.span), Vec::as_slice);
                    related.extend(causes.iter().enumerate().map(|(index, &span)| {
                        Related {
                            span,
                            message: if !signature.inferred_requirement {
                                "Required condition declared here"
                            } else if index + 1 == causes.len() {
                                "The checker inferred this caller obligation from this operation"
                            } else {
                                "The inferred obligation passes through this call"
                            }
                            .into(),
                        }
                    }));
                    self.fail(
                        state, "HUE-M009", span,
                        if known == Some(false) { "Call violates the callee's precondition" }
                        else { "Call requires an unestablished precondition" },
                        known == Some(false), facts, &condition,
                        if known == Some(false) { "The condition is false for these arguments." }
                        else { "The caller's current facts do not imply the condition." },
                        match (matches!(requirement.kind, ExprKind::ArithmeticFits(..)), known) {
                            (true, Some(false)) => "Use a smaller update or choose a wider integer type that can represent the result.",
                            (true, _) => "Bound both operands before calling, or handle overflow in the callee with explicit control flow.",
                            (false, Some(false)) => "Correct the supplied arguments, or revise the callee to handle these inputs before the restricted operation.",
                            _ => "Guard the invocation and handle inputs that do not satisfy the condition, or have the callee guard the operation and handle those inputs. A caller invariant or explicit precondition can establish a fact already guaranteed by the program.",
                        },
                        related,
                    );
                    if known.is_none() && !self.proving_assertion {
                        let origins = std::iter::once(span)
                            .chain(causes.iter().copied())
                            .collect();
                        self.record_requirement_gap(
                            inference::substitute_requirement(
                                requirement,
                                args,
                                span,
                                |id, actual| {
                                    let Contents::Live(Value::Int(number)) =
                                        &call_state.roots[local_root(&call_state, id)?].contents
                                    else {
                                        return None;
                                    };
                                    self.constant_requirement_index(
                                        state,
                                        actual,
                                        call_state.narrowed(number),
                                    )
                                },
                            ),
                            origins,
                        );
                    }
                    return Err(());
                }
                self.prove("HUE-M009", span);
                // The next clause can reuse this proven fact.
                if requirement_id + 1 < signature.requires.len() {
                    self.assume(&mut call_state, requirement, true);
                }
            }
            if use_postconditions || has_limits {
                call_state.snapshot_parameters(signature);
            }
            if has_limits {
                write_limits.extend(ensures.iter().filter_map(|clause| {
                    slice_writes::capture(&call_state, clause, state.roots.len())
                }));
            }
            if use_postconditions {
                if copies {
                    transfers.extend(ensures.iter().filter_map(|clause| {
                        element_copies::Transfer::capture(&call_state, clause, state.roots.len())
                    }));
                    if !writes
                        && allocation == AllocationEffect::Free
                        && footprint.is_some_and(WriteFootprint::is_empty)
                        && signature.call_permissions.as_ref().is_some_and(|p| !p.deallocates && !p.reads.unknown)
                        && signature.static_effects.as_ref().map_or(!signature.mutable_statics, |effects| effects.is_empty())
                        && matches!(signature.ret, Type::Int(_))
                    {
                        stable_copy = ensures.iter().find_map(|clause| {
                            element_copies::StableScalarCopy::capture(
                                &call_state, signature, clause, state.roots.len())
                        });
                    }
                }
                if let Some(arguments) = post_arguments {
                    if declared.is_none()
                        && allocation == AllocationEffect::Free
                        && signature.params.iter().all(|p| !p.mutable)
                        && matches!(&signature.ret, Type::Option(inner) if matches!(inner.as_ref(), Type::Int(_)))
                    {
                        for clause in ensures {
                            update.capture(&call_state, clause, state.roots.len());
                        }
                    }
                    post_parameters = Some((arguments, call_state.old_parameters));
                } else {
                    result = result.map(|value| {
                        self.refine_call_result(
                            state,
                            &mut call_state,
                            signature,
                            ensures,
                            value,
                            span,
                            CallFacts::Result(term),
                        )
                    });
                    if let Some(value) = &mut result {
                        for sample in lookups {
                            sample.apply(state, value, span);
                        }
                    }
                }
            }
        }
        if !declared_empty_memory {
            self.apply_static_call(state, signature, declared.is_some(), span)?;
        }
        for &root in &transferring {
            if state.roots[root].may_alias_external {
                // Consumption invalidates caller-visible views into the complete
                // moved graph. Parameter-relative owner effects remain conservative.
                self.record_write(state, &Place::root(root), span, Some(signature.declaration))?;
            }
        }
        for root in transferring {
            state.roots[root].contents =
                Contents::Invalid(span, "Ownership transferred through this call");
        }
        if returns_owner {
            // Only a verified direct signature can publish this exact typed
            // fact. Construct the active nonowning payload and no hypothetical
            // inactive roots; do not alter the ordinary transfer checks.
            let precise = call_memory.and_then(|memory|memory.owner_enum_result.as_ref())
                .filter(|fact| fact.return_ty==signature.ret
                    && valid_owner_enum_tag(signature,fact.tag,fact.field))
                .and_then(|fact| {
                    let Type::Record(record)=&signature.ret else {return None;};
                    let mut fields=vec![Value::Unit;record.fields.len()];
                    fields[0]=Value::Int(Number::exact(fact.tag as i128));
                    fields[fact.field]=boundary_value(state,&record.fields[fact.field].ty,span)?;
                    Some(Value::Record(fields))
                });
            result = precise.or_else(||boundary_value(state, &signature.ret, span));
            if let (Some(Value::Owned(root)), Some(facts)) = (
                &result,
                call_memory.and_then(|summary| summary.owner_result),
            ) {
                let contents = match facts {
                    ScalarFacts::Int { min, max } => Some(Value::Int(Number {
                        min,
                        max,
                        symbol: None,
                    })),
                    ScalarFacts::Bool(value) => Some(Value::Bool(Some(value))),
                    ScalarFacts::Unknown => None,
                };
                if let Some(contents) = contents {
                    state.roots[*root].contents = Contents::Live(contents);
                }
            }
        }
        let text_result = text_arguments
            .filter(|_| self.verified_callees.get(id) == Some(&true))
            .zip(call_memory.and_then(|memory| memory.text_result.as_ref()));
        if result.is_none() && text_result.is_none() && slice_result.is_none() {
            self.unsupported(
                state,
                span,
                "Returning this ownership or pointer shape is outside the verified call model.",
            );
            return Err(());
        }
        if footprint.is_none()&&!declared_empty_memory {
            self.opaque_write(
                state,
                span,
                "Only a completed verifier result with a known write footprint can bound this call.",
                Some(signature.declaration),
            )?;
        }
        if let Some((pointer, ty)) = raw_initializer {
            let initialized = unknown(ty).expect("supported raw initializer type");
            self.initialize_place(
                state,
                &pointer,
                initialized,
                span,
                Some(signature.declaration),
            )?;
        }
        let mut on_absence = if !refused
            && footprint.is_some_and(|f| f.only_on_some)
            && signature.dispatch_ready
            && target_count == 1
            && raw.is_none()
        {
            option_writes::capture(state, &writable_targets[0].as_ref().unwrap().1)
        } else {
            Vec::new()
        };
        for (parameter, place, ty) in writable_targets.into_iter().flatten() {
            let selected = footprint.map(|summary| {
                // Refine just the covered array. Preserve writes to length
                // and sibling metadata, and keep precise inferred paths.
                let mut places = Vec::new();
                for write in summary.writes.iter().filter(|w| w.parameter == parameter) {
                    let Some(projected) = frames::project(state, &place, &write.projections) else {
                        continue;
                    };
                    let selected_type = write
                        .type_in(&signature.params)
                        .expect("verified footprint matches the parameter type");
                    if let Type::Slice(element) | Type::Inline(element, _) = selected_type
                        && let Some(limit) = write_limits.iter().find(|limit| limit.covers(write))
                    {
                        for index in &limit.indices {
                            let mut cell = projected.clone();
                            cell.window = None;
                            cell.selectors.push(Selector::from_number(index));
                            places.push((cell, element.as_ref(), Some(index)));
                        }
                    } else {
                        places.push((projected, selected_type, None));
                    }
                }
                places
            });
            if let Some(places) = &selected {
                if let Some(paths) = &mut self.write_paths {
                    paths.entry_batch = !state.wrote_parameter;
                }
                for (selected_place, _, index) in places {
                    self.record_write_at(
                        state,
                        selected_place,
                        span,
                        Some(signature.declaration),
                        *index,
                    )?;
                }
                if let Some(paths) = &mut self.write_paths {
                    paths.entry_batch = false;
                }
            }
            if let Some(places) = selected {
                // Only skip havoc after checking the declared writes. On
                // this path success is impossible and refusal is write-free.
                if refused || places.is_empty() {
                    continue;
                }
                if let (Some(update), Some(right)) = (scalar_update, update_operand.as_ref())
                    && update.pointer == parameter
                {
                    let left = self.inspect_place(state, &place, ty, span)?;
                    let value = self.binary(
                        state,
                        update.op,
                        left,
                        state.with_range(right.clone()),
                        ty,
                        span,
                        None,
                    )?;
                    let target = Expr {
                        kind: ExprKind::Deref(Box::new(args[update.pointer].clone())),
                        ty: ty.clone(),
                        span,
                    };
                    self.store(state, place.clone(), &target, value, span)?;
                } else {
                    for (selected_place, selected_type, index) in places {
                        let saved = state.unaffected_cells(&selected_place, index);
                        self.havoc_writable_argument(state, &selected_place, selected_type, span)?;
                        state.reads.extend(saved);
                    }
                }
            } else {
                self.havoc_writable_argument(state, &place, ty, span)?;
            }
            if footprint.is_some() {
                invariants::after_write(state, &place, ty);
            }
        }
        if let Some(initialization) = pending {
            self.publish_output(state, initialization, span)?;
        }
        if let Some((arguments, summary)) = text_result {
            result = Some(self.instantiate_text_result(
                state,
                &signature.ret,
                summary,
                &arguments,
                span,
            )?);
        }
        if let Some((mut pointer, window)) = slice_result {
            // Copy only the descriptor; retain the caller's original backing and
            // lifetime. Compose a proved argument-derived subrange relative to that
            // exact argument, never to the enclosing allocation or callee root.
            // Construct after all callee write effects.
            self.live_storage(state, &pointer.place, span, Some(pointer.created))?;
            if let Some((relative, length)) = window {
                let start = pointer.place.window.as_ref().map_or_else(
                    || relative.clone(),
                    |outer| add_offsets(state.narrowed(&outer.start), &relative),
                );
                let mut length = Value::Int(length);
                state.track_number(span, &mut length);
                let Value::Int(length) = length else { unreachable!() };
                pointer.place.window = Some(Box::new(SliceWindow {
                    start,
                    len: length,
                }));
            }
            let Type::Ptr { mutable, .. } = &signature.ret else { unreachable!() };
            pointer.mutable = *mutable;
            pointer.created = span;
            result = Some(Value::Pointer(pointer));
        }
        // The call and its permission checks still occur. Refine the
        // outcome before importing postconditions about the exit state.
        let mut value = if refused {
            match signature.ret {
                Type::Bool => Value::Bool(Some(false)),
                _ => Value::None,
            }
        } else {
            result.expect("verified call result")
        };
        if let Some((arguments, old_parameters)) = post_parameters {
            // The same argument addresses see the new contents. Only explicit
            // old snapshots keep their pre-call values.
            let mut after = state.clone();
            after.locals = vec![None; arguments.len()];
            after.old_parameters = old_parameters;
            for (index, (argument, expression)) in arguments.into_iter().zip(args).enumerate() {
                after.bind(index, expression.span, Contents::Live(argument));
            }
            value = self.refine_call_result(
                state,
                &mut after,
                signature,
                ensures,
                value,
                span,
                CallFacts::AfterWrite,
            );
        }
        for transfer in transfers {
            transfer.apply(state, &mut value, span);
        }
        if let Some(copy) = stable_copy {
            copy.apply(state, &mut value, span);
        }
        for sample in preserved {
            if state.reads.len() < 64 && !state.reads.contains(&sample) {
                state.reads.push(sample);
            }
        }
        update.apply(state, &mut value, span, &mut on_absence);
        option_writes::defer(state, &mut value, on_absence, span);
        if !forwarded.is_empty() {
            option_writes::forwarding::apply(state, &value, forwarded);
        }
        if self.verified_callees.get(id) == Some(&true) {
            invariants::result(state, &signature.ret, &mut value, span);
        }
        self.reached_calls
            .insert((span.file, span.start, span.end, id));
        Ok(value)
    }

    fn foreign_call(
        &mut self,
        state: &mut State,
        id: usize,
        foreign: ForeignSignature,
        args: &[Expr],
        span: Span,
    ) -> Checked<Value> {
        let signature = &self.signatures[id];
        if matches!(foreign.trust, Some(ForeignTrust::Declared { .. })) {
            let result = self.declared_c_call(state, Some(id), signature, args, span)?;
            self.reached_calls
                .insert((span.file, span.start, span.end, id));
            return Ok(result);
        }
        let origin = signature.declaration;
        self.opaque_read(
            state,
            span,
            "A foreign declaration does not establish all memory or I/O effects.",
            Some(origin),
        )?;
        if signature.allocation == AllocationEffect::MayAllocate {
            self.report.reached_allocating_call = true;
            self.require_allocation_effect(
                state,
                span,
                "Foreign allocation behavior requires a may-allocate interface",
                Some(origin),
            )?;
        }
        let Some(trust) = foreign.trust else {
            self.fail(
                state, "HUE-F005", span, "Foreign call has no trusted memory contract", false,
                "only the ABI signature was declared".into(),
                "a reviewed foreign boundary contract",
                "A signature alone gives no memory or control-flow guarantees.",
                "Review the foreign implementation and add a matching trust contract before calling it.",
                vec![Related { span: origin, message: "External declaration here".into() }],
            );
            return Err(());
        };
        let values = args
            .iter()
            .map(|arg| self.eval(state, arg))
            .collect::<Checked<Vec<_>>>()?;
        if state.active_native_loan().is_some() {
            self.unsupported(state, span, "A scoped native loan must end before invoking another foreign interface.");
            return Err(());
        }
        if let ForeignTrust::Read { pointer, count, .. } = trust {
            let (Value::Pointer(view), Value::Int(count)) = (&values[pointer], &values[count])
            else {
                unreachable!("the trusted buffer interface has checked argument types");
            };
            self.live_storage(state, &view.place, span, Some(view.created))?;
            let length = match view.place.array_len(state) {
                Some(length) => length,
                None => {
                    self.unsupported(
                        state,
                        span,
                        "The foreign read needs an initialized array backing.",
                    );
                    return Err(());
                }
            };
            let count = state.narrowed(count);
            if !state.less_or_equal(count, &length) {
                let invalid = count.min > length.max || state.ordered_symbols(&length, count, true);
                self.fail(
                    state, "HUE-F006", span, "Foreign read extent must fit the supplied buffer", invalid,
                    format!("element count is {}..={}, buffer length is {}..={}", count.min, count.max, length.min, length.max),
                    "count <= buffer.len() for the live initialized buffer",
                    "The foreign read contract permits access to the entire specified prefix.",
                    "Pass a smaller count or guard the call with count <= buffer.len() and handle failure explicitly.",
                    vec![Related { span: foreign.trust_span.unwrap_or(origin), message: "Foreign read contract declared here".into() },
                         Related { span: view.created, message: "Buffer view created here".into() }],
                );
                return Err(());
            }
            self.prove("HUE-F006", span);
        } else if let ForeignTrust::CStr { pointer, .. } = trust {
            let Value::Pointer(view) = &values[pointer] else {
                unreachable!("checked C string view")
            };
            self.live_storage(state, &view.place, span, Some(view.created))?;
        }
        let Some(result) = unknown(&signature.ret) else {
            self.unsupported(
                state,
                span,
                "No abstract value exists for this foreign return representation.",
            );
            return Err(());
        };
        self.report.assumes_foreign_contracts = true;
        self.opaque_write(
            state,
            span,
            "Foreign code's writes are outside the independently verified footprint.",
            Some(origin),
        )?;
        self.reached_calls
            .insert((span.file, span.start, span.end, id));
        Ok(result)
    }

    fn declared_c_call(
        &mut self,
        state: &mut State,
        function: Option<usize>,
        signature: &Signature,
        args: &[Expr],
        span: Span,
    ) -> Checked<Value> {
        if self.stage.is_some() || self.proving_assertion {
            self.unsupported(
                state,
                span,
                "Trusted foreign code executes only at runtime.",
            );
            return Err(());
        }
        let values = args
            .iter()
            .map(|arg| self.eval(state, arg))
            .collect::<Checked<Vec<_>>>()?;
        let frame = signature
            .permission_frame
            .as_deref()
            .expect("checked foreign effect metadata");
        use crate::ir::HandleEffect::*;
        if state.active_native_loan().is_some_and(|h| Some(h.closer) != function || !matches!(frame.handle, Some(EndLoan { .. }))) {
            self.unsupported(state, span, "A scoped native loan must end before invoking another foreign interface.");
            return Err(());
        }
        for borrow in &frame.handle_borrows {
            self.verify_c_handle_use(
                state,
                &values[borrow.parameter],
                borrow.closer,
                args[borrow.parameter].span,
                frame.span,
            )
            .ok_or(())?;
        }
        let released = match frame.handle {
            Some(Release { parameter } | EndLoan { parameter }) => Some(
                self.verify_c_handle_use(
                    state,
                    &values[parameter],
                    function.expect("typed C destructor"),
                    args[parameter].span,
                    frame.span,
                )
                .ok_or(())?,
            ),
            _ => None,
        };
        if let Some(root) = released.filter(|&root| state.roots[root].handle.as_ref().unwrap().borrowed) {
            self.fail(state, "HUE-F015", span, "Cannot release a borrowed C handle", true,
                "the handle belongs to the caller".into(), "a handle acquired in the current function",
                "BorrowHandle preserves the caller's release responsibility.",
                "Release the handle only in its acquiring scope.",
                vec![Related { span: state.roots[root].created, message: "Borrowed handle parameter".into() }]);
            return Err(());
        }
        for lend in &frame.lent_callbacks {
            let index = lend.callback;
            let argument = &args[index];
            let candidate = match &values[index] {
                Value::Function(id) => Some((*id, &self.signatures[*id])),
                _ => None,
            };
            let closed = |path: &crate::ir::WritePath| path.parameter < 2;
            let Some((id, _)) = candidate.filter(|(_, target)| {
                target.dispatch_ready && target.requires.len() == 1 && requires_disjoint_objects(&target.requires[0], 0, 1)
                    && target.call_permissions.as_ref().is_some_and(|effects| !effects.reads.unknown
                        && effects.reads.reads.iter().all(closed) && !effects.deallocates)
                    && target.call_write_footprint.as_ref().is_some_and(|writes| !writes.unknown
                        && writes.writes.iter().all(closed))
            }) else {
                self.fail(state, "HUE-F023", argument.span,
                    "Synchronous lending callback lacks an independent isolation proof", false,
                    "callback has unproven, conditional or external effects".into(),
                    "a known verified allocation-free callback with only the whole-object Disjoint requirement and access confined to the lent object and environment",
                    "The native lender establishes valid initialized disjoint references for the call, but cannot satisfy extra callback preconditions or permit storage escape.",
                    "Use a named verified function with closed C-layout arguments and scalar or unit result.",
                    vec![Related { span: frame.span, message: "Trusted synchronous Lend declared here".into() }]);
                return Err(());
            };
            self.reached_calls.insert((argument.span.file, argument.span.start, argument.span.end, id));
            self.prove("HUE-F023", argument.span);
        }
        for (index, spawned, partitioned) in frame
            .callbacks
            .iter()
            .map(|&index| (index, false, false))
            .chain(
                frame
                    .spawned_callbacks
                    .iter()
                    .map(|&index| (index, true, false)),
            )
            .chain(
                frame
                    .spawned_partitions
                    .iter()
                    .map(|effect| (effect.callback, true, true)),
            )
            .chain(
                frame
                    .started_callbacks
                    .iter()
                    .chain(&frame.dispatched_callbacks)
                    .map(|&index| (index, true, false)),
            )
        {
            let argument = &args[index];
            let candidate = match &values[index] {
                Value::Function(id) => Some((*id, &self.signatures[*id])),
                _ => None,
            };
            let copied = frame.dispatched_callbacks.contains(&index) && crate::ffi::copy_callback(&argument.ty);
            let within_partition = |path: &crate::ir::WritePath| partitioned && path.parameter == 0;
            let isolated = |target: &Signature| {
                target.call_permissions.as_ref().is_some_and(|effects| {
                    !effects.reads.unknown
                        && effects.reads.reads.iter().all(|p| within_partition(p) || (copied && p.parameter == 0))
                        && !effects.deallocates
                }) && target.call_write_footprint.as_ref().is_some_and(|writes| {
                    !writes.unknown && writes.writes.iter().all(within_partition)
                })
            };
            let code = if spawned { "HUE-F018" } else { "HUE-F012" };
            let Some((id, _)) = candidate.filter(|(_, target)| {
                target.dispatch_ready && target.requires.is_empty() && isolated(target)
            }) else {
                let mut related = vec![Related {
                    span: frame.span,
                    message: if spawned {
                        "Worker effect declared here"
                    } else {
                        "Synchronous callback effect declared here"
                    }
                    .into(),
                }];
                let reason = if let Some((_, target)) = candidate {
                    related.push(Related {
                        span: target.declaration,
                        message: "Callback target declared here".into(),
                    });
                    if !target.requires.is_empty() {
                        "The native caller supplies arbitrary scalar inputs and, for a partitioned worker, one initialized element or chunk. It does not establish additional caller requirements."
                    } else if partitioned && target.dispatch_ready {
                        "A partitioned worker may only read or write its assigned element or chunk."
                    } else if spawned && target.dispatch_ready {
                        "A worker cannot read or write shared state. The target has an external or unknown memory footprint."
                    } else if target.dispatch_ready {
                        "The callback has an external or unknown memory footprint that this boundary cannot describe."
                    } else {
                        "The target is not an independently verified allocation-free Hue function."
                    }
                } else {
                    "The callback target could not be resolved to a verified Hue function."
                };
                let (message, required) = if partitioned {
                    (
                        "Partitioned worker lacks an independent isolation proof",
                        "a known, independently verified callback whose only external access is to its assigned element or chunk",
                    )
                } else if spawned {
                    (
                        "Worker callback lacks an independent isolation proof",
                        "a known, independently verified allocation-free Hue function without caller requirements or external memory effects",
                    )
                } else {
                    (
                        "C callback is not verified for arbitrary ABI inputs",
                        "a known, independently verified allocation-free Hue function without caller requirements or external memory effects",
                    )
                };
                self.fail(
                    state, code, argument.span, message, false,
                    candidate.map_or_else(|| "target unknown".into(), |(_, target)| format!("callback target: {}", target.name)),
                    required,
                    reason, "Use a named Hue function that handles invalid inputs internally, without relying on trusted foreign calls.",
                    related,
                );
                return Err(());
            };
            self.reached_calls.insert((
                argument.span.file,
                argument.span.start,
                argument.span.end,
                id,
            ));
            self.prove(code, argument.span);
        }
        for (index, (value, argument)) in values.iter().zip(args).enumerate() {
            if crate::ffi::c_handle_type(&argument.ty) || matches!(frame.handle, Some(EndLoan { parameter }) if parameter == index) {
                continue;
            }
            if !matches!(argument.ty, Type::Ptr { .. } | Type::RawPtr { .. }) {
                continue;
            }
            let Some(pointer) = c_pointer(value) else {
                self.fail(state, "HUE-M021", argument.span, "A trusted foreign call requires a tracked pointer argument", false,
                    "the captured address has opaque provenance".into(),
                    "a live, initialized, aligned C-compatible object with the declared access permissions",
                    "The trusted C body cannot establish alias or lifetime facts for an opaque address at its boundary.",
                    "Pass an address obtained from a live Hue object or a verified reference.",
                    vec![Related { span: signature.declaration, message: "Trusted interface declared here".into() }]);
                return Err(());
            };
            self.live_storage(state, &pointer.place, span, Some(pointer.created))?;
        }
        for (index, left) in frame.spawned_partitions.iter().enumerate() {
            let left = left.slice;
            for right in &frame.spawned_partitions[index + 1..] {
                let right = right.slice;
                let distinct = memory_predicates::disjoint_views(
                    state,
                    (&args[left].ty, &values[left]),
                    (&args[right].ty, &values[right]),
                );
                if distinct != Some(true) {
                    self.fail(
                        state, "HUE-F021", args[right].span,
                        "Concurrent mutable partitions must be disjoint", distinct == Some(false),
                        format!("views passed to '{}' and '{}'", signature.params[left].name, signature.params[right].name),
                        "non-overlapping extents for the scoped worker slices",
                        "Each worker can write any element in its assigned view before all workers join.",
                        "Pass disjoint ranges of one allocation or views into separate allocations.",
                        vec![Related { span: args[left].span, message: "Other worker view passed here".into() }],
                    );
                    return Err(());
                }
                self.prove("HUE-F021", args[right].span);
            }
        }
        let bind_arguments = |state: &State| {
            let mut call = state.clone();
            call.locals = vec![None; args.len()];
            for (id, (value, arg)) in values.iter().zip(args).enumerate() {
                call.bind(id, arg.span, Contents::Live(value.clone()));
            }
            call
        };
        let mut old_parameters = Default::default();
        if !signature.requires.is_empty() || !signature.ensures.is_empty() {
            let mut call = bind_arguments(state);
            for requirement in &signature.requires {
                let Value::Bool(known) = self.eval_proof(&mut call, requirement)? else {
                    unreachable!()
                };
                if known != Some(true) {
                    let (facts, condition, mut related) =
                        describe_call_requirement(signature, &call, requirement);
                    related.push(Related {
                        span: requirement.span,
                        message: "C precondition declared here".into(),
                    });
                    self.fail(state, "HUE-M009", span, "Trusted foreign precondition is not established", known == Some(false),
                        facts, &condition, "Hue must prove the C precondition for these arguments before executing foreign code.",
                        "Establish the condition with a guard, a verified contract, or different arguments.", related);
                    return Err(());
                }
                self.prove("HUE-M009", span);
            }
            if !signature.ensures.is_empty() {
                call.snapshot_parameters(signature);
                old_parameters = call.old_parameters;
            }
        }
        if frame.allocates {
            self.report.reached_allocating_call = true;
            self.require_allocation_effect(
                state,
                span,
                "The C interface permits allocation",
                Some(frame.span),
            )?;
            self.resource_permission(state, span, ResourcePermission::Allocate, Some(frame.span))?;
        }
        if frame.deallocates {
            self.report.reached_deallocation = true;
            self.resource_permission(
                state,
                span,
                ResourcePermission::Deallocate,
                Some(frame.span),
            )?;
        }
        for read in &frame.reads {
            let pointer = c_pointer(&values[read.parameter]).expect("checked C pointer argument");
            if let Some(place) = frames::project(state, &pointer.place, &read.projections) {
                self.record_read(state, &place, span, Some(frame.span))?;
            }
        }
        for write in &frame.writes {
            let pointer = c_pointer(&values[write.parameter]).expect("checked C pointer argument");
            self.check_pointer_permission(state, pointer, true, span)?;
            if let Some(place) = frames::project(state, &pointer.place, &write.projections) {
                let ty = write
                    .type_in(&signature.params)
                    .expect("checked foreign write effect");
                self.record_write(state, &place, span, Some(frame.span))?;
                self.havoc_writable_argument(state, &place, ty, span)?;
            }
        }
        if let Some(root) = released {
            let storage = &mut state.roots[root];
            let handle = storage.handle.as_mut().unwrap();
            handle.status = HandleStatus::Released(span);
            if handle.loan {
                storage.contents = Contents::Invalid(span, "Scoped native loan ended");
                state.native_loan_active = false;
            }
        }
        let fallback = if let Some(Acquire { closer } | Loan { closer }) = frame.handle {
            let loan = matches!(frame.handle, Some(Loan { .. }));
            if loan { state.native_loan_active = true; }
            let mut backing = Vec::new();
            let content = if loan {
                let ty = crate::ffi::c_scoped_loan(&signature.ret).expect("checked loan type");
                if signature.ret.is_private_record_loan() && ty.needs_drop() {
                    let Some(value) = borrowed_owner_value(state, ty, span, &mut backing) else {
                        self.unsupported(state, span, "Private native loan needs an initialized closed Hue record graph.");
                        return Err(());
                    };
                    value
                } else { unknown(ty).expect("closed loan value") }
            } else { Value::Unit };
            let root = state.allocate(span, Contents::Live(content));
            if !backing.is_empty() {
                fn leaf_places(value: &Value, place: Place, optional_origin: bool, result: &mut Vec<(usize, Place)>) {
                    match value {
                        Value::Owned(leaf) => result.push((*leaf, place)),
                        Value::Record(fields) | Value::Array(fields) => {
                            for (index, field) in fields.iter().enumerate() {
                                let mut child = place.clone();
                                if !optional_origin {
                                    child.selectors.push(Selector::at(index));
                                }
                                leaf_places(field, child, optional_origin, result);
                            }
                        }
                        // The option tag may change. Conservatively tie every
                        // possible payload backing to the entire option field,
                        // not an unconditionally addressable payload slot.
                        Value::Some(payload) => leaf_places(payload, place, true, result),
                        Value::Maybe(Some(payload)) => leaf_places(&payload.value, place, true, result),
                        _ => {}
                    }
                }
                let mut places = Vec::new();
                if let Contents::Live(value) = &state.roots[root].contents {
                    leaf_places(value, Place::root(root), false, &mut places);
                }
                if places.len() != backing.len() || !backing.iter().all(|leaf| places.iter().any(|(id,_)| id==leaf)) {
                    self.unsupported(state, span, "The native lender's owner graph requires precise field-relative backing.");
                    return Err(());
                }
                for (leaf, place) in places {
                    state.roots[leaf].text_backing = Some(Box::new([place]));
                    // Exact field origins preserve unrelated scalar writes;
                    // closing the parent still invalidates every nested view.
                    state.roots[leaf].text_origin_only = false;
                }
            }
            state.roots[root].handle = Some(Box::new(ForeignHandle {
                closer,
                loan,
                borrowed: false,
                status: HandleStatus::MaybeNull,
            }));
            Value::ForeignHandle(root)
        } else {
            unknown(&signature.ret).expect("supported C result value")
        };
        let result = if signature.ensures.is_empty() {
            fallback
        } else {
            let mut after = bind_arguments(state);
            after.old_parameters = old_parameters;
            let slot = after.locals.len();
            after.locals.push(None);
            after.bind(slot, span, Contents::Live(fallback));
            for guarantee in &signature.ensures {
                let Value::Bool(known) = self.eval_proof(&mut after, guarantee)? else {
                    unreachable!()
                };
                if known == Some(false) || !self.assume(&mut after, guarantee, true) {
                    self.fail(state, "HUE-F008", guarantee.span, "Trusted foreign postcondition contradicts the known domain", true,
                        "no successful return can satisfy this condition for these arguments".into(),
                        "a consistent, well-defined C return contract", "Trust describes what C guarantees at a successful return.",
                        "Correct the declared postcondition or handle the excluded inputs before the call.", vec![]);
                    return Err(());
                }
            }
            let result_root = after.locals[slot].unwrap();
            let Contents::Live(value) = &after.roots[result_root].contents else {
                unreachable!()
            };
            let (mut value, bounds) = rehome_call_value(state, &after, value.clone(), span);
            state.add_bounds(bounds);
            if let Some(term) =
                result_term(state, &signature.ensures, &values, ResultOrigin::DeclaredC)
            {
                remember_result_term(state, term, &mut value, span);
            }
            value
        };
        self.report.assumes_foreign_contracts = true;
        if !self.report.trusted_c.contains(&span) {
            self.report.trusted_c.push(span);
        }
        Ok(result)
    }

    fn verify_c_handle_use(
        &mut self,
        state: &State,
        value: &Value,
        closer: usize,
        span: Span,
        origin: Span,
    ) -> Option<usize> {
        let mut related = vec![Related {
            span: origin,
            message: "C handle protocol declared here".into(),
        }];
        let (known, definite, help) = if let Value::ForeignHandle(root) = value {
            let storage = &state.roots[*root];
            related.push(Related {
                span: storage.created,
                message: "Handle acquired here".into(),
            });
            let handle = storage.handle.as_ref().unwrap();
            if handle.closer != closer {
                related.push(Related {
                    span: self.signatures[handle.closer].declaration,
                    message: "This handle belongs to this closing function".into(),
                });
                (
                    "the handle belongs to a different closing function",
                    true,
                    "Pass a handle acquired for this exact C protocol.",
                )
            } else {
                match handle.status {
                    HandleStatus::Live => return Some(*root),
                    HandleStatus::MaybeNull => (
                        "the factory can return null",
                        false,
                        "Guard with `if !handle.is_null() { ... }` and handle allocation failure separately.",
                    ),
                    HandleStatus::Null => (
                        "the handle is null on this path",
                        true,
                        "Handle the failed acquisition without using or releasing it.",
                    ),
                    HandleStatus::Released(at) => {
                        related.push(Related {
                            span: at,
                            message: "Handle released here; all copies share its lifetime".into(),
                        });
                        (
                            "the handle was already released",
                            true,
                            "Move this operation before the release, or acquire a new handle.",
                        )
                    }
                }
            }
        } else {
            (
                "there is no tracked C handle identity for this address",
                false,
                "Use a handle created by the matching trusted C factory in this function.",
            )
        };
        self.fail(
            state,
            "HUE-F014",
            span,
            "Operation needs a live C handle",
            definite,
            known.into(),
            "a non-null handle from the matching factory that has not been released",
            "Copying a handle does not create another resource or extend its lifetime.",
            help,
            related,
        );
        None
    }

    fn havoc_writable_argument(
        &mut self,
        state: &mut State,
        place: &Place,
        ty: &Type,
        span: Span,
    ) -> Checked<()> {
        state.forget_instances(place);
        let replacement = if let Type::Slice(element) = ty {
            match peek_place(state, place) {
                Some(Value::Array(items)) => {
                    let unknown_element =
                        unknown(element).expect("checked writable slice element type");
                    if let Some(window) = &place.window {
                        let start = state.narrowed(&window.start);
                        let len = state.narrowed(&window.len);
                        if len.max == 0 {
                            return Ok(());
                        }
                        let first = start.min.min(items.len() as i128) as usize;
                        let end = (start.max + len.max).min(items.len() as i128) as usize;
                        let mut changed = items.clone();
                        changed[first..end].fill(unknown_element);
                        Value::Array(changed)
                    } else {
                        Value::Array(vec![unknown_element; items.len()])
                    }
                }
                Some(Value::AbstractArray(length)) => Value::AbstractArray(length.clone()),
                _ => {
                    self.unsupported(
                        state,
                        span,
                        "Writable slice calls need a tracked backing and length.",
                    );
                    return Err(());
                }
            }
        } else {
            let mut value = unknown(ty).expect("checked writable argument type");
            state.track_number(span, &mut value);
            value
        };
        let Contents::Live(value) = &mut state.roots[place.root].contents else {
            unreachable!("call boundary checked that backing is live");
        };
        // This boundary passes only Copy data. Replacing its abstract contents
        // cannot destroy any allocation or change the identity of the place.
        if !write_projected(value, &place.selectors, ty, replacement, &mut Vec::new()) {
            self.unsupported(
                state,
                span,
                "The callee's write cannot be modeled for this storage projection.",
            );
            return Err(());
        }
        state.roots[place.root].last_write = Some(span);
        state.roots[place.root].stable_reads = false;
        // forget_instances already invalidated tracked cells, except for
        // metadata writes disjoint from a record's inline data field.
        if !state.roots[place.root].track_elements {
            state.reads.retain(|read| read.array != place.root);
        }
        Ok(())
    }

    fn refine_call_result(
        &mut self,
        caller: &mut State,
        call: &mut State,
        signature: &Signature,
        ensures: &[Expr],
        fallback: Value,
        span: Span,
        facts: CallFacts,
    ) -> Value {
        let slot = call.locals.len();
        call.locals.push(None);
        let mut result = fallback.clone();
        track_result_fields(call, span, &mut result);
        call.bind(slot, span, Contents::Live(result));
        let result_root = call.locals[slot].unwrap();
        let apply = |checker: &mut Self, call: &mut State| {
            ensures
                .iter()
                .all(|condition| checker.assume(call, condition, true))
        };
        if !apply(self, call) {
            // An impossible successful return does not normalize into a value.
            // Keep checking conservatively without importing any of its facts.
            return fallback;
        }
        if matches!(facts, CallFacts::AfterWrite) {
            // Keep relations over caller storage and scalar arguments.
            // Proof-local bindings and the temporary result get their own IDs.
            let visible_roots = caller.roots.len();
            caller.ranges.clone_from(&call.ranges);
            caller
                .ranges
                .retain(|(symbol, _)| symbol_is_visible(symbol, visible_roots));
            caller.upper_bounds.clone_from(&call.upper_bounds);
            caller.upper_bounds.retain(|relation| {
                symbol_is_visible(&relation.left, visible_roots)
                    && symbol_is_visible(&relation.right, visible_roots)
            });
        }
        let Contents::Live(result) = &call.roots[result_root].contents else {
            unreachable!();
        };
        if matches!(result, Value::Maybe(_))
            && let Type::Option(inner) = &signature.ret
            && let Some(mut payload) = unknown(inner)
        {
            // A writable call may relate entry and exit values only on one
            // outcome. Retain immutable identities visible before rehoming
            // the payload, never a place to be read again at the branch.
            let visible = caller.roots.len();
            let delta = |branch: &State| {
                branch
                    .upper_bounds
                    .iter()
                    .filter(|edge| {
                        symbol_is_visible(&edge.left, visible)
                            && symbol_is_visible(&edge.right, visible)
                            && !caller.upper_bounds.contains(edge)
                    })
                    .take(32)
                    .cloned()
                    .collect::<Vec<_>>()
            };
            let after_write = matches!(facts, CallFacts::AfterWrite);
            let absent_bounds = if after_write {
                let mut absent = call.clone();
                absent.roots[result_root].contents = Contents::Live(Value::None);
                if apply(self, &mut absent) {
                    delta(&absent)
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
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
            let present_bounds = if after_write { delta(call) } else { Vec::new() };
            let (value, mut bounds) = rehome_call_value(caller, call, *payload.clone(), span);
            bounds.extend(present_bounds);
            return Value::Maybe(Some(Box::new(PresentPayload {
                value,
                bounds,
                absent_bounds,
                present_key: match facts {
                    CallFacts::Result(Some(ResultTerm {
                        key,
                        relation: ResultTermKind::Exact,
                    })) if signature.params.iter().all(|p| !p.mutable) => Some(Box::new(key)),
                    _ => None,
                },
                outcome_token: None,
            })));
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
        let (mut result, bounds) = rehome_call_value(caller, call, result, span);
        caller.add_bounds(bounds);
        if let CallFacts::Result(Some(term)) = facts {
            match &mut result {
                Value::Some(inner) if signature.params.iter().all(|p| !p.mutable) => {
                    if matches!(term.relation, ResultTermKind::Exact) {
                        remember_present_term(caller, term.key, inner, span);
                    }
                }
                _ => remember_result_term(caller, term, &mut result, span),
            }
        }
        result
    }

    fn return_value(&mut self, state: &mut State, function: &Function, expr: &Expr, value: Value) {
        if let Some(paths) = &mut self.write_paths {
            paths.record_return(state, &value);
        }
        if self
            .check_record_transfer(state, &function.signature.ret, &value, expr.span)
            .is_err()
        {
            return;
        }
        if self.check_handle_local(state, &value, expr.span).is_err() {
            return;
        }
        let caller_slice = match (&function.signature.ret, &value) {
            (Type::Ptr { mutable, inner }, Value::Pointer(pointer))
                if matches!(inner.as_ref(), Type::Slice(element) if unknown(element).is_some())
                    && pointer.mutable == *mutable && pointer.instance.is_none() =>
            {
                // A shared direct heap field has a synthetic root in the callee.
                // Its unique caller-owned origin identifies the exact field. Only
                // a proved zero-based prefix may escape through this rule; the
                // actual returned descriptor supplies its unknown runtime length.
                let backing = &state.roots[pointer.place.root];
                let owning_prefix = (|| {
                    if *mutable { return None; }
                    let origins = backing.text_backing.as_deref()?;
                    let [origin] = origins else { return None; };
                    if !backing.text_origin_only || !backing.stable_reads
                        || backing.last_write.is_some() || !pointer.place.selectors.is_empty()
                        || origin.window.is_some() || !origin.selectors.is_empty()
                        || function.signature.params.len() != 1 { return None; }
                    let parent = &state.roots[origin.root];
                    let parameter = parent.entry_parameter?.get() - 1;
                    if !parent.stable_reads || parent.last_write.is_some() { return None; }
                    let Type::Ptr { mutable: false, inner: parent_ty } = &function.signature.params.get(parameter)?.ty else { return None; };
                    let Type::Record(record) = parent_ty.as_ref() else { return None; };
                    let Contents::Live(Value::Record(fields)) = &parent.contents else { return None; };
                    let index = fields.iter().position(|f| matches!(f, Value::Owned(root) if *root == pointer.place.root))?;
                    let Type::HeapArray(item) = &record.fields.get(index)?.ty else { return None; };
                    let Type::Slice(element) = inner.as_ref() else { return None; };
                    if item != element || !item.is_copy() { return None; }
                    if let Some(window) = &pointer.place.window
                        && state.narrowed(&window.start).singleton() != Some(0) { return None; }
                    Some(crate::ir::SliceReturn { parameter, field: Some(index),
                        window: Some((crate::ir::SliceMeasure::Constant(0), crate::ir::SliceMeasure::ActualPrefix)) })
                })();
                if owning_prefix.is_some() { owning_prefix } else {
                let parameter = state.roots[pointer.place.root].entry_parameter
                    .map(|id| id.get() - 1);
                parameter.and_then(|parameter| {
                    let root = &state.roots[pointer.place.root];
                    let parameter_type = &function.signature.params.get(parameter)?.ty;
                    let field = match pointer.place.selectors.as_slice() {
                        [] if !*mutable && parameter_type == &function.signature.ret => None,
                        [selector] if selector.tag.is_none()
                            && function.signature.params.len() == 1
                            && (root.stable_reads || *mutable) && root.last_write.is_none() => {
                            let Type::Ptr { mutable: parameter_mutable, inner: record } = parameter_type else { return None; };
                            if *parameter_mutable != *mutable { return None; }
                            let Type::Record(record) = record.as_ref() else { return None; };
                            let index = selector.exact()?;
                            let Type::Inline(item, _) = &record.fields.get(index)?.ty else { return None; };
                            let Type::Slice(element) = inner.as_ref() else { return None; };
                            if item != element { return None; }
                            Some(index)
                        }
                        _ => return None,
                    };
                    // Never export a callee-local symbol. A singleton or a
                    // nonnegative immutable scalar entry argument is expressible
                    // relative to the caller. Arithmetic and local snapshots
                    // require a richer summary and remain rejected.
                    let measure = |number: &Number| -> Option<crate::ir::SliceMeasure> {
                        use crate::ir::SliceMeasure;
                        let number = state.narrowed(number);
                        if let Some(n) = number.singleton() {
                            return Some(SliceMeasure::Constant(u64::try_from(n).ok()?));
                        }
                        match &number.symbol {
                            Some(Symbol::Parameter(index))
                                if number.min >= 0 && number.max <= u64::MAX as i128
                                    && matches!(function.signature.params.get(*index)?.ty, Type::Int(_)) =>
                                Some(SliceMeasure::Argument(*index)),
                            Some(symbol) if field.is_some() && number.min >= 0
                                && number.max <= u64::MAX as i128 => {
                                let Contents::Live(Value::Record(fields)) = &root.contents else { return None; };
                                let (index, _) = fields.iter().enumerate().find(|(_, value)| {
                                    matches!(value, Value::Int(n) if n.symbol.as_ref() == Some(symbol))
                                })?;
                                Some(SliceMeasure::RecordField(parameter, index))
                            }
                            _ => None,
                        }
                    };
                    let window = match &pointer.place.window {
                        None if field.is_none() => None,
                        Some(w) => {
                            let start=measure(&w.start)?;
                            let length=measure(&w.len).or_else(|| {
                                (field.is_some() && start==crate::ir::SliceMeasure::Constant(0))
                                    .then_some(crate::ir::SliceMeasure::ActualPrefix)
                            })?;
                            Some((start,length))
                        }
                        _ => return None,
                    };
                    Some(crate::ir::SliceReturn { parameter, field, window })
                })
                }
            }
            _ => None,
        };
        if let Some(summary) = caller_slice {
            let Value::Pointer(pointer) = &value else { unreachable!() };
            if self.live_storage(state, &pointer.place, expr.span, Some(pointer.created)).is_err() {
                return;
            }
            let summary=if let Some(old)=self.report.slice_return && old!=summary {
                // A branch may choose a different proved prefix length of the
                // same direct field. Keep its backing and offset exact, and
                // carry only the actual runtime descriptor's bounded length.
                use crate::ir::{SliceMeasure,SliceReturn};
                if old.parameter==summary.parameter && old.field==summary.field && summary.field.is_some()
                    && matches!(old.window,Some((SliceMeasure::Constant(0),_)))
                    && matches!(summary.window,Some((SliceMeasure::Constant(0),_))) {
                    SliceReturn{window:Some((SliceMeasure::Constant(0),SliceMeasure::ActualPrefix)),..summary}
                }else{
                    self.unsupported(state, expr.span, "A slice return must preserve the same caller argument and exact window on every return path.");
                    return;
                }
            }else{summary};
            self.report.slice_return = Some(summary);
        } else if text::is_text(&function.signature.ret) {
            if self.record_text_result(state, &value, expr.span).is_err() {
                return;
            }
        } else if let Some(pointer) = first_pointer(&value) {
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
                if matches!(&function.signature.ret, Type::Ptr { inner, .. } if matches!(**inner, Type::Slice(_))) {
                    "Keep the backing buffer in the caller. Pass a slice into the function and return a count. Check the count against the buffer length before slicing in the caller."
                } else {
                    "Return the pointed-to Copy value or take a read-only pointer scoped to the call."
                },
                related,
            );
            return;
        }
        if function.signature.ret.contains_trait_handle()
            && !matches!(function.signature.ret, Type::TraitInline(_))
        {
            self.unsupported(state, expr.span, "A trait value cannot escape through a return. Return a concrete value or owner instead.");
            return;
        }
        let mut transferred = Vec::new();
        if can_transfer_owner(&function.signature.ret) {
            if !owned_roots(state, &value, &mut transferred) {
                self.fail(
                    state, "HUE-M008", expr.span, "Returned owner needs unique live storage", true,
                    "the returned ownership tree contains invalid or repeated storage".into(),
                    "live initialized storage for each returned owner",
                    "The caller needs a valid release obligation for every owner it receives.",
                    "Return a live owner after the last destructive operation, or return a Copy value.", vec![],
                );
                return;
            }
        } else if caller_slice.is_none() && !text::is_text(&function.signature.ret)
            && unknown(&function.signature.ret).is_none()
        {
            self.unsupported(
                state,
                expr.span,
                "Return type carries unsupported ownership or embedded pointer provenance.",
            );
            return;
        }
        for (id, storage) in state.roots.iter().enumerate() {
            if let Some(handle) = &storage.handle {
                let definite = handle.status == HandleStatus::Live;
                if !handle.borrowed && (definite || handle.status == HandleStatus::MaybeNull) {
                    self.fail(state, "HUE-F015", expr.span, "Return can leave a C handle live", definite,
                        if definite { "the handle is non-null and still live" } else { "the factory may have returned a live handle" }.into(),
                        "release every acquired non-null handle before returning",
                        "Opaque C handles have no implicit Hue destructor.",
                        "On every non-null branch call the declared closing function before any return, including early returns.",
                        vec![Related { span: storage.created, message: "Handle acquired here".into() }]);
                    return;
                }
            }
            if (storage.shared.is_some()
                || storage.heap && matches!(storage.contents, Contents::Live(_)))
                && !transferred.contains(&id)
            {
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
        // Record one lattice observation on every successful return from an
        // owner-bearing parent enum, including a body with written ensures.
        // Unknown/mixed observations are never skipped (or resurrected).
        let owner_enum = function.signature.ret.needs_drop()
            && matches!(&function.signature.ret,Type::Record(r) if r.enum_payloads.is_some());
        if owner_enum {
            let tag_field=(|| {
                if !transferred.is_empty() || function.trait_contract.is_some()
                    || function.callees.contains(&function.id) {return None;}
                let Type::Record(record)=&function.signature.ret else{return None;};
                let Value::Record(values)=&value else{return None;};
                if values.len()!=record.fields.len() {return None;}
                let Some(Value::Int(tag))=values.first() else{return None;};
                let tag=usize::try_from(state.narrowed(tag).singleton()?).ok()?;
                let field=record.enum_payloads.as_ref()?.get(tag).copied().flatten()?;
                if !valid_owner_enum_tag(&function.signature,tag,field)
                    || matches!(&values[field],Value::Unit)
                        && record.fields[field].ty!=Type::Unit
                    || values.iter().enumerate().any(|(i,v)|i!=0 && i!=field && !matches!(v,Value::Unit))
                {return None;}
                Some((tag,field))
            })();
            let fact=ReturnFacts::OwnerEnum { tag_field };
            self.report.return_facts=Some(self.report.return_facts.map_or(fact,|old|old.join(fact)));
        }
        if function.signature.ensures.is_empty() {
            if owner_enum {return;}
            let facts = match &value {
                Value::Int(_) | Value::Bool(_) => ReturnFacts::Scalar(state.scalar_facts(&value)),
                Value::Owned(root) if matches!(&function.signature.ret, Type::Owner(inner) if matches!(inner.as_ref(), Type::Int(_) | Type::Bool)) =>
                {
                    let Contents::Live(contents) = &state.roots[*root].contents else {
                        unreachable!()
                    };
                    ReturnFacts::Owned(state.scalar_facts(contents))
                }
                Value::None => ReturnFacts::Option {
                    may_be_absent: true,
                    present: None,
                },
                Value::Some(value) => ReturnFacts::Option {
                    may_be_absent: false,
                    present: Some(state.scalar_facts(value)),
                },
                Value::Maybe(payload) => ReturnFacts::Option {
                    may_be_absent: true,
                    present: Some(payload.as_ref().map_or(ScalarFacts::Unknown, |payload| {
                        state.scalar_facts(&payload.value)
                    })),
                },
                _ => return,
            };
            self.report.return_facts = Some(
                self.report
                    .return_facts
                    .map_or(facts, |old| old.join(facts)),
            );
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

    fn check_handle_local(&mut self, state: &State, value: &Value, span: Span) -> Checked<()> {
        if let Some(root) = native_loan_root(state, value) {
            self.fail(state, "HUE-F024", span, "Scoped native loan cannot escape its local borrow", false,
                "the value contains an address into a scoped native loan".into(),
                "a local reference used before EndLoan",
                "The lender only promises validity until the matching close call.",
                "Keep the reference in a local let binding; return only ordinary values from the closure.",
                vec![Related { span: state.roots[root].created, message: "Loan acquired here".into() }]);
            return Err(());
        }
        let Value::ForeignHandle(root) = *value else {
            return Ok(());
        };
        self.fail(
            state, "HUE-F015", span, "Opaque C handle must stay in a local binding", false,
            "only the acquiring function has this handle's lifetime token".into(),
            "a tracked acquire/use/release scope with direct local handles",
            "Hue does not transfer C handle responsibility through ordinary calls, addresses, or aggregates.",
            "Bind or copy the handle with let, use the declared C interface, and release it before returning.",
            vec![Related { span: state.roots[root].created, message: "Handle acquired here".into() }],
        );
        Err(())
    }
}

// A by-value ordinary Hue record can contain only initialized plain data.
// This is not a C ABI predicate and does not establish a reference, owner,
// invariant or effect proof. Phantom type arguments are not runtime fields.
fn loan_closed_hue_value(ty: &Type) -> bool {
    fn plain(ty: &Type) -> bool {
        match ty {
            Type::Unit | Type::Bool | Type::Char => true,
            Type::Int(_) | Type::CFloat(_) => true,
            Type::Inline(element, count) => *count != 0 && plain(element),
            Type::Record(record) => record.invariants.is_empty()
                && record.prefix.is_none() && record.enum_payloads.is_none()
                && record.enum_variant.is_none() && !record.unit_enum
                && !record.scheduled_task && !record.fields.is_empty()
                && record.fields.iter().all(|field| plain(&field.ty)),
            _ => false,
        }
    }
    matches!(ty, Type::Record(_)) && plain(ty) && ty.is_copy() && !ty.needs_drop()
        && crate::layout::value(ty).is_some_and(|layout| layout.size > 0)
}

// The generic proof domain admits Copy arguments with no provenance or
// destruction obligation. Here also reject unresolved nominal arguments
// (including those only in phantom positions) and keep this first slice
// to scalar/inline/plain-record markers.
fn loan_concrete_marker(ty: &Type) -> bool {
    fn closed(ty: &Type) -> bool {
        match ty {
            Type::Unit | Type::Bool | Type::Char | Type::Int(_) | Type::CFloat(_) => true,
            Type::Inline(element, count) => *count != 0 && closed(element),
            Type::Record(record) => record.invariants.is_empty()
                && record.prefix.is_none() && record.enum_payloads.is_none()
                && record.enum_variant.is_none() && !record.unit_enum
                && !record.scheduled_task
                && record.type_args.iter().all(closed)
                && record.fields.iter().all(|field| closed(&field.ty)),
            _ => false,
        }
    }
    crate::generics::supported_argument(ty) && !ty.needs_drop() && closed(ty)
}

fn loan_phantom_interface(template: &Signature, instantiated: &Signature, types: &[Type]) -> bool {
    // Both signatures are derived from the same statically selected callee.
    // Do not admit a generic T argument/return merely because its particular
    // substitution later happens to be Copy. Verify every original runtime
    // field and its native layout. Only nominal phantom arguments may differ.
    fn same_runtime_value(before: &Type, after: &Type) -> bool {
        match (before, after) {
            (Type::Record(a), Type::Record(b)) => {
                a.module == b.module && a.name == b.name && a.fields.len() == b.fields.len()
                    && a.native_layout().is_some() && a.native_layout() == b.native_layout()
                    && a.fields.iter().zip(&b.fields).all(|(x,y)|
                        x.name == y.name && same_runtime_value(&x.ty, &y.ty))
            }
            (Type::Inline(a,n), Type::Inline(b,m)) => n == m && *n != 0 && same_runtime_value(a,b),
            (Type::Unit | Type::Bool | Type::Char | Type::Int(_) | Type::CFloat(_), _) => before == after,
            _ => false,
        }
    }
    // Count only parameters occurring in nominal arguments of closed
    // runtime records. Require all generic parameters to be phantom in the
    // selected interface, not an unrelated explicit generic argument.
    fn marker_params(ty: &Type, used: &mut [bool]) {
        match ty {
            Type::TypeParam(id) => if let Some(slot) = used.get_mut(*id) { *slot = true; },
            Type::Record(record) => {
                for arg in &record.type_args { marker_params(arg, used); }
                for field in &record.fields { marker_params(&field.ty, used); }
            }
            Type::Inline(inner, _) => marker_params(inner, used),
            _ => {}
        }
    }
    let mut used = vec![false; template.type_params];
    for parameter in &template.params { marker_params(&parameter.ty, &mut used); }
    marker_params(&template.ret, &mut used);
    let closed = |ty: &Type| matches!(ty, Type::Unit | Type::Bool | Type::Char) || crate::ffi::c_scalar(ty)
        || loan_closed_hue_value(ty);
    let same = |before: &Type, after: &Type| closed(before) && closed(after)
        && same_runtime_value(before, after)
        && crate::layout::value(before).is_some()
        && crate::layout::value(before) == crate::layout::value(after);
    template.type_params == types.len() && !types.is_empty() && used.iter().all(|seen| *seen)
        && types.iter().all(loan_concrete_marker)
        && template.params.len() == instantiated.params.len()
        && same(&template.ret, &instantiated.ret)
        && template.params.iter().zip(&instantiated.params).all(|(a,b)| same(&a.ty,&b.ty))
        && template.call_permissions.as_ref().is_some_and(|p| p.reads.is_empty() && !p.deallocates)
        && template.call_write_footprint.as_ref().is_some_and(|w| w.is_empty())
}

fn loan_local_helper(signature: &Signature, hue_values: bool) -> bool {
    let closed = |ty: &Type| matches!(ty, Type::Unit | Type::Bool | Type::Char) || crate::ffi::c_lent_object(ty);
    let by_value = |ty: &Type| closed(ty) || (hue_values && loan_closed_hue_value(ty));
    // dispatch_ready is published from the completed independently verified
    // summary, not the signature shape; preserve exact footprints and all
    // ordinary argument/return/loan checks at the call site.
    signature.dispatch_ready && by_value(&signature.ret)
        && signature.params.iter().all(|p| match &p.ty {
            Type::Ptr { inner, .. } => closed(inner),
            ty => by_value(ty),
        })
        && signature.call_permissions.as_ref().is_some_and(|p| !p.reads.unknown && !p.deallocates)
        && signature.call_write_footprint.as_ref().is_some_and(|w| !w.unknown)
}

fn native_loan_root(state: &State, value: &Value) -> Option<usize> {
    // A view of an owned leaf is still tied to the native loan's complete
    // graph. Backing links are already tracked for textual view lifetimes.
    fn loan(state: &State, root: usize, depth: usize) -> Option<usize> {
        let storage = state.roots.get(root)?;
        if storage.handle.as_deref().is_some_and(|h| h.loan) { return Some(root); }
        if depth >= state.roots.len() { return None; }
        storage.text_backing.as_ref()?.iter().find_map(|p| loan(state,p.root,depth+1))
    }
    let loan = |root| loan(state, root, 0);
    match value {
        Value::ForeignHandle(root) | Value::Owned(root) => loan(*root),
        Value::Pointer(pointer) | Value::RawPointer(Some(pointer)) => loan(pointer.place.root),
        Value::TraitRef(origins) => origins.pointers().iter().find_map(|p| loan(p.place.root)),
        Value::Some(value) => native_loan_root(state, value),
        Value::Maybe(Some(payload)) => native_loan_root(state, &payload.value),
        Value::Record(items) | Value::Array(items) => items.iter().find_map(|item| native_loan_root(state, item)),
        _ => None,
    }
}

fn contains_owner(value: &Value) -> bool {
    match value {
        Value::Owned(_) | Value::Shared(_) | Value::Watch(_) => true,
        Value::Some(value) => contains_owner(value),
        Value::Maybe(Some(payload)) => contains_owner(&payload.value),
        Value::Record(values) | Value::Array(values) => values.iter().any(contains_owner),
        _ => false,
    }
}
fn first_pointer(value: &Value) -> Option<&Pointer> {
    match value {
        Value::Pointer(pointer) => Some(pointer),
        Value::TraitRef(origins) => origins.pointers().first(),
        Value::Some(value) => first_pointer(value),
        Value::Maybe(Some(payload)) => first_pointer(&payload.value),
        Value::Record(values) | Value::Array(values) => values.iter().find_map(first_pointer),
        _ => None,
    }
}

fn c_pointer(value: &Value) -> Option<&Pointer> {
    match value {
        Value::Pointer(pointer) | Value::RawPointer(Some(pointer)) => Some(pointer),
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
    if !place.variant_is_live(state) { return None; }
    let Contents::Live(value_ref) = &state.roots[place.root].contents else {
        return None;
    };
    let mut value = value_ref;
    for selector in &place.selectors {
        if selector.tag == Some(OPTION_PAYLOAD_TAG) && let Value::Some(payload) = value {
            value = payload;
            continue;
        }
        let (Some(index), Value::Array(items) | Value::Record(items)) = (selector.exact(), value)
        else {
            return None;
        };
        value = items.get(index)?;
    }
    Some(value)
}

fn peek_place_mut<'a>(state: &'a mut State, place: &Place) -> Option<&'a mut Value> {
    if place.variant_guard().is_some() { return None; }
    let Contents::Live(value) = &mut state.roots[place.root].contents else {
        return None;
    };
    let mut value = value;
    for selector in &place.selectors {
        let (Some(index), Value::Array(items) | Value::Record(items)) = (selector.exact(), value)
        else {
            return None;
        };
        value = items.get_mut(index)?;
    }
    Some(value)
}

fn symbol_is_visible(symbol: &Symbol, roots: usize) -> bool {
    match symbol {
        Symbol::Parameter(_) => true,
        Symbol::Length(root) | Symbol::Snapshot(root) => *root < roots,
    }
}

/// Recognize a direct result relation over argument *values*. Never reload the
/// argument's storage or export a symbol allocated in the callee's proof.
fn result_term(
    state: &State,
    ensures: &[Expr],
    arguments: &[Value],
    origin: ResultOrigin,
) -> Option<ResultTerm> {
    let pure = matches!(origin, ResultOrigin::PureHue);
    if !arguments.iter().all(|arg| matches!(arg, Value::Int(_))
        || pure && matches!(arg, Value::Pointer(p) if !p.mutable && p.place.array_len(state).is_some())) {
        return None;
    }
    let argument = |expr: &Expr| match &expr.kind {
        ExprKind::Local(id) => {
            let Value::Int(value) = arguments.get(*id)? else {
                return None;
            };
            ArithmeticOperand::known(value)
        }
        // Use the caller's live view extent, including a subslice's own
        // window. No element values or memory permissions cross this path.
        ExprKind::Len(base) if pure => {
            let ExprKind::Local(id) = base.kind else {
                return None;
            };
            let Value::Pointer(pointer) = arguments.get(id)? else {
                return None;
            };
            ArithmeticOperand::known(&pointer.place.array_len(state)?)
        }
        _ => None,
    };
    let candidate = |ens: &Expr| {
        // Only absence of this exact result can guard a payload
        // equation. An unrelated disjunct cannot certify the value.
        let (ens, payload) = match &ens.kind {
            ExprKind::Binary(BinOp::Or, guard, clause) if pure && lookup::absent_result(guard) => {
                (clause.as_ref(), true)
            }
            _ => (ens, false),
        };
        let ExprKind::Binary(op, lhs, rhs) = &ens.kind else {
            return None;
        };
        if !matches!(op, BinOp::Eq | BinOp::Le | BinOp::Ge) {
            return None;
        }
        if payload && *op != BinOp::Eq {
            return None;
        }
        let result = |expr: &Expr| {
            if payload {
                lookup::returned_row(expr)
            } else {
                matches!(expr.kind, ExprKind::Local(usize::MAX))
            }
        };
        let (expression, relation) = if result(lhs) {
            (
                rhs,
                match op {
                    BinOp::Eq => ResultTermKind::Exact,
                    BinOp::Le => ResultTermKind::Upper,
                    BinOp::Ge => ResultTermKind::Lower,
                    _ => unreachable!(),
                },
            )
        } else if result(rhs) {
            (
                lhs,
                match op {
                    BinOp::Eq => ResultTermKind::Exact,
                    BinOp::Le => ResultTermKind::Lower,
                    BinOp::Ge => ResultTermKind::Upper,
                    _ => unreachable!(),
                },
            )
        } else {
            return None;
        };
        // Directional result facts are inferred from checked Hue bodies. C
        // declarations retain the old exact-equality import only.
        if !pure && !matches!(relation, ResultTermKind::Exact) {
            return None;
        }
        let (ExprKind::Binary(op @ (BinOp::Add | BinOp::Sub), left, right), Type::Int(ty)) =
            (&expression.kind, &expression.ty)
        else {
            return None;
        };
        let left = argument(left)?;
        let right = match right.kind {
            ExprKind::Int(offset) if offset > 0 => {
                ArithmeticOperand::Constant(i128::try_from(offset).ok()?)
            }
            // Only verified Hue bodies establish checked two-input arithmetic.
            _ if pure => argument(right)?,
            _ => return None,
        };
        let key = ArithmeticKey {
            op: *op,
            ty: *ty,
            left,
            right,
        };
        Some(ResultTerm { key, relation })
    };
    // An exact postcondition carries strictly more information than a
    // directional one. Do not let ensure ordering weaken an exact contract.
    let mut directional = None;
    for ens in ensures {
        let candidate = candidate(ens);
        if matches!(
            candidate,
            Some(ResultTerm {
                relation: ResultTermKind::Exact,
                ..
            })
        ) {
            return candidate;
        }
        if directional.is_none() {
            directional = candidate;
        }
    }
    directional
}

#[derive(Clone, Copy)]
enum ResultTermKind {
    Exact,
    Upper,
    Lower,
}

// Only the present path establishes that the checked offset fits.
// Invert its range on the original operand, including when the payload
// is a singleton. No expression is evaluated on the absent path.
fn remember_present_term(state: &mut State, key: ArithmeticKey, value: &mut Value, span: Span) {
    if let Value::Int(number) = value
        && let Some((base, offset)) = key.base_and_offset()
    {
        let result = state.narrowed(number);
        let (min, max) = key.ty.limits();
        let input = Number {
            min,
            max,
            symbol: Some(base.clone()),
        };
        if let (Some(lo), Some(hi)) = (
            result.min.checked_sub(offset),
            result.max.checked_sub(offset),
        ) {
            state.narrow(&input, lo, hi);
        }
    }
    remember_result_term(
        state,
        ResultTerm {
            key,
            relation: ResultTermKind::Exact,
        },
        value,
        span,
    );
}

/// Publish only after checking the requirements and successfully refining
/// the return. Keep the caller's evaluated values in their original order.
fn remember_result_term(state: &mut State, term: ResultTerm, value: &mut Value, span: Span) {
    if !matches!(value, Value::Int(n) if n.singleton().is_none()) {
        return;
    }
    let ResultTerm { key, relation } = term;
    state.track_number(span, value);
    let Value::Int(number) = value else {
        return;
    };
    let Some(result) = number.symbol.clone() else {
        return;
    };
    if !matches!(relation, ResultTermKind::Exact) {
        // A directional postcondition can transfer only the corresponding
        // order relation to a caller expression that has its own checked
        // identity. It never creates the reverse bound or an equality.
        if let Some(expression) = state.ensure_arithmetic_result(&key, span) {
            let (left, right) = match relation {
                ResultTermKind::Upper => (result.clone(), expression),
                ResultTermKind::Lower => (expression, result.clone()),
                ResultTermKind::Exact => unreachable!(),
            };
            state.add_bounds([Relation {
                left,
                right,
                strict: false,
            }]);
        }
        return;
    }
    // The caller may have proved a tighter bound than the callee required.
    // Recover it only from the verified equality on these evaluated inputs.
    let bounds = state.sum_bounds(&key);
    state.apply_sum_bounds(&key, number, &bounds, span);
    // Equality alone gives no strict ordering when the second input can
    // be zero or negative. Preserve the checked positive-offset shortcut.
    if let (ArithmeticOperand::Value(input), ArithmeticOperand::Constant(offset)) =
        (&key.left, &key.right)
        && *offset > 0
    {
        let (lo, hi) = if key.op == BinOp::Add {
            (input, &result)
        } else {
            (&result, input)
        };
        state.add_bounds([Relation {
            left: lo.clone(),
            right: hi.clone(),
            strict: true,
        }]);
    }
    if let Some(other) = state.arithmetic_result(&key) {
        if result != other {
            state.add_bounds([
                Relation {
                    left: other.clone(),
                    right: result.clone(),
                    strict: false,
                },
                Relation {
                    left: result.clone(),
                    right: other,
                    strict: false,
                },
            ]);
        }
    } else {
        state.record_new_term(key, number, span);
    }
}

fn rehome_call_value(
    caller: &mut State,
    call: &State,
    value: Value,
    span: Span,
) -> (Value, Vec<Relation>) {
    let visible_roots = caller.roots.len();
    let mut returned = Vec::new();
    let (value, mut bounds) = rehome_call_value_with_visible_roots(
        caller, call, value, span, visible_roots, &mut returned,
    );
    // A record may prove relations between two of its returned fields.
    // Both identities must occur in the returned value; a proof-local
    // temporary which is not returned must never escape this boundary.
    for relation in &call.upper_bounds {
        let left = returned.iter().find(|(old, _)| old == &relation.left);
        let right = returned.iter().find(|(old, _)| old == &relation.right);
        if let (Some((_, left)), Some((_, right))) = (left, right) {
            bounds.push(Relation {
                left: left.clone(),
                right: right.clone(),
                strict: relation.strict,
            });
        }
    }
    (value, bounds)
}

fn track_result_fields(state: &mut State, span: Span, value: &mut Value) {
    if let Value::Record(fields) = value {
        for field in fields {
            state.track_number(span, field);
            track_result_fields(state, span, field);
        }
    }
}

fn rehome_call_value_with_visible_roots(
    caller: &mut State,
    call: &State,
    value: Value,
    span: Span,
    visible_roots: usize,
    returned: &mut Vec<(Symbol, Symbol)>,
) -> (Value, Vec<Relation>) {
    let mut result = call.with_range(value);
    let mut bounds = Vec::new();
    match &mut result {
        Value::OpaqueCopy(Some(root)) if *root >= visible_roots => {
            result = Value::OpaqueCopy(None);
        }
        Value::Some(payload) => {
            let (inner, inner_bounds) = rehome_call_value_with_visible_roots(
                caller,
                call,
                *payload.clone(),
                span,
                visible_roots,
                returned,
            );
            **payload = inner;
            bounds = inner_bounds;
        }
        Value::Record(fields) => {
            for field in fields {
                let (value, field_bounds) = rehome_call_value_with_visible_roots(
                    caller,
                    call,
                    field.clone(),
                    span,
                    visible_roots,
                    returned,
                );
                *field = value;
                bounds.extend(field_bounds);
            }
        }
        Value::Int(number) if number.symbol.is_some() => {
            let local_symbol = number.symbol.take().unwrap();
            let related_to_any = call.upper_bounds.iter().any(|relation| {
                relation.left == local_symbol || relation.right == local_symbol
            });
            let mask = call.variant_facts.mask(&local_symbol);
            if related_to_any || mask.is_some() {
                let symbol = if let Some((_, symbol)) =
                    returned.iter().find(|(old, _)| old == &local_symbol)
                {
                    symbol.clone()
                } else {
                    let identity = caller.allocate(span, Contents::Live(Value::Unit));
                    let symbol = Symbol::Snapshot(identity);
                    returned.push((local_symbol.clone(), symbol.clone()));
                    symbol
                };
                if let Some(mask) = mask {
                    caller.variant_facts.set(&symbol, mask);
                }
                number.symbol = Some(symbol);
            }
            let related = call.upper_bounds.iter().filter(|relation| {
                (relation.left == local_symbol && symbol_is_visible(&relation.right, visible_roots))
                    || (relation.right == local_symbol
                        && symbol_is_visible(&relation.left, visible_roots))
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
        ExprKind::Static(definition) => state.statics.current(definition.id).and_then(|root| {
            if let Contents::Live(value) = &state.roots[root].contents {
                Some(value)
            } else {
                None
            }
        }),
        ExprKind::OldStatic(definition) => state.statics.old(definition.id),
        ExprKind::Old {
            parameter,
            deref,
            fields,
            element,
        } => ghost::peek_old(state, *parameter, *deref, fields, element.as_deref()),
        ExprKind::Local(id) => match &state.roots[local_root(state, *id)?].contents {
            Contents::Live(value) => Some(value),
            _ => None,
        },
        ExprKind::Inner(option) => match peek_value(state, option)? {
            Value::Some(value) => Some(value),
            _ => None,
        },
        ExprKind::Deref(base) => {
            // A checked shared reborrow changes permission, not the observed place.
            if let ExprKind::Borrow {
                place, raw: false, ..
            } = &base.kind
            {
                peek_value(state, place)
            } else {
                peek_pointee(state, peek_value(state, base)?)
            }
        }
        ExprKind::Field(base, field) => {
            let Value::Record(values) = peek_value(state, base)? else {
                return None;
            };
            if *field != 0
                && let Type::Record(record) = &base.ty
                && let Some(variants) = &record.enum_payloads
            {
                let Value::Int(discriminant) = &values[0] else {
                    return None;
                };
                let tag = usize::try_from(state.narrowed(discriminant).singleton()?).ok()?;
                if variants.get(tag)? != &Some(*field) {
                    return None;
                }
            }
            values.get(*field)
        }
        ExprKind::Simd(crate::ir::SimdOp::LaneExtract, args) => {
            let [base, index] = args.as_slice() else {
                return None;
            };
            let lane = usize::try_from(peek_number(state, index)?.singleton()?).ok()?;
            let Value::Array(items) = peek_value(state, base)? else {
                return None;
            };
            items.get(lane)
        }
        ExprKind::Index(base, index) => {
            // A direct checked element can be a symbolic row of an
            // initialized prefix. Reuse its current sample for predicates.
            if let Some(value) = element_copies::peek(state, expr) {
                return Some(value);
            }
            let mut index = peek_number(state, index)?;
            let (Value::Array(items), window) = peek_array_backing(state, base)? else {
                return None;
            };
            if let Some(window) = window {
                if index.min < 0 || !state.strictly_less(&index, state.narrowed(&window.len)) {
                    return None;
                }
                index = add_offsets(state.narrowed(&window.start), &index);
            }
            items.get(usize::try_from(index.singleton()?).ok()?)
        }
        _ => None,
    }
}

fn peek_pointee<'a>(state: &'a State, value: &'a Value) -> Option<&'a Value> {
    match value {
        Value::Pointer(pointer) | Value::RawPointer(Some(pointer)) => {
            peek_place(state, &pointer.place)
        }
        Value::Owned(root) => match &state.roots[*root].contents {
            Contents::Live(value) => Some(value),
            _ => None,
        },
        _ => None,
    }
}

fn peek_array_backing<'a>(
    state: &'a State,
    base: &Expr,
) -> Option<(&'a Value, Option<&'a SliceWindow>)> {
    let mut value = peek_value(state, base)?;
    let window = if let Value::Pointer(pointer) = value {
        value = peek_pointee(state, value)?;
        pointer.place.window.as_deref()
    } else {
        None
    };
    if matches!(value, Value::Owned(_)) {
        value = peek_pointee(state, value)?;
    }
    Some((value, window))
}

fn peek_value_mut<'a>(state: &'a mut State, expr: &Expr) -> Option<&'a mut Value> {
    match &expr.kind {
        ExprKind::Static(definition) => {
            match &mut state.roots[state.statics.current(definition.id)?].contents {
                Contents::Live(value) => Some(value),
                _ => None,
            }
        }
        ExprKind::Local(id) => {
            let root = local_root(state, *id)?;
            match &mut state.roots[root].contents {
                Contents::Live(value) => Some(value),
                _ => None,
            }
        }
        ExprKind::Simd(crate::ir::SimdOp::LaneExtract, args) => {
            let [base, index] = args.as_slice() else {
                return None;
            };
            let lane = usize::try_from(peek_number(state, index)?.singleton()?).ok()?;
            let Value::Array(items) = peek_value_mut(state, base)? else {
                return None;
            };
            items.get_mut(lane)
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
        ExprKind::Static(definition) => state.statics.current(definition.id),
        ExprKind::Local(id) => local_root(state, *id),
        ExprKind::Field(value, _) | ExprKind::Inner(value) | ExprKind::Len(value) => {
            observed_root(state, value)
        }
        ExprKind::Deref(pointer) => match peek_value(state, pointer)? {
            Value::Pointer(pointer) | Value::RawPointer(Some(pointer)) => Some(pointer.place.root),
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
    match &expr.kind {
        ExprKind::Neg(inner) => return write_history(state, inner, message),
        ExprKind::Binary(_, left, right) => {
            return write_history(state, left, message)
                .or_else(|| write_history(state, right, message));
        }
        _ => {}
    }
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

fn describe_call_requirement(
    signature: &Signature,
    state: &State,
    requirement: &Expr,
) -> (String, String, Vec<Related>) {
    if let Some((known, related)) =
        memory_predicates::describe(state, requirement, &signature.params)
    {
        return (
            known,
            expression_name(requirement, &signature.params),
            related,
        );
    }
    let mut facts = format!("call to {}", signature.name);
    let generic = "prove the callee's requires clause using the supplied arguments";
    let display_fit = matches!(requirement.kind, ExprKind::ArithmeticFits(..));
    let (op, left, right) = match &requirement.kind {
        ExprKind::Binary(op, left, right) | ExprKind::ArithmeticFits(op, left, right) => {
            (op, left, right)
        }
        _ => return (facts, generic.into(), Vec::new()),
    };
    let relation = match op {
        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Le => "<=",
        BinOp::Gt => ">",
        BinOp::Ge => ">=",
        BinOp::Add if display_fit => "+",
        BinOp::Sub if display_fit => "-",
        _ => return (facts, generic.into(), Vec::new()),
    };
    let left_name = expression_name(left, &signature.params);
    let right_name = expression_name(right, &signature.params);
    for (expr, name) in [(left, &left_name), (right, &right_name)] {
        if let Some(value) = peek_number(state, expr) {
            facts.push_str(&format!("; {}", describe_number(name, &value)));
        } else if matches!(expr.ty, Type::Option(_)) && !matches!(expr.kind, ExprKind::None) {
            match peek_value(state, expr) {
                Some(Value::None) => facts.push_str(&format!("; {name} is None")),
                Some(Value::Some(_)) => facts.push_str(&format!("; {name} contains a value")),
                Some(Value::Maybe(_)) => facts.push_str(&format!("; {name}'s presence is unknown")),
                _ => {}
            }
        }
    }
    let condition = if display_fit {
        format!("{left_name} {relation} {right_name} fits {}", left.ty)
    } else {
        format!("{left_name} {relation} {right_name} for the supplied arguments")
    };
    (facts, condition, Vec::new())
}

fn peek_number(state: &State, expr: &Expr) -> Option<Number> {
    let number = match (&expr.kind, &expr.ty) {
        (ExprKind::Int(value), Type::Int(int)) if *value <= int.limits().1 as u128 => {
            Number::exact(*value as i128)
        }
        (ExprKind::Neg(value), Type::Int(int)) => {
            let ExprKind::Int(value) = value.kind else {
                return None;
            };
            let value = i128::try_from(value).ok()?.checked_neg()?;
            if value < int.limits().0 {
                return None;
            }
            Number::exact(value)
        }
        (ExprKind::IntCast(value), Type::Int(int)) => {
            let number = if value.ty == Type::Char {
                match (&value.kind, peek_value(state, value)) {
                    (ExprKind::Char(ch), _) | (_, Some(Value::Char(Some(ch)))) => Number::exact(*ch as u32 as i128),
                    (_, Some(Value::Char(None))) => Number {min:0,max:0x10ffff,symbol:None},
                    _ => return None,
                }
            } else { peek_number(state, value)? };
            let (min, max) = int.limits();
            if number.min < min || number.max > max {
                return None;
            }
            number
        }
        (ExprKind::IntBits(op, left, right), Type::Int(int)) => {
            let (min, max) = int_bits_range(
                *op,
                &peek_number(state, left)?,
                &peek_number(state, right)?,
                int,
            )?;
            if max > int.limits().1 {
                return None;
            }
            Number {
                min,
                max,
                symbol: None,
            }
        }
        (
            ExprKind::Local(_)
            | ExprKind::Static(_)
            | ExprKind::OldStatic(_)
            | ExprKind::Old { .. }
            | ExprKind::Inner(_)
            | ExprKind::Deref(_)
            | ExprKind::Index(..)
            | ExprKind::Simd(crate::ir::SimdOp::LaneExtract, _)
            | ExprKind::Field(..),
            Type::Int(_),
        ) => {
            let Value::Int(number) = peek_value(state, expr)? else {
                return None;
            };
            number.clone()
        }
        (ExprKind::Binary(op, left, right), Type::Int(int)) => {
            let left = peek_number(state, left)?;
            let right = peek_number(state, right)?;
            let (min, max, _) = state.bounded_arithmetic(*op, &left, &right, int)?;
            let (floor, ceiling) = int.limits();
            if min < floor || min > max || max > ceiling {
                return None;
            }
            let symbol = identity_operand(*op, &left, &right)
                .and_then(|value| value.symbol.clone())
                .or_else(|| {
                    state
                        .arithmetic_terms
                        .as_ref()
                        .filter(|terms| !terms.is_empty())?;
                    let key = ArithmeticKey::from_numbers(*op, *int, &left, &right)?;
                    state.arithmetic_result(&key)
                });
            Number { min, max, symbol }
        }
        (ExprKind::OwnedString(crate::ir::OwnedStringOp::Len, args), _) => {
            let Value::Owned(root) = peek_value(state, args.first()?)? else {
                return None;
            };
            let Contents::Live(Value::AbstractArray(length)) = &state.roots[*root].contents else {
                return None;
            };
            length.clone()
        }
        (ExprKind::Len(array), _) if prefix::view(state, array).is_some() => {
            let Type::Inline(_, n) = array.ty else {
                return None;
            };
            Number::exact(n as i128)
        }
        (ExprKind::Len(array), _) => match peek_array_backing(state, array)? {
            (_, Some(window)) => window.len.clone(),
            (Value::Array(elements), None) => Number::exact(elements.len() as i128),
            (Value::AbstractArray(number), None) => number.clone(),
            (Value::Text(Some(length)), None) => Number::exact(*length as i128),
            _ => return None,
        },
        (ExprKind::DataCapacity(array), _) => {
            let Type::DataArray(_, capacity) = &array.ty else {
                return None;
            };
            peek_array_backing(state, array)?;
            Number::exact(*capacity as i128)
        }
        _ => return None,
    };
    let Value::Int(number) = state.with_range(Value::Int(number)) else {
        unreachable!()
    };
    Some(number)
}

// Lazy Boolean operands may have run only in a temporary state. Rebuild
// their checked identities in evaluation order, after assuming earlier guards.
// Never copy a root or a conditional fact out of that temporary state.
fn comparison_number(state: &mut State, expr: &Expr) -> Option<Number> {
    let mut number = peek_number(state, expr)?;
    if number.symbol.is_none()
        && number.singleton().is_none()
        && let (ExprKind::Binary(op @ (BinOp::Add | BinOp::Sub | BinOp::Div), a, b), Type::Int(ty)) =
            (&expr.kind, &expr.ty)
        && expression_has_no_calls(expr)
        && let (Some(a), Some(b)) = (peek_number(state, a), peek_number(state, b))
        && (*op != BinOp::Div || !ty.signed && b.singleton().is_some_and(|n| n > 0))
        && let Some(key) = ArithmeticKey::from_numbers(*op, *ty, &a, &b)
    {
        state.record_new_term(key, &mut number, expr.span);
    }
    Some(number)
}

// An arithmetic temporary used by a callee's proof cannot escape the
// call. For a checked equality x == old(y) +/- k, keep the direct order
// between the two evaluated values instead. Both comparisons already
// passed comparison_number's representability check.
fn record_snapshot_order(state: &mut State, value: &Number, expr: &Expr, evaluated: &Number) {
    let Some(symbol) = &value.symbol else { return };
    let ExprKind::Binary(op, a, b) = &expr.kind else {
        return;
    };
    let (saved, decrease) = match (op, &a.kind, &b.kind) {
        (BinOp::Add, ExprKind::Old { .. }, ExprKind::Int(n)) if *n > 0 => (a, false),
        (BinOp::Add, ExprKind::Int(n), ExprKind::Old { .. }) if *n > 0 => (b, false),
        (BinOp::Sub, ExprKind::Old { .. }, ExprKind::Int(n)) if *n > 0 => (a, true),
        _ => return,
    };
    let Some(Value::Int(Number {
        symbol: Some(old), ..
    })) = peek_value(state, saved)
    else {
        return;
    };
    let (left, right) = if decrease {
        (symbol, old)
    } else {
        (old, symbol)
    };
    if left != right {
        state.add_bounds([Relation {
            left: left.clone(),
            right: right.clone(),
            strict: true,
        }]);
    }
    // A guard may have established keep < len - 1 before the call.
    // After len is overwritten, compaction can retire both the old base
    // and the arithmetic temporary. Project only facts incident to that
    // exact checked result onto its proven equal, preserving strictness.
    if let Some(term) = &evaluated.symbol
        && term != symbol
    {
        let prior: Vec<_> = state
            .upper_bounds
            .iter()
            .filter_map(|edge| {
                let (left, right) = if &edge.left == term && &edge.right != symbol {
                    (symbol, &edge.right)
                } else if &edge.right == term && &edge.left != symbol {
                    (&edge.left, symbol)
                } else {
                    return None;
                };
                Some(Relation {
                    left: left.clone(),
                    right: right.clone(),
                    strict: edge.strict,
                })
            })
            .take(8)
            .collect();
        state.add_bounds(prior);
    }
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
            if !state.narrow(left, min, max) || !state.narrow(right, min, max) {
                return false;
            }
            if let (Some(left), Some(right)) = (&left.symbol, &right.symbol)
                && left != right
            {
                state.add_bounds([
                    Relation {
                        left: left.clone(),
                        right: right.clone(),
                        strict: false,
                    },
                    Relation {
                        left: right.clone(),
                        right: left.clone(),
                        strict: false,
                    },
                ]);
            }
            true
        }
        BinOp::Ne => {
            // Keep the false edge for these evaluated integers. Inequality
            // alone implies neither ordering nor storage identity.
            if state.distinct.len() < 16
                && let (Some(a), Some(b)) = (&left.symbol, &right.symbol)
                && !state.same_symbol(a, b)
                && !state.known_distinct(left, right)
            {
                state.distinct.push((a.clone(), b.clone()));
            }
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

/// Allocation-free calls can still write mutable statics. A lazy value context
/// cannot retain the pre-call abstract static when the call may have executed.
fn expression_may_write_statics(expr: &Expr, signatures: &[Signature]) -> bool {
    let direct = match &expr.kind {
        ExprKind::Call(id, _, _, _) => signatures
            .get(*id)
            .and_then(|s| s.static_effects.as_ref())
            .is_none_or(|e| e.unknown || !e.writes.is_empty()),
        ExprKind::CallIndirect(..) | ExprKind::InlineC(_) | ExprKind::CallTrait { .. } => true,
        _ => false,
    };
    if direct {
        return true;
    }
    crate::ir::runtime_children(expr, |child| {
        if expression_may_write_statics(child, signatures) {
            Err(())
        } else {
            Ok(())
        }
    })
    .is_err()
}

// Forget only statics the conditional expression could actually write when
// its completed callee interfaces provide exact effects. Unknown effects
// invalidate the entire mutable-static state, including lazily loaded slots.
fn forget_conditional_static_writes(state:&mut State,expr:&Expr,signatures:&[Signature],span:Span) {
    fn gather(expr:&Expr,signatures:&[Signature],writes:&mut Vec<std::sync::Arc<crate::ir::Static>>)->Result<(),()> {
        match &expr.kind {
            ExprKind::Call(id,_,_,_)=>{
                let effects=signatures.get(*id).and_then(|s|s.static_effects.as_ref()).ok_or(())?;
                if effects.unknown{return Err(())}
                for definition in &effects.writes {if !writes.iter().any(|d|d.id==definition.id){writes.push(definition.clone());}}
            }
            ExprKind::CallIndirect(..)|ExprKind::InlineC(_)|ExprKind::CallTrait{..}=>return Err(()),
            _=>{}
        }
        crate::ir::runtime_children(expr,|child|gather(child,signatures,writes))
    }
    let mut writes=Vec::new();
    if gather(expr,signatures,&mut writes).is_err(){state.forget_statics(span);return}
    for definition in writes {state.forget_static_definition(&definition,span);}
}

fn expression_has_no_calls(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Call(..)
        | ExprKind::CallIndirect(..)
        | ExprKind::InlineC(_)
        | ExprKind::TryPush(..)
        | ExprKind::OwnedString(..)
        | ExprKind::CopySlice(..)
        | ExprKind::FillArray(..)
        | ExprKind::DataArray(_)
        | ExprKind::DataPush { .. }
        | ExprKind::DataPop(_)
        | ExprKind::DataClear(_)
        | ExprKind::DataTruncate(..)
        | ExprKind::DataRemove(..)
        | ExprKind::PushWithinCapacity(..)
        | ExprKind::PackTraitRef { .. }
        | ExprKind::PackTraitOwner { .. }
        | ExprKind::BorrowTraitOwner(_)
        | ExprKind::PackTraitInline { .. }
        | ExprKind::BorrowTraitInline(_)
        | ExprKind::TraitOwnerData(_)
        | ExprKind::GpuKernelArtifact(_)
        | ExprKind::CallTrait { .. } => false,
        ExprKind::Subslice { base, start, end } => [base, start, end]
            .into_iter()
            .all(|expr| expression_has_no_calls(expr)),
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
        ExprKind::Ghost {
            bindings,
            condition,
        } => {
            bindings
                .iter()
                .all(|(_, initializer)| expression_has_no_calls(initializer))
                && expression_has_no_calls(condition)
        }
        ExprKind::Local(_)
        | ExprKind::Static(_)
        | ExprKind::OldStatic(_)
        | ExprKind::Old { .. }
        | ExprKind::Int(_)
        | ExprKind::Bool(_)
        | ExprKind::Char(_)
        | ExprKind::Text(_) | ExprKind::AssetBytes(_)
        | ExprKind::None
        | ExprKind::Unit
        | ExprKind::FunctionRef(_) => true,
        ExprKind::Comptime(inner)
        | ExprKind::Field(inner, _)
        | ExprKind::Some(inner)
        | ExprKind::Alloc(inner)
        | ExprKind::Shared(_, inner)
        | ExprKind::RawIsNull(inner)
        | ExprKind::Deref(inner)
        | ExprKind::Neg(inner)
        | ExprKind::IntCast(inner)
        | ExprKind::EnumRetype(inner)
        | ExprKind::Not(inner)
        | ExprKind::Len(inner)
        | ExprKind::DataCapacity(inner)
        | ExprKind::Inner(inner)
        | ExprKind::Slice(inner)
        | ExprKind::StringFromBytes(inner)
        | ExprKind::RawToRef { pointer: inner, .. }
        | ExprKind::Borrow { place: inner, .. } => expression_has_no_calls(inner),
        ExprKind::Binary(_, left, right)
        | ExprKind::ArithmeticFits(_, left, right)
        | ExprKind::IntBits(_, left, right)
        | ExprKind::Index(left, right)
        | ExprKind::Push(left, right)
        | ExprKind::RawInit {
            pointer: left,
            value: right,
        } => expression_has_no_calls(left) && expression_has_no_calls(right),
        ExprKind::Record(fields) => fields
            .iter()
            .all(|(_, value)| expression_has_no_calls(value)),
        ExprKind::Array(items)
        | ExprKind::HeapArray(items)
        | ExprKind::Slots(_, items)
        | ExprKind::Simd(_, items)
        | ExprKind::HashMap(_, items)
        | ExprKind::MemoryPredicate(_, items) => items.iter().all(expression_has_no_calls),
        ExprKind::Error | ExprKind::ComptimeBlock(_) => false,
    }
}

// A stored payload is a value snapshot, independent of input-root refinements.
fn slot_snapshot(value: Value) -> Value {
    match value {
        Value::Int(mut number) => {
            number.symbol = None;
            Value::Int(number)
        }
        Value::Some(value) => Value::Some(Box::new(slot_snapshot(*value))),
        Value::Maybe(_) => Value::Maybe(None),
        Value::Record(fields) => Value::Record(fields.into_iter().map(slot_snapshot).collect()),
        Value::Array(items) => Value::Array(items.into_iter().map(slot_snapshot).collect()),
        other => other,
    }
}

impl Checker<'_> {
    fn shared(
        &mut self,
        state: &mut State,
        op: SharedOp,
        operand: &Expr,
        span: Span,
    ) -> Checked<Value> {
        if matches!(op, SharedOp::New | SharedOp::TryNew) {
            let value = self.eval(state, operand)?;
            self.check_handle_local(state, &value, operand.span)?;
            if op == SharedOp::TryNew {
                if !self.allocation_provider(state, span, false, false)? {
                    return Err(());
                }
                if matches!(self.allocation_policy(), HeapPolicy::Refuse) {
                    return Ok(Value::None);
                }
            } else {
                self.allocation(state, span, false)?;
            }
            let root = state.heap(span, value);
            state.roots[root].shared = Some(Box::new(SharedCounts {
                strong: 1,
                watchers: 0,
            }));
            let value = Value::Shared(root);
            return Ok(if op == SharedOp::TryNew {
                Value::Maybe(Some(Box::new(PresentPayload {
                    value,
                    bounds: Vec::new(),
                    absent_bounds: Vec::new(),
                    present_key: None,
                    outcome_token: None,
                })))
            } else {
                value
            });
        }
        let binding = self.place(state, operand, false)?;
        let handle = self.inspect_place(state, &binding, &operand.ty, operand.span)?;
        let (root, owns_payload) = match handle {
            Value::Shared(root) => (root, true),
            Value::Watch(root) => (root, false),
            _ => unreachable!("shared operations require a typed handle"),
        };
        let Some(counts) = state.roots[root].shared.as_mut().filter(|counts| {
            if owns_payload {
                counts.strong > 0
            } else {
                counts.watchers > 0
            }
        }) else {
            self.invalid_shared_count(state, root, span);
            return Err(());
        };
        if op == SharedOp::Upgrade && counts.strong == 0 {
            return Ok(Value::None);
        }
        if op == SharedOp::Borrow {
            let place = Place::root(root);
            self.live_storage(state, &place, span, None)?;
            return Ok(Value::Pointer(Pointer {
                instance: None,
                place,
                mutable: false,
                created: span,
            }));
        }
        let strong = op != SharedOp::Watch;
        if counts.acquire(strong).is_none() {
            self.fail(
                state,
                "HUE-M020",
                span,
                "Shared reference count would overflow",
                true,
                format!(
                    "the {} count is {}",
                    if strong { "strong" } else { "observer" },
                    u64::MAX
                ),
                "room for another handle in the corresponding count",
                "A wrapped count would no longer track the storage lifetime.",
                "Release an existing handle before acquiring another one.",
                vec![Related {
                    span: state.roots[root].created,
                    message: "Shared storage originated here".into(),
                }],
            );
            return Err(());
        }
        self.prove("HUE-M020", span);
        Ok(match op {
            SharedOp::Share => Value::Shared(root),
            SharedOp::Watch => Value::Watch(root),
            SharedOp::Upgrade => Value::Some(Box::new(Value::Shared(root))),
            _ => unreachable!(),
        })
    }

    fn release_shared(&mut self, state: &mut State, root: usize, strong: bool, span: Span) {
        let storage = &mut state.roots[root];
        let Some(counts) = storage.shared.as_mut() else {
            self.invalid_shared_count(state, root, span);
            return;
        };
        if counts.release(strong).is_none() {
            self.invalid_shared_count(state, root, span);
            return;
        }
        let final_strong = strong && counts.strong == 0;
        let final_handle = counts.strong == 0 && counts.watchers == 0;
        if final_handle {
            storage.shared = None;
            self.report.reached_deallocation = true;
        }
        let payload = final_strong.then(|| {
            std::mem::replace(
                &mut storage.contents,
                Contents::Invalid(span, "Final strong owner released here"),
            )
        });
        if final_handle {
            let _ = self.resource_permission(state, span, ResourcePermission::Deallocate, None);
        }
        if let Some(prior) = payload {
            if let Contents::Live(payload) = prior {
                self.drop_value(state, payload, span);
            } else {
                self.invalid_shared_count(state, root, span);
            }
        }
    }

    fn invalid_shared_count(&mut self, state: &State, root: usize, span: Span) {
        self.fail(
            state,
            "HUE-M008",
            span,
            "Shared handle has no live release obligation",
            true,
            "the corresponding control-block count is exhausted".into(),
            "one counted obligation for each live handle",
            "A move transfers one obligation and cannot duplicate it.",
            "Keep the existing handle live or acquire another handle before moving it.",
            vec![Related {
                span: state.roots[root].created,
                message: "Shared storage originated here".into(),
            }],
        );
    }

    fn slots(
        &mut self,
        state: &mut State,
        op: crate::ir::SlotOp,
        args: &[Expr],
        span: Span,
    ) -> Checked<Value> {
        use crate::ir::SlotOp;
        let Some((receiver, operands)) = args.split_first() else {
            debug_assert_eq!(op, SlotOp::New);
            return Ok(Value::Slots(Some(Arc::new(Vec::new()))));
        };
        let Type::SlotMap(_, capacity) = receiver.ty else {
            unreachable!()
        };
        let writes = matches!(op, SlotOp::Insert | SlotOp::Take);
        let place = self.place(state, receiver, writes)?;
        let operand = operands
            .first()
            .map(|arg| {
                let value = self.eval(state, arg)?;
                self.check_handle_local(state, &value, arg.span)?;
                Ok(value)
            })
            .transpose()?;
        let Value::Slots(mut slots) = self.inspect_place(state, &place, &receiver.ty, span)? else {
            unreachable!()
        };
        if op != SlotOp::Capacity {
            self.record_read(state, &place, span, None)?;
        }

        let result = match (op, slots.as_mut(), operand) {
            (SlotOp::Capacity, _, _) => return Ok(Value::Int(Number::exact(capacity as i128))),
            (_, _, _) if capacity == 0 => return Ok(Value::None),
            (SlotOp::Insert, Some(slots), Some(value)) => {
                let vacant = slots
                    .iter()
                    .position(|slot| slot.value.is_none() && slot.generation.is_some());
                if vacant.is_none() && slots.len() == capacity {
                    return Ok(Value::None);
                }
                let slots = Arc::make_mut(slots);
                let index = vacant.unwrap_or_else(|| {
                    let index = slots.len();
                    slots.push(Slot {
                        generation: Some(0),
                        value: None,
                    });
                    index
                });
                let slot = &mut slots[index];
                slot.value = Some(slot_snapshot(value));
                Value::Some(Box::new(Value::SlotKey(Some(SlotKey {
                    index,
                    generation: slot.generation.expect("vacant slot retains a generation"),
                }))))
            }
            (SlotOp::Get | SlotOp::Take, Some(slots), Some(Value::SlotKey(Some(key)))) => {
                let Some(slot) = slots.get(key.index).filter(|slot| slot.matches(key)) else {
                    return Ok(Value::None);
                };
                let value = if op == SlotOp::Take {
                    Arc::make_mut(slots)[key.index].take()
                } else {
                    slot.value.clone()
                };
                Value::Some(Box::new(
                    value.expect("matching key has an initialized slot"),
                ))
            }
            (SlotOp::Get | SlotOp::Take, Some(slots), Some(Value::SlotKey(None)))
                if slots.iter().all(|slot| slot.value.is_none()) =>
            {
                return Ok(Value::None);
            }
            (SlotOp::Insert | SlotOp::Take, _, _) => {
                slots = None;
                Value::Maybe(None)
            }
            (SlotOp::Get, _, _) => Value::Maybe(None),
            (SlotOp::New, _, _) => unreachable!(),
        };
        if writes {
            self.store(state, place, receiver, Value::Slots(slots), span)?;
        }
        Ok(result)
    }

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
        self.check_handle_local(state, &element, span)?;
        let backing = Place::root(root);
        self.live_storage(state, &backing, array.span, None)?;
        self.live_storage(state, &binding, array.span, None)?;
        if state.roots[root].may_alias_external {
            self.opaque_write(
                state,
                span,
                "Growth may relocate storage that existed at function entry.",
                None,
            )?;
        }
        self.allocation(state, span, true)?;
        let old = std::mem::replace(
            &mut state.roots[root].contents,
            Contents::Invalid(span, "Array backing storage relocated here"),
        );
        let Contents::Live(Value::Array(mut values)) = old else {
            unreachable!();
        };
        values.push(element);
        let capacity = values.len();
        let new_root = state.heap_array(span, values, capacity);
        state.roots[binding.root].contents = Contents::Live(Value::Owned(new_root));
        state.roots[binding.root].last_write = Some(span);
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
        Value::ForeignFloat(Some(bits)) if matches!(ty,Type::CFloat(32|64)) => ExprKind::Int(bits as u128),
        Value::Bool(Some(value)) => ExprKind::Bool(value),
        Value::None => ExprKind::None,
        Value::Unit => ExprKind::Unit,
        Value::Some(value) => {
            let Type::Option(inner) = ty else { return None };
            ExprKind::Some(Box::new(scalar_expression(*value, inner, span)?))
        }
        Value::Array(values) => {
            let Type::Inline(inner, n) = ty else { return None };
            if values.len() != *n { return None; }
            ExprKind::Array(values.into_iter().map(|value| scalar_expression(value, inner, span)).collect::<Option<Vec<_>>>()?)
        }
        Value::Record(values) => {
            let Type::Record(record) = ty else { return None };
            if values.len() != record.fields.len() { return None; }
            if let Some(variants)=&record.enum_payloads{
                // A sum value contains placeholders for every inactive payload.
                // Reify only its exact tag and active payload, just as ordinary
                // enum construction does; never interpret inactive storage.
                let Value::Int(tag)=values.first()? else{return None;};
                let tag=usize::try_from(tag.singleton()?).ok()?;
                let active=*variants.get(tag)?;
                if active.is_some_and(|field|field==0||field>=values.len()){return None;}
                let mut fields=Vec::with_capacity(if active.is_some(){2}else{1});
                for (i,value) in values.into_iter().enumerate(){
                    if i==0||Some(i)==active{fields.push((i,scalar_expression(value,&record.fields[i].ty,span)?));}
                }
                ExprKind::Record(fields)
            }else{
                ExprKind::Record(values.into_iter().zip(&record.fields).enumerate().map(|(i, (value, field))| Some((i, scalar_expression(value, &field.ty, span)?))).collect::<Option<Vec<_>>>()?)
            }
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
    use super::{SharedCounts, Slot, SlotKey, Value};
    use crate::{Check, Session, Settings};

    #[test]
    fn shared_counts_reject_overflow_and_underflow_without_changing_state() {
        let mut counts = SharedCounts {
            strong: u64::MAX,
            watchers: 0,
        };
        assert_eq!(counts.acquire(true), None);
        assert_eq!(counts.release(false), None);
        assert_eq!(counts.strong, u64::MAX);
        assert_eq!(counts.watchers, 0);
        assert_eq!(counts.acquire(false), Some(()));
        assert_eq!(counts.release(false), Some(()));
        assert_eq!(counts.watchers, 0);
    }

    #[test]
    fn slot_generation_retires_instead_of_wrapping() {
        let mut slot = Slot {
            generation: Some(u64::MAX),
            value: Some(Value::Unit),
        };
        assert!(slot.matches(SlotKey {
            index: 0,
            generation: u64::MAX
        }));
        assert_eq!(slot.take(), Some(Value::Unit));
        assert_eq!(slot.generation, None);
        assert!(!slot.matches(SlotKey {
            index: 0,
            generation: 0
        }));
    }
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
            #[ensures(result == 15)]
            @fn calculate() -> i32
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
            @fn caller() {
                let mut a = @[1];
                let s: &[i32] = &a;
                read(s, a.push@(2));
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
    fn writable_slice_call_preserves_heap_shape_and_growth_invalidates_old_view() {
        let shared = "
            fn set(items: &mut [i32], i: usize, value: i32) {
                items[i] = value;
            }
            @fn caller() {
                let mut items = @[1, 2, 3];
                let view: &mut [i32] = &mut items;
                set(view, 1, 5);
                items.push@(4);
                #[assert(items.len() == 4)]
        ";
        let valid = check(&format!("{shared} ~items; }}"), true);
        assert!(valid.diagnostics.is_empty(), "{:#?}", valid.diagnostics);
        let bad = check(&format!("{shared} set(view, 1, 6); }}"), true);
        assert_eq!(bad.diagnostics.len(), 1, "{:#?}", bad.diagnostics);
        let diagnostic = &bad.diagnostics[0];
        assert_eq!(diagnostic.code, "HUE-M003");
        assert_eq!(diagnostic.status.as_deref(), Some("VIOLATION"));
        assert!(
            diagnostic
                .related
                .iter()
                .any(|item| item.message.contains("relocated"))
        );
    }

    #[test]
    fn readonly_effect_of_writable_signature_preserves_caller_value() {
        let result = check(
            "
            fn inspect(value: &mut i32) -> i32 { *value }
            fn caller() {
                let mut value = 5;
                inspect(&mut value);
                #[assert(value == 5)]
            }
            ",
            false,
        );
        assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    }

    #[test]
    fn writable_call_explains_loss_of_caller_alias_value() {
        let source = "
            fn overwrite(values: &mut [i32]) { values[0] = 10; }
            fn caller() {
                let mut values = [5];
                let alias: &[i32] = &values;
                overwrite(&mut values);
                #[assert(alias[0] == 5)]
            }
        ";
        let result = check(source, false);
        assert_eq!(result.diagnostics.len(), 1, "{:#?}", result.diagnostics);
        let diagnostic = &result.diagnostics[0];
        assert_eq!(diagnostic.code, "HUE-M009");
        assert_eq!(diagnostic.status.as_deref(), Some("UNPROVEN"));
        assert!(diagnostic.related.iter().any(|item| {
            let span = item.span;
            &source[span.start..span.end] == "overwrite(&mut values)"
                && item.message.contains("last written")
        }));
    }

    #[test]
    fn cannot_drop_writable_call_on_only_one_lazy_edge() {
        let result = check(
            "
            fn overwrite(value: &mut i32) -> bool { *value = 0; true }
            fn caller(test: bool) {
                let mut value = 5;
                let ignored = test && overwrite(&mut value);
                #[assert(value == 5)]
            }
            ",
            false,
        );
        assert_eq!(result.diagnostics.len(), 1, "{:#?}", result.diagnostics);
        // The evaluated edge now reaches the assertion with the mutated
        // storage, rather than rejecting the expression form up front.
        assert_eq!(result.diagnostics[0].code, "HUE-M009", "{:#?}", result.diagnostics);
    }

    #[test]
    fn guards_and_caller_requires_prove_bounds() {
        let source = "
            #[requires(i < items.len())]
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
            @fn mutating_branch() -> i32 {
                let mut values: @[i32] = @[];
                let fixed = [7];
                if values.len() == 0 && yes(values.push@(1)) {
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
            #[requires(i < items.len())]
            fn get(items: &[i32], i: usize) -> i32 { items[i] }

            #[ensures(result == None || result.inner() < items.len())]
            fn first_index(items: &[i32]) -> Option<usize> {
                if items.len() > 0 { return 0; }
                None
            }

            fn read_first(items: &[i32]) -> Option<i32> {
                let index = first_index(items);
                if index != None { return items[index.inner()]; }
                None
            }

            #[requires(items.len() > 0)]
            #[ensures(result < items.len())]
            fn last_index(items: &[i32]) -> usize { items.len() - 1 }

            fn last(items: &[i32]) -> Option<i32> {
                if items.len() > 0 {
                    let i = last_index(items);
                    return get(items, i);
                }
                None
            }

            #[ensures(result == None || result.inner() == 0)]
            #[ensures(result != None)]
            fn exactly_one() -> Option<usize> { 0 }

            fn explicit_exact() -> i32 {
                let items = [7];
                let index = exactly_one();
                items[index.inner()]
            }

            #[ensures(result == None || result.inner())]
            fn optional_bool(flag: bool) -> Option<bool> {
                if flag { return true; }
                None
            }

            fn consume_bool(flag: bool) {
                let option = optional_bool(flag);
                if option != None {
                    #[assert(option.inner())]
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
            #[ensures(result == None || result.inner() < items.len())]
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
    fn rejects_unknown_scalar_bounds_and_concrete_violations() {
        let source = "
            fn unknown(a: &[i32], i: usize) -> i32 { a[i] }
            fn invalid() -> i32 {
                let a = [7];
                a[2]
            }
        ";
        let result = check(source, false);
        assert_eq!(result.diagnostics.len(), 2, "{:#?}", result.diagnostics);
        let unproven = &result.reports[0].diagnostics[0];
        assert_eq!(unproven.code, "HUE-M001");
        assert_eq!(unproven.status.as_deref(), Some("UNPROVEN"));
        assert_eq!(unproven.help.len(), 2);
        assert_eq!(
            result.reports[1].diagnostics[0].status.as_deref(),
            Some("VIOLATION")
        );
    }

    #[test]
    fn scalar_float_classification_and_abs_preserve_exact_bit_facts() {
        let result=check(r"
            fn class()->bool {
                let n:f32=-0.0;
                let p:f64=0.0;
                let negative=n.is_sign_negative();
                let positive=p.is_sign_positive();
                let abs_positive=n.abs().is_sign_positive();
                let finite=p.is_finite();let nan=p.is_nan();let infinite=p.is_infinite();
                #[assert(negative && positive && abs_positive && finite && !nan && !infinite)];
                true
            }
            fn sqrt(x:f64)->f64{x.sqrt()}
        ",false);
        assert!(result.diagnostics.is_empty(), "{:#?}",result.diagnostics);
    }

    #[test]
    fn explicit_unsigned_wrap_is_total_and_exact_on_constants() {
        let result = check(r"
            fn a(x:u64,y:u64)->u64 { x.wrapping_mul(y).wrapping_add(y).wrapping_sub(x) }
            fn b()->u64 {
                #[assert(u64(18446744073709551615).wrapping_add(1)==0)];
                #[assert(u64(0).wrapping_sub(1)==18446744073709551615)];
                #[assert(u64(18446744073709551615).wrapping_mul(18446744073709551615)==1)];
                #[assert(u8(255).wrapping_mul(255)==1)];
                #[assert(u16(65535).wrapping_add(1)==0)];
                #[assert(u32(0).wrapping_sub(1)==4294967295)];
                0
            }
        ", false);
        assert!(result.diagnostics.is_empty(), "{:#?}",result.diagnostics);
    }

    #[test]
    fn explicit_wrap_does_not_relax_ordinary_overflow() {
        let result=check(r"
            fn bad(x:u64,y:u64)->u64{x+y}
            fn badshift(x:u64)->u64{x.shl(1)}
        ",false);
        assert_eq!(result.diagnostics.iter().filter(|d|d.code=="HUE-M007").count(),2,
            "{:#?}",result.diagnostics);
    }

    #[test]
    fn unsigned_quotient_guard_proves_product_without_trust() {
        let result = check(r"
            fn mul(a:u64,b:u64)->Option<u64> {
                if b==0 { return 0; }
                if a>18446744073709551615/b {return None;}
                a*b
            }
            fn reverse(a:u32,b:u32)->Option<u32> {
                if b==0 {return 0;}
                if a>1000/b {return None;}
                b*a
            }
        ", false);
        assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    }

    #[test]
    fn unsigned_quotient_guard_does_not_survive_different_operands() {
        let result = check(r"
            fn wrong(a:u64,b:u64,c:u64)->Option<u64> {
                if b==0 {return 0;}
                if a>18446744073709551615/b {return None;}
                a*c
            }
            fn stale(a:u64,b:u64,c:u64)->Option<u64> {
                let mut factor=b;
                if factor==0 {return 0;}
                if a>18446744073709551615/factor {return None;}
                factor=c;
                a*factor
            }
            fn wrong_direction(a:u64,b:u64)->Option<u64> {
                if b==0 {return 0;}
                if a<18446744073709551615/b {return None;}
                a*b
            }
        ", false);
        assert_eq!(result.diagnostics.iter().filter(|d|d.code=="HUE-M007").count(),3,
            "{:#?}",result.diagnostics);
    }

    #[test]
    fn reports_arithmetic_failure_after_a_proven_read() {
        let source = "
            fn f() -> i32 {
                let a = [7];
                let _unused = a[0];
                1 / 0
            }
        ";
        let result = check(source, false);
        assert_eq!(result.diagnostics.len(), 1, "{:#?}", result.diagnostics);
        assert_eq!(result.diagnostics[0].code, "HUE-M007");
        assert_eq!(result.diagnostics[0].status.as_deref(), Some("VIOLATION"));
    }

    #[test]
    fn rejects_guard_proved_out_of_bounds() {
        let source = "
            fn f(a: &[i32], i: usize) -> Option<i32> {
                if i >= a.len() { return a[i]; }
                None
            }
        ";
        let result = check(source, false);
        assert_eq!(result.diagnostics.len(), 1, "{:#?}", result.diagnostics);
        assert_eq!(result.diagnostics[0].code, "HUE-M001");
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
    fn matched_trait_borrow_interface_does_not_import_concrete_effect_facts() {
        let checked=check(r#"
            trusted ffi @fn make()->^mut () effects:[Acquire(close)];
            trusted ffi fn close(h:^mut ()) effects:[Release(h)];
            trusted ffi fn put(h:^mut (),v:i32)->i32 effects:[BorrowHandle(h,close)];
            struct Marker{unused:u8}
            trait Sink{fn put(self,h:^mut (),v:&i32)->i32 effects:[BorrowHandle(h,close),Read(v)];}
            impl Sink for Marker{fn put(self,h:^mut (),v:&i32)->i32 effects:[BorrowHandle(h,close),Read(v)]{put(h,*v)}}
            fn outer(h:^mut (),v:&i32)->i32 effects:[BorrowHandle(h,close),Read(v)]{let marker=Marker{unused:0};marker.put(h,v)}
            @fn main()->i32{let h=make@();if h.is_null(){return 0;}let v=7;let result=outer(h,&v);close(h);result}
        "#,false);
        assert!(checked.diagnostics.is_empty(),"{:?}",checked.diagnostics);
        let mut signatures=checked.functions.iter().map(|f|f.signature.clone()).collect::<Vec<_>>();
        let method=checked.functions.iter().position(|f|f.trait_contract.is_some()).unwrap();
        let outer=checked.functions.iter().position(|f|f.signature.name=="outer").unwrap();
        let verified=vec![true;signatures.len()];
        assert_eq!(signatures[method].trait_handle_contract,crate::ir::TraitHandleContract::Matched);
        // A source match alone is not a completed proof, even if the general
        // callee verification bit is fabricated in this isolated unit test.
        let rejected=super::verify_against_interfaces(&checked.functions[outer],&signatures,false,&verified,super::HeapPolicy::Hosted,true);
        assert!(rejected.diagnostics.iter().any(|d|d.code=="HUE-M090"),"{:?}",rejected.diagnostics);
        signatures[method].trait_handle_contract=crate::ir::TraitHandleContract::Verified;
        let mut missing=verified.clone();missing[method]=false;
        let rejected=super::verify_against_interfaces(&checked.functions[outer],&signatures,false,&missing,super::HeapPolicy::Hosted,true);
        assert!(rejected.diagnostics.iter().any(|d|d.code=="HUE-M090"),"{:?}",rejected.diagnostics);
        // Even if the selected body has a precise footprint, declaration-only
        // checking must not use that implementation's opaque read/write facts.
        signatures[method].call_write_footprint=Some(std::sync::Arc::default());
        signatures[method].call_permissions=Some(std::sync::Arc::new(crate::ir::CallPermissions{reads:Default::default(),deallocates:false}));
        let opaque=super::verify_against_interfaces(&checked.functions[outer],&signatures,false,&verified,super::HeapPolicy::Hosted,true);
        assert!(opaque.diagnostics.iter().any(|d|d.code=="HUE-M097"),"{:?}",opaque.diagnostics);
        // Fabricate an indirect IR invocation only in this verifier unit.
        // Even with the same method and completed marker it must not enter
        // the direct declared-handle lane.
        fn indirect(e:&mut crate::ir::Expr, id:usize, signature:&crate::ir::Signature, n:&mut usize) {
            use crate::ir::{Expr,ExprKind as E,Type};
            if let E::Call(target,args,allocation,types)=&e.kind
                && *target==id && types.is_empty()
            {
                let function=Expr{kind:E::FunctionRef(id),span:e.span,ty:Type::Function{
                    params:signature.params.iter().map(|p|p.ty.clone()).collect(),
                    ret:Box::new(signature.ret.clone()),allocation:*allocation,
                }};
                e.kind=E::CallIndirect(Box::new(function),args.clone(),*allocation);
                *n+=1;
                return;
            }
            crate::ir::runtime_children_mut(e,|child|{indirect(child,id,signature,n);Ok::<(),()>(())}).unwrap();
        }
        let mut body=(*checked.functions[outer]).clone();
        let mut n=0;
        for block in &mut body.blocks {
            for instruction in &mut block.instructions {
                if let crate::ir::InstrKind::Live(_,Some(e))|crate::ir::InstrKind::Eval(e)=&mut instruction.kind {
                    indirect(e,method,&signatures[method],&mut n);
                }
            }
            if let crate::ir::Terminator::Return(e)=&mut block.end {
                indirect(e,method,&signatures[method],&mut n);
            }
        }
        assert_eq!(n,1);
        let rejected=super::verify_against_interfaces(&body,&signatures,false,&verified,super::HeapPolicy::Hosted,true);
        assert!(rejected.diagnostics.iter().any(|d|d.code=="HUE-M090"),"{:?}",rejected.diagnostics);
    }

    #[test]
    fn empty_trait_memory_interface_needs_current_exact_certificate() {
        let checked=check(r#"
            struct ID{raw:u64}
            struct Selector{unused:u8}
            trait AsID{fn id(self)->u64 effects:[];}
            impl AsID for ID{fn id(self)->u64{self.raw}}
            impl Selector{fn take<I:AsID>(self,id:I)->bool{
                let bytes:[u8;1]=[65];let text=bytes[0..1].to_string()??"";
                let raw=id.id();raw==7&&text=="A"
            }}
            fn main()->i32{let s=Selector{unused:0};if s.take(ID{raw:7}){0}else{1}}
        "#,false);
        assert!(checked.diagnostics.is_empty(),"{:?}",checked.diagnostics);
        let mut signatures=checked.functions.iter().map(|f|f.signature.clone()).collect::<Vec<_>>();
        let method=checked.functions.iter().position(|f|f.trait_contract.is_some()).unwrap();
        let outer=checked.functions.iter().position(|f|f.signature.name.contains("::take::<")).unwrap();
        let body=&checked.functions[outer];
        let verified=vec![true;signatures.len()];
        use crate::ir::TraitMemoryContract as M;
        assert_eq!(signatures[method].trait_memory_contract,M::Matched);
        let check_with=|body:&crate::ir::Function,signatures:&[crate::ir::Signature],proved:&[bool]|
            super::verify_against_interfaces(body,signatures,false,proved,super::HeapPolicy::Hosted,true);
        let reject=|result:super::Report| assert!(result.diagnostics.iter().any(|d|d.code=="HUE-M003"),"{:?}",result.diagnostics);
        reject(check_with(body,&signatures,&verified));
        signatures[method].trait_memory_contract=M::Verified;
        reject(check_with(body,&signatures,&verified));
        signatures[method].call_write_footprint=Some(std::sync::Arc::default());
        signatures[method].call_permissions=Some(std::sync::Arc::new(crate::ir::CallPermissions{reads:Default::default(),deallocates:false}));
        // Even projects without statics require an explicit current empty summary.
        reject(check_with(body,&signatures,&verified));
        signatures[method].static_effects=Some(std::sync::Arc::default());
        let mut missing=verified.clone();missing[method]=false;
        reject(check_with(body,&signatures,&missing));
        assert!(check_with(body,&signatures,&verified).diagnostics.is_empty());
        let mut wrong=signatures.clone();
        wrong[method].permission_frame.as_mut().unwrap().allocates=true;
        reject(check_with(body,&wrong,&verified));
        wrong=signatures.clone();
        wrong[method].call_write_footprint=Some(std::sync::Arc::new(crate::ir::WriteFootprint{unknown:true,..Default::default()}));
        reject(check_with(body,&wrong,&verified));
        // A function value is not the selected direct static interface.
        fn indirect(e:&mut crate::ir::Expr,id:usize,signature:&crate::ir::Signature,n:&mut usize) {
            use crate::ir::{ExprKind as E,Type};
            if let E::Call(callee,args,allocation,types)=&e.kind && *callee==id && types.is_empty() {
                let function=crate::ir::Expr{span:e.span,kind:E::FunctionRef(id),ty:Type::Function{
                    params:signature.params.iter().map(|p|p.ty.clone()).collect(),
                    ret:Box::new(signature.ret.clone()),allocation:*allocation,
                }};
                e.kind=E::CallIndirect(Box::new(function),args.clone(),*allocation);
                *n+=1;return;
            }
            crate::ir::runtime_children_mut(e,|child|{indirect(child,id,signature,n);Ok::<(),()>(())}).unwrap();
        }
        let mut indirect_body=(**body).clone();let mut n=0;
        for block in &mut indirect_body.blocks {
            for instruction in &mut block.instructions {
                if let crate::ir::InstrKind::Live(_,Some(e))|crate::ir::InstrKind::Eval(e)=&mut instruction.kind {
                    indirect(e,method,&signatures[method],&mut n);
                }
            }
            if let crate::ir::Terminator::Return(e)=&mut block.end {
                indirect(e,method,&signatures[method],&mut n);
            }
        }
        assert_eq!(n,1);
        assert!(!check_with(&indirect_body,&signatures,&verified).diagnostics.is_empty());
    }

    #[test]
    fn declared_interface_proof_loses_extra_guarantees_and_no_write_summary() {
        let checked = check(
            "
            fn read() -> i32 ens: [result >= 0, result == 7] { 7 }
            fn keep(value: &mut i32) {}
            fn through_interface() {
                let result = read();
                #[assert(result >= 0)]
            }
            fn through_exact_impl() {
                let result = read();
                #[assert(result == 7)]
            }
            fn through_no_write_summary() {
                let mut value = 7;
                keep(&mut value);
                #[assert(value == 7)]
            }
            ",
            false,
        );
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        let mut signatures: Vec<_> = checked
            .functions
            .iter()
            .map(|function| function.signature.clone())
            .collect();
        signatures[0].declared_ensures = Some(1);
        signatures[1].declared_ensures = Some(0);
        signatures[1].call_write_footprint = Some(std::sync::Arc::default());
        let verified = vec![true; signatures.len()];
        for (id, accepted) in [(2, true), (3, false), (4, false)] {
            let function = &checked.functions[id];
            let direct = super::verify_in_project(
                function,
                &signatures,
                false,
                &verified,
                super::HeapPolicy::Hosted,
                true,
            );
            assert!(direct.diagnostics.is_empty(), "{:?}", direct.diagnostics);
            let interface = super::verify_against_interfaces(
                function,
                &signatures,
                false,
                &verified,
                super::HeapPolicy::Hosted,
                true,
            );
            assert_eq!(
                interface.diagnostics.is_empty(),
                accepted,
                "{:?}",
                interface.diagnostics
            );
            assert_eq!(direct.reached_calls, interface.reached_calls);
        }

        for footprint in [
            None,
            Some(std::sync::Arc::new(crate::ir::WriteFootprint {
                unknown: true,
                writes: vec![],
                only_on_some: false,
                indexed: Vec::new(),
                forwarded: Vec::new(),
                required_match: None,
                required_vacancy: None,
            })),
        ] {
            signatures[1].call_write_footprint = footprint;
            let report = super::verify_in_project(
                &checked.functions[4],
                &signatures,
                false,
                &verified,
                super::HeapPolicy::Hosted,
                true,
            );
            assert_eq!(report.diagnostics.len(), 1, "{:?}", report.diagnostics);
            assert_eq!(report.diagnostics[0].status.as_deref(), Some("UNPROVEN"));
            assert!(report.write_footprint.unknown);
        }
    }

    #[test]
    fn call_postconditions_use_new_contents_and_explicit_old_snapshots() {
        let source = r#"
            struct Hud { score: u32, shots_left: u32 }
            fn set_score(hud: &mut Hud, score: u32) -> u32
                ens: [hud.score == score, result == hud.score]
            {
                hud.score = score;
                hud.score
            }
            fn restore_shots(hud: &mut Hud)
                ens: [hud.shots_left == old((*hud).shots_left)]
            {
                let before = hud.shots_left;
                hud.shots_left = 0;
                hud.shots_left = before;
            }
            fn read_score(hud: &mut Hud) -> u32
                ens: [result == hud.score]
            { hud.score }
            fn main() {
                let mut hud = Hud { score: 1, shots_left: 4 };
                let alias = &mut hud;
                let score = set_score(alias, 9);
                restore_shots(alias);
                #[assert(score == 9 && hud.score == 9 && hud.shots_left == 4)];
                let current_score = read_score(alias);
                #[assert(current_score == 9)];
            }
            "#;
        let checked = check(source, false);
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        assert_eq!(
            checked.reports[1].write_footprint.writes[0].projections,
            [1]
        );
        let stale = check(
            &source.replace("#[assert(score == 9", "#[assert(score == 1"),
            false,
        );
        assert_eq!(stale.diagnostics.len(), 1, "{:?}", stale.diagnostics);

        let audited = format!(
            "trusted ffi fn observe() effects: [];\n{}",
            source.replace("hud.score = score;", "observe(); hud.score = score;")
        );
        let checked = check(&audited, false);
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        assert!(
            checked
                .runtime_entry_summary()
                .unwrap()
                .assumes_foreign_contracts
        );
    }

    #[test]
    fn trusted_postconditions_supply_caller_bounds_boolean_and_option_facts() {
        let checked = check(
            "
            #[requires(i < a.len())]
            #[ensures(result < a.len())]
            fn bounded(a: &[i32], i: usize) -> usize
            { i }
            #[ensures(result == true)] fn yes() -> bool { true }
            #[ensures(result != None)] fn present() -> Option<i32> { 7 }

            #[requires(i < a.len())]
            fn caller(a: &[i32], i: usize) -> i32
            {
                let j = bounded(a, i);
                let ok = yes();
                #[assert(ok)]
                present().inner();
                a[j]
            }

            #[requires(i < a.len())]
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
        assert_eq!(
            super::verify(caller, &signatures).diagnostics[0].code,
            "HUE-M009"
        );

        let changed = &checked.functions[4];
        let report = super::verify_with_callees(changed, &signatures, false, &trusted);
        assert_eq!(report.diagnostics[0].code, "HUE-M001");
    }

    #[test]
    fn an_unproven_precondition_rejects_a_call_with_postconditions() {
        let checked = check(
            "
            #[requires(i < 3)] #[ensures(result < 3)] fn bounded(i: usize) -> usize { i }
            fn caller(i: usize) -> i32 {
                let items = [7, 8, 9];
                let j = bounded(i);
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
        assert_eq!(report.diagnostics.len(), 1);
        assert_eq!(report.diagnostics[0].code, "HUE-M009");
        assert_eq!(report.diagnostics[0].status.as_deref(), Some("UNPROVEN"));
    }

    #[test]
    fn unproven_assertions_reject_the_function() {
        let result = check("fn f(flag: bool) { #[assert(flag)] }", false);
        assert_eq!(result.diagnostics.len(), 1, "{:#?}", result.diagnostics);
        let error = &result.diagnostics[0];
        assert_eq!(error.code, "HUE-M009");
        assert_eq!(error.status.as_deref(), Some("UNPROVEN"));
        assert_eq!(error.message, "Compile-time assertion cannot be proven");
    }
}

#[cfg(test)]
mod subset_reference_tests;
