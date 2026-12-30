//! Exact, independently verified same-index mutable scalar slice maps. Uniform
//! scalar subexpressions are evaluated once after a nonempty test. The packed
//! path is a typed expression DAG, not a workload-specific pattern.
use super::{
    Abi, AbiValue, Function, FunctionBuilder, Ieee32, Ieee64, InstBuilder, IntCC, MemFlagsData,
    Module, ObjectModule, Program, Type, Value, types,
};
use crate::{
    ir::{Expr, ExprKind as E, Instr, InstrKind as I, IntBitsOp, Terminator as T},
    syntax::{AssignOp, BinOp},
};
#[derive(Clone, Copy, Eq, PartialEq)]
enum Op {
    Param(usize),
    RecordField(usize, i32),
    Const(u64),
    Load,
    Cast(usize),
    Add(usize, usize),
    Sub(usize, usize),
    Mul(usize, usize),
    Div(usize, usize),
    Rem(usize, usize),
    Neg(usize),
    And(usize, usize),
    Or(usize, usize),
    Xor(usize, usize),
    Shl(usize, u8),
    Shr(usize, u8),
    AShr(usize, u8),
}
#[derive(Clone, Copy, Eq, PartialEq)]
struct Lane {
    bits: u8,
    signed: bool,
    float: bool,
}
#[derive(Clone, Copy, Eq, PartialEq)]
struct Node {
    op: Op,
    lane: Lane,
    uniform: bool,
}
struct Analysis {
    nodes: Vec<Node>,
    locals: Vec<Option<usize>>,
    record_params: Vec<Option<usize>>,
    lane: Lane,
    binder: usize,
}
#[derive(Clone, Copy)]
enum BulkFill {
    ByteValue,
    RepeatedConstant(u8),
}
pub(super) struct Plan {
    nodes: Vec<Node>,
    root: usize,
    lane: Lane,
    reads_destination: bool,
    bulk_fill: Option<BulkFill>,
}
fn bits(t: &Type) -> Option<Lane> {
    match t {
        Type::Int(i) if matches!(i.bits, 8 | 16 | 32 | 64) => Some(Lane {
            bits: i.bits,
            signed: i.signed,
            float: false,
        }),
        Type::CFloat(bits @ (32 | 64)) => Some(Lane {
            bits: *bits,
            signed: false,
            float: true,
        }),
        _ => None,
    }
}
fn local(e: &Expr, id: usize) -> bool {
    matches!(e.kind,E::Local(n)if n==id)
}
fn integer(e: &Expr, n: u128) -> bool {
    matches!(e.kind,E::Int(v)if v==n)
}
fn index(e: &Expr, binder: usize) -> bool {
    matches!(&e.kind,E::Index(a,b)if local(a,0)&&local(b,binder))
}
impl Analysis {
    fn node(&mut self, op: Op, lane: Lane, uniform: bool) -> Option<usize> {
        // Exact-divisor evidence deliberately retains evaluation of a field
        // before masking it to zero and OR'ing a known literal. The record
        // load remains in the uniform DAG; simplify only its resulting value.
        let op = if uniform && !lane.float {
            match op {
                Op::And(a, b) | Op::Or(a, b) | Op::Xor(a, b) => {
                    let constant = |i: usize| match self.nodes[i].op {
                        Op::Const(value) => Some(value),
                        _ => None,
                    };
                    let (left, right) = (constant(a), constant(b));
                    match (op, left, right) {
                        (Op::And(..), Some(0), _) | (Op::And(..), _, Some(0)) => Op::Const(0),
                        (Op::Or(..) | Op::Xor(..), Some(0), _) => return Some(b),
                        (Op::Or(..) | Op::Xor(..), _, Some(0)) => return Some(a),
                        (Op::And(..), Some(x), Some(y)) => Op::Const(x & y),
                        (Op::Or(..), Some(x), Some(y)) => Op::Const(x | y),
                        (Op::Xor(..), Some(x), Some(y)) => Op::Const(x ^ y),
                        _ => op,
                    }
                }
                _ => op,
            }
        } else {
            op
        };
        let node = Node { op, lane, uniform };
        if let Some(i) = self.nodes.iter().position(|n| *n == node) {
            return Some(i);
        }
        if self.nodes.len() >= 64 {
            return None;
        }
        let id = self.nodes.len();
        self.nodes.push(node);
        Some(id)
    }
    fn bind(&mut self, id: usize, value: usize) -> Option<()> {
        let slot = self.locals.get_mut(id)?;
        if slot.is_some() {
            return None;
        }
        *slot = Some(value);
        Some(())
    }
    fn expr(&mut self, e: &Expr) -> Option<usize> {
        let width = bits(&e.ty)?;
        match &e.kind {
            E::Local(id) => {
                let n = *self.locals.get(*id)?.as_ref()?;
                (self.nodes[n].lane == width).then_some(n)
            }
            E::Field(base, index) => {
                let E::Local(id) = base.kind else { return None };
                let param = *self.record_params.get(id)?.as_ref()?;
                let Type::Record(record) = &base.ty else {
                    return None;
                };
                if record.fields.get(*index)?.ty != e.ty {
                    return None;
                }
                let offset =
                    i32::try_from(super::layout::field_offset(&base.ty, *index, e.span).ok()?)
                        .ok()?;
                // The private ABI supplies an initialized caller-owned value
                // copy. The canonical map has no writes/calls/address escapes
                // except the destination element store, so this field is uniform.
                self.node(Op::RecordField(param, offset), width, true)
            }
            E::Int(n) => {
                let n = u64::try_from(*n).ok()?;
                if width.bits < 64 && n >= (1u64 << width.bits) {
                    return None;
                }
                self.node(Op::Const(n), width, true)
            }
            E::Index(..) if width == self.lane && index(e, self.binder) => {
                self.node(Op::Load, width, false)
            }
            E::IntCast(v) => {
                let a = self.expr(v)?;
                let n = self.nodes[a];
                if n.lane == width {
                    return Some(a);
                }
                if n.lane.float || width.float {
                    return None;
                }
                if !n.uniform {
                    return None;
                }
                self.node(Op::Cast(a), width, true)
            }
            E::Neg(v) if width.float || width.signed => {
                let a = self.expr(v)?;
                if self.nodes[a].lane != width {
                    return None;
                }
                self.node(Op::Neg(a), width, self.nodes[a].uniform)
            }
            E::Binary(op, a, b) if a.ty == e.ty && b.ty == e.ty => {
                let a = self.expr(a)?;
                let b = self.expr(b)?;
                let uniform = self.nodes[a].uniform && self.nodes[b].uniform;
                if !uniform && width != self.lane {
                    return None;
                }
                let op = match op {
                    BinOp::Add => Op::Add(a, b),
                    BinOp::Sub => Op::Sub(a, b),
                    BinOp::Mul => Op::Mul(a, b),
                    BinOp::Div if width.float => Op::Div(a, b),
                    BinOp::Div | BinOp::Rem
                        if width.signed
                            && !width.float
                            && matches!(self.nodes[b].op, Op::Const(k) if k.is_power_of_two() && k < (1u64 << (width.bits - 1))) =>
                    {
                        let Op::Const(k) = self.nodes[b].op else {
                            return None;
                        };
                        if !k.is_power_of_two() || k >= (1u64 << (width.bits - 1)) {
                            return None;
                        }
                        let shift = k.trailing_zeros() as u8;
                        // Signed truncation toward zero: add a bias only to
                        // negative lanes, then arithmetic right shift. Bias
                        // cannot overflow, and quotient*k is representable.
                        let sign =
                            self.node(Op::AShr(a, width.bits - 1), width, self.nodes[a].uniform)?;
                        let mask = self.node(Op::Const(k - 1), width, true)?;
                        let bias = self.node(Op::And(sign, mask), width, self.nodes[a].uniform)?;
                        let adjusted = self.node(Op::Add(a, bias), width, self.nodes[a].uniform)?;
                        if *op == BinOp::Div {
                            Op::AShr(adjusted, shift)
                        } else {
                            let q =
                                self.node(Op::AShr(adjusted, shift), width, self.nodes[a].uniform)?;
                            let scaled =
                                self.node(Op::Shl(q, shift), width, self.nodes[a].uniform)?;
                            Op::Sub(a, scaled)
                        }
                    }
                    BinOp::Div | BinOp::Rem
                        if !width.float
                            && !width.signed
                            && matches!(self.nodes[b].op, Op::Const(k) if k.is_power_of_two()) =>
                    {
                        let Op::Const(k) = self.nodes[b].op else {
                            return None;
                        };
                        if !k.is_power_of_two() {
                            return None;
                        }
                        if *op == BinOp::Div {
                            Op::Shr(a, k.trailing_zeros() as u8)
                        } else {
                            let mask = self.node(Op::Const(k - 1), width, true)?;
                            Op::And(a, mask)
                        }
                    }
                    // Preserve the specialized power-of-two cases above. Only
                    // independently verified uniform division/remainder can use
                    // one scalar operation on the original nonempty path.
                    BinOp::Div if uniform && !width.float => Op::Div(a, b),
                    BinOp::Rem if uniform && !width.float => Op::Rem(a, b),
                    _ => return None,
                };
                self.node(op, width, uniform)
            }
            E::IntBits(op, a, b) if !width.float => {
                let a = self.expr(a)?;
                let b = self.expr(b)?;
                let uniform = self.nodes[a].uniform && self.nodes[b].uniform;
                if !uniform && width != self.lane {
                    return None;
                }
                let op = match op {
                    IntBitsOp::And | IntBitsOp::Or | IntBitsOp::Xor
                        if self.nodes[a].lane == width && self.nodes[b].lane == width =>
                    {
                        match op {
                            IntBitsOp::And => Op::And(a, b),
                            IntBitsOp::Or => Op::Or(a, b),
                            _ => Op::Xor(a, b),
                        }
                    }
                    IntBitsOp::Shl | IntBitsOp::Shr if !width.signed => {
                        let Op::Const(n) = self.nodes[b].op else {
                            return None;
                        };
                        if n >= u64::from(width.bits) || self.nodes[a].lane != width {
                            return None;
                        }
                        if *op == IntBitsOp::Shl {
                            Op::Shl(a, n as u8)
                        } else {
                            Op::Shr(a, n as u8)
                        }
                    }
                    _ => return None,
                };
                self.node(op, width, uniform)
            }
            _ => None,
        }
    }
    fn live(
        &mut self,
        instr: &Instr,
        uniform: bool,
        reserved: &[usize],
        params: usize,
    ) -> Option<()> {
        let I::Live(id, Some(e)) = &instr.kind else {
            return None;
        };
        if *id < params || reserved.contains(id) {
            return None;
        }
        let v = self.expr(e)?;
        if uniform && !self.nodes[v].uniform {
            return None;
        }
        self.bind(*id, v)
    }
}
pub(super) fn eligible(program: &Program<'_>, f: &Function, abi: &Abi) -> Option<Plan> {
    if program.instrument_trust
        || program.origin(f.id) != f.id
        || !program.check.summaries.get(f.id)?.independently_verified()
        || f.signature.foreign.is_some()
        || f.signature.ffi.is_some()
        || f.signature.type_params != 0
        || !f.callees.is_empty()
        || !f.address_taken.is_empty()
        || f.signature.ret != Type::Unit
        || !matches!(abi.result, AbiValue::Unit)
    {
        return None;
    }
    let params = &f.signature.params;
    if !(1..=5).contains(&params.len())
        || abi.params.len() != params.len()
        || !matches!(abi.params[0], AbiValue::Pair)
        || !abi.params[1..]
            .iter()
            .all(|v| matches!(v, AbiValue::Scalar(_) | AbiValue::Indirect(_)))
    {
        return None;
    }
    let Type::Ptr {
        mutable: true,
        inner,
    } = &params[0].ty
    else {
        return None;
    };
    let Type::Slice(elem) = inner.as_ref() else {
        return None;
    };
    let lane = bits(elem)?;
    let [entry, head, body, step, exit, done] = f.blocks.as_slice() else {
        return None;
    };
    if entry.end != T::Goto(1)
        || body.end != T::Goto(3)
        || step.end != T::Goto(1)
        || exit.end != T::Goto(5)
        || !exit.instructions.is_empty()
        || !done.instructions.is_empty()
        || !matches!(&done.end, T::Return(Expr { kind: E::Unit, .. }))
    {
        return None;
    }
    let [prefix @ .., start, limit] = entry.instructions.as_slice() else {
        return None;
    };
    let I::Live(i, Some(zero)) = &start.kind else {
        return None;
    };
    let I::Live(end, Some(len)) = &limit.kind else {
        return None;
    };
    if zero.ty != Type::USIZE || !integer(zero, 0) || !matches!(&len.kind,E::Len(v)if local(v,0)) {
        return None;
    }
    let [bind] = head.instructions.as_slice() else {
        return None;
    };
    let I::Live(binder, Some(e)) = &bind.kind else {
        return None;
    };
    if !local(e, *i) {
        return None;
    }
    let T::Branch {
        condition,
        yes: 2,
        no: 4,
    } = &head.end
    else {
        return None;
    };
    if !matches!(&condition.kind,E::Binary(BinOp::Lt,a,b)if local(a,*i)&&local(b,*end)) {
        return None;
    }
    let [inc] = step.instructions.as_slice() else {
        return None;
    };
    if !matches!(&inc.kind,I::Store{place,value,op:AssignOp::Add}if local(place,*i)&&integer(value,1))
    {
        return None;
    }
    let reserved = [*i, *end, *binder];
    if reserved
        .iter()
        .enumerate()
        .any(|(j, &id)| id < params.len() || id >= f.locals.len() || reserved[..j].contains(&id))
    {
        return None;
    }
    let mut a = Analysis {
        nodes: vec![],
        locals: vec![None; f.locals.len()],
        record_params: vec![None; f.locals.len()],
        lane,
        binder: *binder,
    };
    for (id, p) in params.iter().enumerate().skip(1) {
        match abi.params[id] {
            AbiValue::Scalar(_) => {
                let width = bits(&p.ty)?;
                let n = a.node(Op::Param(id + 1), width, true)?;
                a.bind(id, n)?;
            }
            AbiValue::Indirect(layout) => {
                let Type::Record(record) = &p.ty else {
                    return None;
                };
                if layout.size > 128
                    || record.unit_enum
                    || record.enum_payloads.is_some()
                    || record.enum_variant.is_some()
                    || record.prefix.is_some()
                    || record.scheduled_task
                    || !p.ty.is_copy()
                    || !record.fields.iter().all(|f| bits(&f.ty).is_some())
                {
                    return None;
                }
                a.record_params[id] = Some(id + 1);
            }
            _ => return None,
        }
    }
    for ins in prefix {
        // A proved exact value can leave the original field read as Eval.
        // The private aggregate parameter is fully initialized by value;
        // its read is total and nonvolatile, including on the zero-length edge.
        if let I::Eval(e) = &ins.kind
            && matches!(&e.kind, E::Field(base,_) if matches!(base.kind,E::Local(id) if a.record_params.get(id).is_some_and(Option::is_some)))
        {
            let value = a.expr(e)?;
            if !a.nodes[value].uniform {
                return None;
            }
        } else {
            a.live(ins, true, &reserved, params.len())?;
        }
    }
    let (store, rest) = body.instructions.split_last()?;
    for ins in rest {
        a.live(ins, false, &reserved, params.len())?;
    }
    let I::Store {
        place,
        value,
        op: AssignOp::Set,
    } = &store.kind
    else {
        return None;
    };
    if place.ty != **elem || value.ty != **elem || !index(place, *binder) {
        return None;
    }
    let root = a.expr(value)?;
    let reads_destination = a.nodes.iter().any(|n| matches!(n.op, Op::Load));
    // A uniform root with no varying nodes is a write-only fill, not a
    // read/modify/write map. No unnecessary source load, including guard tails.
    if a.nodes[root].uniform == reads_destination {
        return None;
    }
    let hosted = program.check.project.target == crate::resolve::TargetKind::Hosted
        && !program.check.project.ape
        && program.check.project.firmware.is_none();
    let bulk_fill = if reads_destination || !hosted {
        None
    } else if lane.bits == 8 {
        Some(BulkFill::ByteValue)
    } else if !lane.float
        && let Some(value) = integer_constant_bits(&a.nodes, root)
    {
        let bytes = value.to_le_bytes();
        // Repeated byte patterns are endian-independent. No numeric conversion
        // or inference about a dynamic value is used.
        bytes[..usize::from(lane.bits / 8)]
            .iter()
            .all(|&b| b == bytes[0])
            .then_some(BulkFill::RepeatedConstant(bytes[0]))
    } else {
        None
    };
    Some(Plan {
        nodes: a.nodes,
        root,
        lane,
        reads_destination,
        bulk_fill,
    })
}
// This only reads exact integer literals and unary negation of literals.
// The accepted loop is independently verified, and lowering still evaluates
// the original scalar DAG; this does not waive signed-overflow semantics.
fn integer_constant_bits(nodes: &[Node], root: usize) -> Option<u64> {
    match nodes[root].op {
        Op::Const(value) => Some(value),
        Op::Neg(source) if !nodes[root].lane.float => {
            integer_constant_bits(nodes, source).map(u64::wrapping_neg)
        }
        _ => None,
    }
}
fn scalar(lane: Lane) -> types::Type {
    match (lane.float, lane.bits) {
        (true, 32) => types::F32,
        (true, 64) => types::F64,
        (false, 8) => types::I8,
        (false, 16) => types::I16,
        (false, 32) => types::I32,
        (false, 64) => types::I64,
        _ => unreachable!(),
    }
}
fn packed(lane: Lane) -> types::Type {
    match (lane.float, lane.bits) {
        (true, 32) => types::F32X4,
        (true, 64) => types::F64X2,
        (false, 8) => types::I8X16,
        (false, 16) => types::I16X8,
        (false, 32) => types::I32X4,
        (false, 64) => types::I64X2,
        _ => unreachable!(),
    }
}
fn emit(
    builder: &mut FunctionBuilder<'_>,
    n: Node,
    nodes: &[Node],
    values: &[Option<Value>],
    params: &[Value],
    load: Option<Value>,
) -> Value {
    let at = |i: usize| values[i].expect("topologically earlier scalar-map node");
    match n.op {
        Op::Param(i) => params[i],
        Op::RecordField(i, offset) => {
            builder
                .ins()
                .load(scalar(n.lane), MemFlagsData::new(), params[i], offset)
        }
        Op::Const(x) if n.lane.float && n.lane.bits == 32 => {
            builder.ins().f32const(Ieee32::with_bits(x as u32))
        }
        Op::Const(x) if n.lane.float => builder.ins().f64const(Ieee64::with_bits(x)),
        Op::Const(x) => builder.ins().iconst(scalar(n.lane), x as i64),
        Op::Load => load.expect("packed/scalar current element"),
        Op::Cast(i) => {
            let v = at(i);
            if nodes[i].lane.bits < n.lane.bits {
                if nodes[i].lane.signed {
                    builder.ins().sextend(scalar(n.lane), v)
                } else {
                    builder.ins().uextend(scalar(n.lane), v)
                }
            } else if nodes[i].lane.bits > n.lane.bits {
                builder.ins().ireduce(scalar(n.lane), v)
            } else {
                v
            }
        }
        Op::Add(a, b) if n.lane.float => builder.ins().fadd(at(a), at(b)),
        Op::Sub(a, b) if n.lane.float => builder.ins().fsub(at(a), at(b)),
        Op::Mul(a, b) if n.lane.float => builder.ins().fmul(at(a), at(b)),
        Op::Div(a, b) if n.lane.float => builder.ins().fdiv(at(a), at(b)),
        Op::Div(a, b) if n.lane.signed => builder.ins().sdiv(at(a), at(b)),
        Op::Div(a, b) => builder.ins().udiv(at(a), at(b)),
        Op::Rem(a, b) if n.lane.signed => builder.ins().srem(at(a), at(b)),
        Op::Rem(a, b) => builder.ins().urem(at(a), at(b)),
        Op::Neg(a) if n.lane.float => builder.ins().fneg(at(a)),
        Op::Neg(a) => builder.ins().ineg(at(a)),
        Op::Add(a, b) => builder.ins().iadd(at(a), at(b)),
        Op::Sub(a, b) => builder.ins().isub(at(a), at(b)),
        Op::Mul(a, b) if builder.func.dfg.value_type(at(a)) == types::I8X16 => {
            super::packed_byte_product(builder, at(a), at(b))
        }
        Op::Mul(a, b) => builder.ins().imul(at(a), at(b)),
        Op::And(a, b) => builder.ins().band(at(a), at(b)),
        Op::Or(a, b) => builder.ins().bor(at(a), at(b)),
        Op::Xor(a, b) => builder.ins().bxor(at(a), at(b)),
        Op::Shl(a, n) => builder.ins().ishl_imm_u(at(a), i64::from(n)),
        Op::Shr(a, n) => builder.ins().ushr_imm_u(at(a), i64::from(n)),
        Op::AShr(a, n) => builder.ins().sshr_imm_u(at(a), i64::from(n)),
    }
}
// Compose the same exact uniform-bit transform used for flat record maps.
// Scalar map uniform values were evaluated only after the nonempty guard;
// derived masks likewise must not speculate any uniform calculation.
fn affine_bit_masks(
    builder: &mut FunctionBuilder<'_>,
    plan: &Plan,
    uniform: &[Option<Value>],
) -> Vec<Option<(usize, Value, Value)>> {
    let mut result = vec![None; plan.nodes.len()];
    if plan.lane.float || !plan.reads_destination {
        return result;
    }
    let mut pending = vec![plan.root];
    let mut visited = vec![false; plan.nodes.len()];
    while let Some(id) = pending.pop() {
        if plan.nodes[id].uniform || std::mem::replace(&mut visited[id], true) {
            continue;
        }
        let mut base = id;
        let mut chain = Vec::new();
        loop {
            let op = plan.nodes[base].op;
            let (mut a, mut b) = match op {
                Op::And(a, b) | Op::Or(a, b) | Op::Xor(a, b) => (a, b),
                _ => break,
            };
            if plan.nodes[base].lane != plan.lane {
                break;
            }
            if plan.nodes[a].uniform {
                std::mem::swap(&mut a, &mut b);
            }
            if plan.nodes[a].uniform
                || !plan.nodes[b].uniform
                || plan.nodes[a].lane != plan.lane
                || plan.nodes[b].lane != plan.lane
            {
                break;
            }
            let Some(mask) = uniform[b] else {
                break;
            };
            chain.push((op, mask));
            base = a;
        }
        if chain.len() < 3 {
            match plan.nodes[id].op {
                Op::Cast(a) | Op::Neg(a) | Op::Shl(a, _) | Op::Shr(a, _) | Op::AShr(a, _) => {
                    pending.push(a)
                }
                Op::Add(a, b)
                | Op::Sub(a, b)
                | Op::Mul(a, b)
                | Op::Div(a, b)
                | Op::Rem(a, b)
                | Op::And(a, b)
                | Op::Or(a, b)
                | Op::Xor(a, b) => pending.extend([a, b]),
                _ => {}
            }
            continue;
        }
        pending.push(base);
        let mut keep = builder.ins().iconst(scalar(plan.lane), -1);
        let mut flip = builder.ins().iconst(scalar(plan.lane), 0);
        for (op, mask) in chain.into_iter().rev() {
            match op {
                Op::And(..) => {
                    keep = builder.ins().band(keep, mask);
                    flip = builder.ins().band(flip, mask);
                }
                Op::Or(..) => {
                    let inverse = builder.ins().bnot(mask);
                    keep = builder.ins().band(keep, inverse);
                    flip = builder.ins().bor(flip, mask);
                }
                Op::Xor(..) => flip = builder.ins().bxor(flip, mask),
                _ => unreachable!("checked bit operation"),
            }
        }
        result[id] = Some((
            base,
            builder.ins().splat(packed(plan.lane), keep),
            builder.ins().splat(packed(plan.lane), flip),
        ));
    }
    result
}
// Emit only packed nodes still reachable after a verified affine substitution.
// Uniform scalar expressions and the scalar tail retain their original evaluation.
fn packed_live_nodes(plan: &Plan, affine: &[Option<(usize, Value, Value)>]) -> Vec<bool> {
    let mut live = vec![false; plan.nodes.len()];
    let mut pending = vec![plan.root];
    while let Some(id) = pending.pop() {
        if std::mem::replace(&mut live[id], true) || plan.nodes[id].uniform {
            continue;
        }
        if let Some((base, _, _)) = affine[id] {
            pending.push(base);
            continue;
        }
        match plan.nodes[id].op {
            Op::Cast(a) | Op::Neg(a) | Op::Shl(a, _) | Op::Shr(a, _) | Op::AShr(a, _) => pending.push(a),
            Op::Add(a, b) | Op::Sub(a, b) | Op::Mul(a, b) | Op::Div(a, b) | Op::Rem(a, b)
            | Op::And(a, b) | Op::Or(a, b) | Op::Xor(a, b) => pending.extend([a, b]),
            _ => {}
        }
    }
    live
}
// Exact upper bounds from the independently verified, typed scalar DAG.
// Fall back to the full unsigned lane range whenever a calculation might
// wrap, or its value depends on an unavailable signed or floating-point fact.
fn narrow_products(plan: &Plan) -> Vec<bool> {
    let mut result = vec![false; plan.nodes.len()];
    if plan.lane.float || plan.lane.signed || !matches!(plan.lane.bits, 8 | 32 | 64) {
        return result;
    }
    let mut upper: Vec<Option<u64>> = Vec::with_capacity(plan.nodes.len());
    for (id, n) in plan.nodes.iter().enumerate() {
        if n.lane.signed || n.lane.float {
            upper.push(None);
            continue;
        }
        let max = u64::MAX >> (64 - n.lane.bits);
        let pair = |a: usize, b: usize| Some((upper[a]?, upper[b]?));
        let bound = match n.op {
            Op::Const(value) => Some(value & max),
            Op::Cast(a) => upper[a].map(|v| v.min(max)),
            Op::And(a, b) => pair(a, b).map(|(x, y)| x.min(y)),
            Op::Shr(a, n) => upper[a].map(|v| v >> n),
            Op::Add(a, b) => pair(a, b).and_then(|(x, y)| x.checked_add(y)),
            Op::Mul(a, b) => {
                let narrow_max = match n.lane.bits {
                    32 => Some(i16::MAX as u64),
                    64 => Some(u32::MAX as u64),
                    _ => None,
                };
                let exact_byte_product = n.lane.bits == 8
                    && plan.nodes[a].uniform != plan.nodes[b].uniform
                    && pair(a, b).is_some_and(|(x, y)| x.checked_mul(y).is_some_and(|v| v <= u8::MAX as u64));
                if !n.uniform && (exact_byte_product || narrow_max.is_some_and(|max| {
                    pair(a, b).is_some_and(|(x, y)| x <= max && y <= max)
                })) {
                    result[id] = true;
                }
                pair(a, b).and_then(|(x, y)| x.checked_mul(y))
            }
            _ => None,
        };
        upper.push(Some(bound.filter(|v| *v <= max).unwrap_or(max)));
    }
    result
}
// For two nonnegative 15-bit values in each u32 lane, reinterpret the lane
// as (value, 0) signed i16 lanes. Widened pairwise dot equals the exact u32
// product, and x64 selects PMADDWD rather than the costlier PMULLD.
pub(super) fn emit_narrow_product(builder: &mut FunctionBuilder<'_>, a: Value, b: Value) -> Value {
    let flags = MemFlagsData::new().with_endianness(super::ir::Endianness::Little);
    let a = builder.ins().bitcast(types::I16X8, flags, a);
    let b = builder.ins().bitcast(types::I16X8, flags, b);
    let alo = builder.ins().swiden_low(a);
    let blo = builder.ins().swiden_low(b);
    let ahi = builder.ins().swiden_high(a);
    let bhi = builder.ins().swiden_high(b);
    let lo = builder.ins().imul(alo, blo);
    let hi = builder.ins().imul(ahi, bhi);
    builder.ins().iadd_pairwise(lo, hi)
}
// Compact the low dword from each independently proven u64 lane, then
// widen and multiply. Local x64's extmul-low rule can use one PMULUDQ
// instead of decomposing each full qword into three partial products.
pub(super) fn compact_dwords(builder: &mut FunctionBuilder<'_>, v: Value, high: bool) -> Value {
    let flags = MemFlagsData::new().with_endianness(super::ir::Endianness::Little);
    let imm = builder.func.dfg.immediates.push(super::ir::ConstantData::from(
        if high {
            vec![4, 5, 6, 7, 12, 13, 14, 15, 4, 5, 6, 7, 12, 13, 14, 15]
        } else {
            vec![0, 1, 2, 3, 8, 9, 10, 11, 0, 1, 2, 3, 8, 9, 10, 11]
        },
    ));
    let bytes = builder.ins().bitcast(types::I8X16, flags, v);
    let reordered = builder.ins().shuffle(bytes, bytes, imm);
    builder.ins().bitcast(types::I32X4, flags, reordered)
}
// Compaction observes only the selected 32 bits. Do not retain a full
// qword mask whose low dword is all ones, or an exact 32-bit right shift.
fn dword_source(plan: &Plan, mut id: usize) -> (usize, bool) {
    while let Op::And(a, b) = plan.nodes[id].op {
        if matches!(plan.nodes[a].op, Op::Const(mask) if mask & u32::MAX as u64 == u32::MAX as u64) {
            id = b;
        } else if matches!(plan.nodes[b].op, Op::Const(mask) if mask & u32::MAX as u64 == u32::MAX as u64) {
            id = a;
        } else {
            break;
        }
    }
    if let Op::Shr(source, 32) = plan.nodes[id].op {
        (source, true)
    } else {
        (id, false)
    }
}
pub(super) fn lower(builder: &mut FunctionBuilder<'_>, plan: Plan, module: &ObjectModule) {
    let entry = builder.create_block();
    let prepare = builder.create_block();
    let finish = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);
    let params = builder.block_params(entry).to_vec();
    let (base, len) = (params[0], params[1]);
    let empty = builder.ins().icmp_imm_u(IntCC::Equal, len, 0);
    builder.ins().brif(empty, finish, &[], prepare, &[]);
    builder.switch_to_block(prepare);
    builder.seal_block(prepare);
    let mut uniform = vec![None; plan.nodes.len()];
    for (i, &n) in plan.nodes.iter().enumerate() {
        if n.uniform {
            uniform[i] = Some(emit(builder, n, &plan.nodes, &uniform, &params, None));
        }
    }
    // A hosted large byte fill has exactly the semantics of memset. Keep
    // short arrays and freestanding projects on the independently verified SIMD path.
    if let Some(fill) = plan.bulk_fill {
        let bulk = builder.create_block();
        let packed_path = builder.create_block();
        let bytes = u64::from(plan.lane.bits / 8);
        let large =
            builder
                .ins()
                .icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, len, (512 / bytes) as i64);
        // Use the original exact SIMD path if the machine byte count would
        // overflow. This is a lowering selection, not a new failure or trap.
        let use_bulk = if bytes == 1 {
            large
        } else {
            let max = builder.ins().iconst(types::I64, (u64::MAX / bytes) as i64);
            let representable = builder.ins().icmp(IntCC::UnsignedLessThanOrEqual, len, max);
            builder.ins().band(large, representable)
        };
        builder.ins().brif(use_bulk, bulk, &[], packed_path, &[]);
        builder.switch_to_block(bulk);
        builder.seal_block(bulk);
        let value = match fill {
            BulkFill::ByteValue => uniform[plan.root].unwrap(),
            BulkFill::RepeatedConstant(byte) => builder.ins().iconst(types::I8, i64::from(byte)),
        };
        let count = if bytes == 1 {
            len
        } else {
            builder.ins().ishl_imm_u(len, bytes.trailing_zeros() as i64)
        };
        builder.call_memset(module.target_config(), base, value, count);
        builder.ins().jump(finish, &[]);
        builder.switch_to_block(packed_path);
        builder.seal_block(packed_path);
    }
    let affine = affine_bit_masks(builder, &plan, &uniform);
    let packed_live = packed_live_nodes(&plan, &affine);
    let narrow = narrow_products(&plan);
    let mut wide = vec![None; plan.nodes.len()];
    for (i, &n) in plan.nodes.iter().enumerate() {
        if packed_live[i] && n.uniform && n.lane == plan.lane {
            wide[i] = Some(builder.ins().splat(packed(plan.lane), uniform[i].unwrap()));
        }
    }
    let mut narrow_uniform = vec![None; plan.nodes.len()];
    if plan.lane.bits == 64 && !plan.lane.signed && !plan.lane.float {
        for (id, &n) in plan.nodes.iter().enumerate() {
            if narrow[id] && packed_live[id] {
                let Op::Mul(a, b) = n.op else { unreachable!("checked narrow product") };
                for operand in [a, b] {
                    if plan.nodes[operand].uniform && narrow_uniform[operand].is_none() {
                        // Preserve the same compact vector shape for both operands.
                        // A direct i32 splat is rewritten into a widened i64 splat
                        // by Cranelift before x64 extmul matching, losing PMULUDQ.
                        let (source, high) = dword_source(&plan, operand);
                        let source_vec = wide[source].unwrap_or_else(|| {
                            builder.ins().splat(packed(plan.lane), uniform[source].unwrap())
                        });
                        narrow_uniform[operand] = Some(compact_dwords(builder, source_vec, high));
                    }
                }
            }
        }
    }
    // A word containing two unsigned bytes can multiply by one small,
    // uniform coefficient without cross-lane carry only when both byte
    // products fit exactly in eight bits. The DAG bound establishes that.
    if plan.lane.bits == 8 && !plan.lane.signed && !plan.lane.float {
        for (id, &n) in plan.nodes.iter().enumerate() {
            if narrow[id] && packed_live[id] {
                let Op::Mul(a, b) = n.op else { unreachable!("checked byte product") };
                let coefficient = if plan.nodes[a].uniform { a } else { b };
                if narrow_uniform[coefficient].is_none() {
                    let word = builder.ins().uextend(types::I16, uniform[coefficient].unwrap());
                    narrow_uniform[coefficient] = Some(builder.ins().splat(types::I16X8, word));
                }
            }
        }
    }
    let bytes = i64::from(plan.lane.bits / 8);
    let lanes = 16 / bytes;
    let mut index = builder.ins().iconst(types::I64, 0);
    for (groups, width, ty, constants) in [
        (4, lanes, packed(plan.lane), &wide),
        (1, lanes, packed(plan.lane), &wide),
        (1, 1, scalar(plan.lane), &uniform),
    ] {
        let stride = groups * width;
        let end = if stride == 1 {
            len
        } else {
            builder.ins().band_imm_s(len, -stride)
        };
        let head = builder.create_block();
        let body = builder.create_block();
        let done = builder.create_block();
        let i = builder.append_block_param(head, types::I64);
        builder.ins().jump(head, &[index.into()]);
        builder.switch_to_block(head);
        let active = builder.ins().icmp(IntCC::UnsignedLessThan, i, end);
        builder.ins().brif(active, body, &[], done, &[]);
        builder.switch_to_block(body);
        builder.seal_block(body);
        let pos = builder.ins().ishl_imm_u(i, bytes.trailing_zeros() as i64);
        let addr = builder.ins().iadd(base, pos);
        for group in 0..groups {
            let offset = (group * width * bytes) as i32;
            let old = if plan.reads_destination {
                Some(builder.ins().load(ty, MemFlagsData::new(), addr, offset))
            } else {
                None
            };
            let mut values = constants.to_vec();
            for (j, &n) in plan.nodes.iter().enumerate() {
                if !n.uniform && (width == 1 || packed_live[j]) {
                    if width != 1
                        && let Some((source, keep, flip)) = affine[j]
                    {
                        let input = values[source].expect("earlier affine base");
                        let kept = builder.ins().band(input, keep);
                        values[j] = Some(builder.ins().bxor(kept, flip));
                    } else if width != 1 && narrow[j] {
                        let Op::Mul(a, b) = n.op else { unreachable!("checked narrow product") };
                        values[j] = Some(if plan.lane.bits == 8 {
                            let (coefficient, input) = if plan.nodes[a].uniform { (a, b) } else { (b, a) };
                            let flags = MemFlagsData::new().with_endianness(super::ir::Endianness::Little);
                            let paired = builder.ins().bitcast(types::I16X8, flags, values[input].unwrap());
                            let product = builder.ins().imul(paired, narrow_uniform[coefficient].unwrap());
                            builder.ins().bitcast(types::I8X16, flags, product)
                        } else if plan.lane.bits == 32 {
                            emit_narrow_product(builder, values[a].unwrap(), values[b].unwrap())
                        } else {
                            let low_a = narrow_uniform[a].unwrap_or_else(|| {
                                let (source, high) = dword_source(&plan, a);
                                let (input, high) = match values[source] {
                                    Some(value) => (value, high),
                                    None => (values[a].unwrap(), false),
                                };
                                compact_dwords(builder, input, high)
                            });
                            let low_b = narrow_uniform[b].unwrap_or_else(|| {
                                let (source, high) = dword_source(&plan, b);
                                let (input, high) = match values[source] {
                                    Some(value) => (value, high),
                                    None => (values[b].unwrap(), false),
                                };
                                compact_dwords(builder, input, high)
                            });
                            let wide_a = builder.ins().uwiden_low(low_a);
                            let wide_b = builder.ins().uwiden_low(low_b);
                            builder.ins().imul(wide_a, wide_b)
                        });
                    } else {
                        values[j] = Some(emit(builder, n, &plan.nodes, &values, &params, old));
                    }
                }
            }
            builder.ins().store(
                MemFlagsData::new(),
                values[plan.root].unwrap(),
                addr,
                offset,
            );
        }
        let next = builder.ins().iadd_imm_u(i, stride);
        builder.ins().jump(head, &[next.into()]);
        builder.seal_block(head);
        builder.switch_to_block(done);
        builder.seal_block(done);
        index = i;
    }
    builder.ins().jump(finish, &[]);
    builder.switch_to_block(finish);
    builder.seal_block(finish);
    builder.ins().return_(&[]);
}
