//! Optimizer evidence, separate from safety-obligation counts. The verifier
//! supplies an over-approximation of operand ranges at each typed runtime
//! arithmetic site, only consumed for independent proofs, widening over all visits.
//! Ordinary CFG execution covers loops point-by-point. Counted induction
//! validates the complete body and step from a generalized header; header
//! sites are invalidated after a summary. Other summary kinds opt out.
use super::Number;
use crate::{
    diag::Span,
    ir::{self, Expr, ExprKind as E, Function, InstrKind as I, Int, Terminator as T, Type},
    syntax::BinOp,
};
use std::collections::BTreeMap;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArithmeticRangeFact {
    pub span: Span,
    pub op: BinOp,
    pub int: Int,
    pub left_min: i128,
    pub left_max: i128,
    pub right_min: i128,
    pub right_max: i128,
}
impl ArithmeticRangeFact {
    pub(crate) fn valid(&self) -> bool {
        if self.int.bits != 64 {
            return false;
        }
        let (low, high) = self.int.limits();
        matches!(self.op, BinOp::Div | BinOp::Rem)
            && low <= self.left_min
            && self.left_min <= self.left_max
            && self.left_max <= high
            && low <= self.right_min
            && self.right_min <= self.right_max
            && self.right_max <= high
    }
    /// Return the exact narrower ALU domain, if both operands and the
    /// quotient/remainder (including hardware's MIN / -1 trap) fit.
    pub fn narrow_type(&self) -> Option<Int> {
        if !self.valid() { return None; }
        if self.left_min >= 0 && self.right_min > 0
            && self.left_max <= i128::from(u32::MAX)
            && self.right_max <= i128::from(u32::MAX)
        {
            return Some(Int { signed: false, bits: 32 });
        }
        if self.int.signed
            && self.left_min >= i128::from(i32::MIN)
            && self.left_max <= i128::from(i32::MAX)
            && self.right_min >= i128::from(i32::MIN)
            && self.right_max <= i128::from(i32::MAX)
            && (self.right_min > 0 || self.right_max < 0)
            && !(self.left_min == i128::from(i32::MIN)
                && self.right_min <= -1 && self.right_max >= -1)
        {
            return Some(Int { signed: true, bits: 32 });
        }
        None
    }
    /// An exact, positive runtime divisor. Captured only from the actual
    /// verifier's operand values, not from a trusted declaration or a guess.
    pub fn exact_positive_divisor(&self) -> Option<u64> {
        if !self.valid() || self.right_min != self.right_max || self.right_min <= 0 {
            return None;
        }
        u64::try_from(self.right_min).ok()
    }
    fn useful(&self) -> bool {
        self.narrow_type().is_some() || self.exact_positive_divisor().is_some()
    }
    pub(crate) fn key(&self) -> Key {
        key(self.span, self.op, self.int).expect("arithmetic fact validated")
    }
}
pub(crate) type Key = (usize, usize, usize, u8, bool, u8);
fn code(op: BinOp) -> Option<u8> {
    match op {
        BinOp::Div => Some(0),
        BinOp::Rem => Some(1),
        _ => None,
    }
}
pub(crate) fn key(span: Span, op: BinOp, int: Int) -> Option<Key> {
    if int.bits != 64 { return None; }
    Some((
        span.file,
        span.start,
        span.end,
        code(op)?,
        int.signed,
        int.bits,
    ))
}
enum Seen {
    Unseen,
    Invalid,
    Range(ArithmeticRangeFact),
}
pub(crate) struct Observer {
    sites: BTreeMap<Key, Seen>,
    blocks: BTreeMap<usize, Vec<Key>>,
}
impl Observer {
    pub(super) fn may_observe(f: &Function) -> bool {
        if f.signature.type_params != 0 || f.signature.foreign.is_some()
            || f.signature.ffi.is_some() || f.has_staging
            || f.blocks.is_empty() || f.blocks.len() > 128 {
            return false;
        }
        true
    }
    pub(super) fn new(f: &Function) -> Option<Self> {
        if !Self::may_observe(f) {
            return None;
        }
        let mut sites = BTreeMap::new();
        let mut blocks = BTreeMap::new();
        fn walk(expr: &Expr, sites: &mut BTreeMap<Key, Seen>, keys: &mut Vec<Key>) -> Result<(), ()> {
            // The established scalar/relational passes already cover local
            // operands and can turn a remainder into a select or bitmask.
            // Initially supply additional verifier evidence only for memory
            // expressions that those passes cannot model. This preserves
            // the prior stronger transformations and avoids redundant facts.
            fn reads_memory(expr: &Expr) -> bool {
                if matches!(expr.kind, E::Field(..) | E::Index(..) | E::Deref(..)) {
                    return true;
                }
                ir::runtime_children(expr, |child| {
                    if reads_memory(child) { Err(()) } else { Ok(()) }
                }).is_err()
            }
            if let E::Binary(op, ref left, ref right) = expr.kind
                && let Type::Int(int) = expr.ty
                && let Some(k) = key(expr.span, op, int)

            {
                let initial = if reads_memory(left) || reads_memory(right) { Seen::Unseen } else { Seen::Invalid };
                keys.push(k);
                sites.entry(k).and_modify(|s| *s = Seen::Invalid).or_insert(initial);
                if sites.len() > 128 {
                    return Err(());
                }
            }
            ir::runtime_children(expr, |child| walk(child, sites, keys))
        }
        for (id, b) in f.blocks.iter().enumerate() {
            let mut keys = Vec::new();
            for ins in &b.instructions {
                let result = match &ins.kind {
                    I::Live(_, Some(e)) | I::Eval(e) | I::Destroy(e) => walk(e, &mut sites, &mut keys),
                    I::Store { place, value, .. } => {
                        walk(place, &mut sites, &mut keys).ok()?;
                        walk(value, &mut sites, &mut keys)
                    }
                    _ => Ok(()),
                };
                result.ok()?;
            }
            if let T::Branch { condition: e, .. } | T::Return(e) = &b.end {
                walk(e, &mut sites, &mut keys).ok()?;
            }
            if !keys.is_empty() { blocks.insert(id, keys); }
        }
        sites.values().any(|s| matches!(s, Seen::Unseen)).then_some(Self { sites, blocks })
    }
    /// Counted induction checks body and step with an abstract state covering
    /// every iteration. Header entry/backedge/exit observations are not used
    /// as optimizer evidence, even if a later recognition rule admits them.
    pub(super) fn exclude_header(&mut self, block: usize) {
        if let Some(keys) = self.blocks.get(&block) {
            for key in keys {
                if let Some(site) = self.sites.get_mut(key) { *site = Seen::Invalid; }
            }
        }
    }
    pub(super) fn observe(
        &mut self,
        span: Span,
        op: BinOp,
        int: Int,
        left: &Number,
        right: &Number,
    ) {
        let Some(site) = key(span, op, int).and_then(|k| self.sites.get_mut(&k)) else {
            return;
        };
        let fact = ArithmeticRangeFact {
            span,
            op,
            int,
            left_min: left.min,
            left_max: left.max,
            right_min: right.min,
            right_max: right.max,
        };
        if !fact.valid() {
            *site = Seen::Invalid;
            return;
        }
        match site {
            Seen::Unseen => *site = Seen::Range(fact),
            Seen::Invalid => {}
            Seen::Range(old) => {
                old.left_min = old.left_min.min(fact.left_min);
                old.left_max = old.left_max.max(fact.left_max);
                old.right_min = old.right_min.min(fact.right_min);
                old.right_max = old.right_max.max(fact.right_max);
            }
        }
    }
    pub(super) fn finish(self) -> Vec<ArithmeticRangeFact> {
        self.sites
            .into_values()
            .filter_map(|s| match s {
                Seen::Range(f) if f.useful() => Some(f),
                _ => None,
            })
            .collect()
    }
    pub(crate) fn validate_for(f: &Function, facts: &[ArithmeticRangeFact]) -> bool {
        if facts.is_empty() {
            return true;
        }
        if facts.len() > 128 {
            return false;
        }
        let Some(s) = Self::new(f) else { return false };
        let mut previous = None;
        for fact in facts {
            if !fact.useful() {
                return false;
            }
            let k = fact.key();
            if previous.is_some_and(|p| p >= k) || !matches!(s.sites.get(&k), Some(Seen::Unseen)) {
                return false;
            }
            previous = Some(k);
        }
        true
    }
}

