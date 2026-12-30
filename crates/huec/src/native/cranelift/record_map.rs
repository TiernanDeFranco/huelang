//! Verified independent 2-4-field floating-point and unsigned integer record maps. Native-width iterations are packed
//! transversely, preserving expression order and exact source/destination strides.
use super::{
    Function, FunctionBuilder, Ieee32, Ieee64, InstBuilder, IntCC, MemFlagsData, Program, Type,
    Value, types,
};
use crate::{
    ir::{Expr, ExprKind as E, InstrKind as I, IntBitsOp, MemoryPredicate, Terminator as T},
    syntax::{AssignOp, BinOp},
};
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lane {
    F32,
    F64,
    U8,
    U16,
    U32,
    U64,
}
impl Lane {
    fn hue(self) -> Type {
        match self {
            Self::F32 => Type::CFloat(32),
            Self::F64 => Type::CFloat(64),
            Self::U8 | Self::U16 | Self::U32 | Self::U64 => Type::Int(crate::ir::Int {
                signed: false,
                bits: (self.bytes() * 8) as u8,
            }),
        }
    }
    fn scalar(self) -> types::Type {
        match self {
            Self::F32 => types::F32,
            Self::F64 => types::F64,
            Self::U8 => types::I8,
            Self::U16 => types::I16,
            Self::U32 => types::I32,
            Self::U64 => types::I64,
        }
    }
    fn vector(self) -> types::Type {
        match self {
            Self::F32 => types::F32X4,
            Self::F64 => types::F64X2,
            Self::U8 => types::I8X16,
            Self::U16 => types::I16X8,
            Self::U32 => types::I32X4,
            Self::U64 => types::I64X2,
        }
    }
    fn bytes(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::U16 => 2,
            Self::F32 | Self::U32 => 4,
            Self::F64 | Self::U64 => 8,
        }
    }
    fn integer(self) -> bool {
        matches!(self, Self::U8 | Self::U16 | Self::U32 | Self::U64)
    }
    fn lanes(self) -> usize {
        16 / self.bytes()
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Param(u32),
    ParamScalar,
    Input(usize),
    Const(u64),
    Neg(usize),
    Binary(BinOp, usize, usize),
    Bits(IntBitsOp, usize, usize),
    Shift(IntBitsOp, usize, u8),
}
#[derive(Clone, Copy)]
struct Node {
    kind: Kind,
    uniform: bool,
}
#[derive(Clone, Copy)]
enum Ref {
    Parent(u32),
    Input(usize, usize),
    Scalar(usize),
}
pub(super) struct Plan {
    nodes: Vec<Node>,
    outputs: Vec<usize>,
    input_fields: Vec<usize>,
    has_uniform: bool,
    input_views: Vec<usize>,
    view_count: usize,
    lane: Lane,
    byte_repeat_shuffle: bool,
    affine_bits: Vec<Option<(usize, Value, Value)>>,
    no_carry_bytes: Vec<Option<(usize, Value)>>,
    narrow_products: Vec<bool>,
    narrow_uniform: Vec<Option<Value>>,
}
struct Analysis {
    lane: Lane,
    nodes: Vec<Node>,
    locals: Vec<Option<Ref>>,
}
fn local(e: &Expr, id: usize) -> bool {
    matches!(e.kind,E::Local(n) if n==id)
}
fn integer(e: &Expr, n: u128) -> bool {
    matches!(e.kind,E::Int(x) if x==n)
}
fn index(e: &Expr, base: usize, at: usize) -> bool {
    matches!(&e.kind,E::Index(a,b) if local(a,base)&&local(b,at))
}
impl Analysis {
    fn node(&mut self, kind: Kind, uniform: bool) -> Option<Ref> {
        // Deduplicate pure values (not algebraically different operations).
        if let Some(id) = self
            .nodes
            .iter()
            .position(|n| n.kind == kind && n.uniform == uniform)
        {
            return Some(Ref::Scalar(id));
        }
        if self.nodes.len() >= 256 {
            return None;
        }
        let id = self.nodes.len();
        self.nodes.push(Node { kind, uniform });
        Some(Ref::Scalar(id))
    }
    fn scalar(&mut self, e: &Expr) -> Option<usize> {
        if e.ty != self.lane.hue() {
            return None;
        }
        match self.expr(e)? {
            Ref::Scalar(n) => Some(n),
            _ => None,
        }
    }
    fn expr(&mut self, e: &Expr) -> Option<Ref> {
        match &e.kind {
            E::Local(id) => *self.locals.get(*id)?,
            E::Int(bits) if e.ty == self.lane.hue() => {
                let bits = u64::try_from(*bits).ok()?;
                if self.lane.bytes() < 8 && bits >= 1u64 << (self.lane.bytes() * 8) {
                    return None;
                }
                self.node(Kind::Const(bits), true)
            }
            E::Field(base, k) => {
                let Type::Record(record) = &base.ty else {
                    return None;
                };
                if !record.invariants.is_empty() || record.enum_payloads.is_some() {
                    return None;
                }
                let value = self.expr(base)?;
                match value {
                    Ref::Parent(offset) => {
                        let offset = offset
                            .checked_add(super::layout::field_offset(&base.ty, *k, e.span).ok()?)?;
                        if e.ty == self.lane.hue() {
                            self.node(Kind::Param(offset), true)
                        } else if matches!(e.ty, Type::Record(_)) {
                            Some(Ref::Parent(offset))
                        } else {
                            None
                        }
                    }
                    Ref::Input(offset, fields) if e.ty == self.lane.hue() && *k < fields => {
                        self.node(Kind::Input(offset + *k), false)
                    }
                    _ => None,
                }
            }
            E::Neg(v) if !self.lane.integer() && e.ty == self.lane.hue() => {
                let a = self.scalar(v)?;
                self.node(Kind::Neg(a), self.nodes[a].uniform)
            }
            E::Binary(op, a, b)
                if e.ty == self.lane.hue()
                    && (matches!(op, BinOp::Add | BinOp::Sub)
                        || *op == BinOp::Mul
                        || !self.lane.integer() && *op == BinOp::Div) =>
            {
                let a = self.scalar(a)?;
                let b = self.scalar(b)?;
                self.node(
                    Kind::Binary(*op, a, b),
                    self.nodes[a].uniform && self.nodes[b].uniform,
                )
            }
            E::IntBits(op, a, b)
                if self.lane.integer()
                    && e.ty == self.lane.hue()
                    && self.lane != Lane::U8
                    && matches!(op, IntBitsOp::Shl | IntBitsOp::Shr) =>
            {
                let E::Int(bits) = b.kind else {
                    return None;
                };
                let count = u8::try_from(bits)
                    .ok()
                    .filter(|count| usize::from(*count) < self.lane.bytes() * 8)?;
                let a = self.scalar(a)?;
                self.node(Kind::Shift(*op, a, count), self.nodes[a].uniform)
            }
            E::IntBits(op, a, b)
                if self.lane.integer()
                    && e.ty == self.lane.hue()
                    && matches!(op, IntBitsOp::And | IntBitsOp::Or | IntBitsOp::Xor) =>
            {
                let a = self.scalar(a)?;
                let b = self.scalar(b)?;
                self.node(
                    Kind::Bits(*op, a, b),
                    self.nodes[a].uniform && self.nodes[b].uniform,
                )
            }
            _ => None,
        }
    }
    fn bind(&mut self, id: usize, r: Ref) -> Option<()> {
        let slot = self.locals.get_mut(id)?;
        if slot.is_some() {
            return None;
        }
        *slot = Some(r);
        Some(())
    }
    fn live(&mut self, i: &crate::ir::Instr, uniform: bool) -> Option<()> {
        let I::Live(id, Some(e)) = &i.kind else {
            return None;
        };
        let r = self.expr(e)?;
        if uniform
            && match r {
                Ref::Input(..) => true,
                Ref::Scalar(n) => !self.nodes[n].uniform,
                _ => false,
            }
        {
            return None;
        }
        self.bind(*id, r)
    }
}
fn record_fields(ty: &Type, span: crate::diag::Span, lane: Lane) -> Option<usize> {
    let Type::Record(r) = ty else {
        return None;
    };
    let n = r.fields.len();
    ((2..=4).contains(&n)
        && r.fields.iter().all(|f| f.ty == lane.hue())
        && r.invariants.is_empty()
        && r.enum_payloads.is_none()
        && super::layout::layout(ty, span).is_ok_and(|l| l.size == (lane.bytes() * n) as u32)
        && (0..n).all(|i| {
            super::layout::field_offset(ty, i, span).ok() == Some((i * lane.bytes()) as u32)
        }))
    .then_some(n)
}
pub(super) fn eligible(program: &Program<'_>, f: &Function, abi: &super::Abi) -> Option<Plan> {
    if program.instrument_trust
        || program.origin(f.id) != f.id
        || !program.check.summaries.get(f.id)?.independently_verified()
        || f.signature.foreign.is_some()
        || f.signature.ffi.is_some()
        || f.signature.type_params != 0
        || !f.callees.is_empty()
        || !f.address_taken.is_empty()
        || f.signature.ret != Type::Unit
    {
        return None;
    }
    use super::AbiValue as A;
    if !matches!(abi.result, A::Unit) {
        return None;
    }
    let parameters = &f.signature.params;
    let first = parameters.first()?;
    let parent = (!matches!(first.ty, Type::Ptr { .. })).then_some(first);
    let src_start = usize::from(parent.is_some());
    let dst_id = parameters.len().checked_sub(1)?;
    let sources = parameters.get(src_start..dst_id)?;
    if sources.len() > 2 || abi.params.len() != parameters.len() {
        return None;
    }
    if !abi.params[src_start..].iter().all(|a| matches!(a, A::Pair)) {
        return None;
    }
    let params = parameters.len();
    let read_element = |p: &crate::ir::Local| -> Option<Type> {
        let Type::Ptr {
            mutable: false,
            inner: s,
        } = &p.ty
        else {
            return None;
        };
        let Type::Slice(s) = s.as_ref() else {
            return None;
        };
        Some(s.as_ref().clone())
    };
    let source_types = sources
        .iter()
        .map(read_element)
        .collect::<Option<Vec<_>>>()?;
    let Type::Ptr {
        mutable: true,
        inner: d,
    } = &parameters[dst_id].ty
    else {
        return None;
    };
    let Type::Slice(d) = d.as_ref() else {
        return None;
    };
    let Type::Record(record) = d.as_ref() else {
        return None;
    };
    let lane = match record.fields.first()?.ty {
        Type::CFloat(32) => Lane::F32,
        Type::CFloat(64) => Lane::F64,
        Type::Int(crate::ir::Int {
            signed: false,
            bits: 8,
        }) => Lane::U8,
        Type::Int(crate::ir::Int {
            signed: false,
            bits: 16,
        }) => Lane::U16,
        Type::Int(crate::ir::Int {
            signed: false,
            bits: 32,
        }) => Lane::U32,
        Type::Int(crate::ir::Int {
            signed: false,
            bits: 64,
        }) => Lane::U64,
        _ => return None,
    };
    if let Some(p) = parent {
        match &abi.params[0] {
            A::Indirect(_) if matches!(p.ty, Type::Record(_)) && p.ty.is_copy() => {}
            A::Scalar(_) if p.ty == lane.hue() => {}
            _ => return None,
        }
    }
    let output_fields = record_fields(d, f.signature.declaration, lane)?;
    let full =
        |a: &Expr, len: &Expr, id| local(a, id) && matches!(&len.kind,E::Len(v) if local(v,id));
    let signature = &program.check.functions[f.id].signature;
    if !(src_start..dst_id).all(|src_id|signature.requires.iter().any(|req|
        matches!(&req.kind,E::MemoryPredicate(MemoryPredicate::Disjoint,args)
            if matches!(args.as_slice(),[a,l,b,m] if (full(a,l,src_id)&&full(b,m,dst_id))||(full(a,l,dst_id)&&full(b,m,src_id)))))) {return None;}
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
    let I::Live(i, Some(e)) = &start.kind else {
        return None;
    };
    if e.ty != Type::USIZE || !integer(e, 0) {
        return None;
    }
    let I::Live(end, Some(e)) = &limit.kind else {
        return None;
    };
    if !matches!(&e.kind,E::Len(v) if local(v,dst_id)) {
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
    if !matches!(&condition.kind,E::Binary(BinOp::Lt,a,b) if local(a,*i)&&local(b,*end)) {
        return None;
    }
    let (store, rest) = body.instructions.split_last()?;
    // The destination may also be an input, but only its exact current
    // element is read, before any write, and no other effects are admitted.
    // The other read views retain their independently verified full-view
    // separation from the destination. Distinct iteration indices do not
    // overlap; packed and scalar paths load all needed lanes before writing.
    let mut input_ids = Vec::new();
    let mut input_views = Vec::new();
    let mut input_fields = Vec::new();
    for load in rest.iter().take(2) {
        let I::Live(id, Some(e)) = &load.kind else {
            break;
        };
        let E::Index(base, at) = &e.kind else {
            break;
        };
        let E::Local(src_id) = base.kind else {
            break;
        };
        if !local(at, *binder) || !(src_start..=dst_id).contains(&src_id) {
            break;
        }
        let view = src_id - src_start;
        let ty = if src_id == dst_id {
            d.as_ref()
        } else {
            &source_types[view]
        };
        if e.ty != *ty || input_views.contains(&view) {
            return None;
        }
        input_ids.push(*id);
        input_views.push(view);
        input_fields.push(record_fields(ty, f.signature.declaration, lane)?);
    }
    if input_ids.is_empty() || !(0..sources.len()).all(|view| input_views.contains(&view)) {
        return None;
    }
    let middle = &rest[input_ids.len()..];
    let inputs = input_ids;
    let I::Store {
        place,
        value,
        op: AssignOp::Set,
    } = &store.kind
    else {
        return None;
    };
    if !index(place, dst_id, *binder) {
        return None;
    }
    let E::Record(fields) = &value.kind else {
        return None;
    };
    if fields.len() != output_fields || fields.iter().enumerate().any(|(i, (at, _))| i != *at) {
        return None;
    }
    let [increment] = step.instructions.as_slice() else {
        return None;
    };
    if !matches!(&increment.kind,I::Store{place,value,op:AssignOp::Add} if local(place,*i)&&integer(value,1))
    {
        return None;
    }
    // Cursor and input bindings must be distinct; no expression may
    // rebind a parameter or a loop-control slot.
    let mut reserved = vec![*i, *end, *binder];
    reserved.extend_from_slice(&inputs);
    if reserved
        .iter()
        .any(|id| *id < params || *id >= f.locals.len())
        || reserved
            .iter()
            .enumerate()
            .any(|(j, id)| reserved[..j].contains(id))
        || prefix
            .iter()
            .chain(middle)
            .any(|instr| matches!(&instr.kind,I::Live(id,_) if *id<params||reserved.contains(id)))
        || place.ty != **d
        || value.ty != **d
    {
        return None;
    }
    let mut analysis = Analysis {
        lane,
        nodes: Vec::new(),
        locals: vec![None; f.locals.len()],
    };
    if let Some(p) = parent {
        let r = if p.ty == lane.hue() {
            analysis.node(Kind::ParamScalar, true)?
        } else {
            Ref::Parent(0)
        };
        analysis.bind(0, r)?;
    }
    for instr in prefix {
        analysis.live(instr, true)?;
    }
    // Loop cursor/binder and slice parameters are deliberately not value inputs.
    let mut offset = 0;
    for (&id, &fields) in inputs.iter().zip(&input_fields) {
        analysis.bind(id, Ref::Input(offset, fields))?;
        offset += fields;
    }
    for instr in middle {
        analysis.live(instr, false)?;
    }
    let outputs = fields
        .iter()
        .map(|(_, e)| analysis.scalar(e))
        .collect::<Option<Vec<_>>>()?;
    let plan = Plan {
        nodes: analysis.nodes,
        outputs,
        input_fields,
        has_uniform: parent.is_some(),
        input_views,
        view_count: params - src_start,
        lane,
        byte_repeat_shuffle: false,
        affine_bits: Vec::new(),
        no_carry_bytes: Vec::new(),
        narrow_products: Vec::new(),
        narrow_uniform: Vec::new(),
    };
    // Small-word transposes are not admitted: only identical per-field DAGs.
    if (matches!(lane, Lane::U8 | Lane::U16)
        || lane == Lane::U64 && plan.nodes.iter().any(|n| matches!(n.kind, Kind::Binary(BinOp::Mul, ..))))
        && !flat_compatible(&plan) {
        return None;
    }
    Some(plan)
}
fn emit(
    builder: &mut FunctionBuilder<'_>,
    kind: Kind,
    values: &[Option<Value>],
    parent: Option<Value>,
    input: &[Option<Value>],
    packed: bool,
    lane: Lane,
) -> Value {
    let get = |i: usize| values[i].expect("topological expression");
    match kind {
        Kind::Param(offset) => {
            let x = builder.ins().load(
                lane.scalar(),
                MemFlagsData::new(),
                parent.expect("uniform record ABI"),
                offset as i32,
            );
            if packed {
                builder.ins().splat(lane.vector(), x)
            } else {
                x
            }
        }
        Kind::ParamScalar => {
            let x = parent.expect("uniform scalar ABI");
            if packed {
                builder.ins().splat(lane.vector(), x)
            } else {
                x
            }
        }
        Kind::Const(bits) => {
            let x = match lane {
                Lane::F32 => builder.ins().f32const(Ieee32::with_bits(bits as u32)),
                Lane::F64 => builder.ins().f64const(Ieee64::with_bits(bits)),
                Lane::U8 => builder.ins().iconst(types::I8, i64::from(bits as u8)),
                Lane::U16 => builder.ins().iconst(types::I16, i64::from(bits as u16)),
                Lane::U32 => builder.ins().iconst(types::I32, i64::from(bits as u32)),
                Lane::U64 => builder.ins().iconst(types::I64, bits as i64),
            };
            if packed {
                builder.ins().splat(lane.vector(), x)
            } else {
                x
            }
        }
        Kind::Input(i) => input[i].expect("input lane"),
        Kind::Neg(i) => builder.ins().fneg(get(i)),
        Kind::Binary(BinOp::Add, a, b) if lane.integer() => builder.ins().iadd(get(a), get(b)),
        Kind::Binary(BinOp::Add, a, b) => builder.ins().fadd(get(a), get(b)),
        Kind::Binary(BinOp::Sub, a, b) if lane.integer() => builder.ins().isub(get(a), get(b)),
        Kind::Binary(BinOp::Sub, a, b) => builder.ins().fsub(get(a), get(b)),
        Kind::Binary(BinOp::Mul, a, b) if packed && lane == Lane::U8 => {
            super::packed_byte_product(builder, get(a), get(b))
        }
        Kind::Binary(BinOp::Mul, a, b) if lane.integer() => builder.ins().imul(get(a), get(b)),
        Kind::Binary(BinOp::Mul, a, b) => builder.ins().fmul(get(a), get(b)),
        Kind::Binary(BinOp::Div, a, b) => builder.ins().fdiv(get(a), get(b)),
        Kind::Bits(IntBitsOp::And, a, b) => builder.ins().band(get(a), get(b)),
        Kind::Bits(IntBitsOp::Or, a, b) => builder.ins().bor(get(a), get(b)),
        Kind::Bits(IntBitsOp::Xor, a, b) => builder.ins().bxor(get(a), get(b)),
        Kind::Shift(IntBitsOp::Shl, a, b) => builder.ins().ishl_imm_u(get(a), i64::from(b)),
        Kind::Shift(IntBitsOp::Shr, a, b) => builder.ins().ushr_imm_u(get(a), i64::from(b)),
        _ => unreachable!(),
    }
}
fn exprs(
    builder: &mut FunctionBuilder<'_>,
    plan: &Plan,
    parent: Option<Value>,
    uniform: &[Option<Value>],
    input: &[Value],
    packed: bool,
) -> Vec<Value> {
    let mut vals = uniform.to_vec();
    let input = input.iter().copied().map(Some).collect::<Vec<_>>();
    for (i, node) in plan.nodes.iter().enumerate() {
        if !node.uniform {
            vals[i] = Some(emit(
                builder, node.kind, &vals, parent, &input, packed, plan.lane,
            ));
        }
    }
    plan.outputs
        .iter()
        .map(|&i| vals[i].expect("complete map expression"))
        .collect()
}
fn shuffle2(builder: &mut FunctionBuilder<'_>, a: Value, b: Value, lanes: [usize; 4]) -> Value {
    let bytes = lanes
        .into_iter()
        .flat_map(|i| (0..4).map(move |j| (i * 4 + j) as u8))
        .collect::<Vec<_>>();
    let imm = builder
        .func
        .dfg
        .immediates
        .push(super::ir::ConstantData::from(bytes));
    let flags = MemFlagsData::new().with_endianness(super::ir::Endianness::Little);
    let vector = builder.func.dfg.value_type(a);
    debug_assert_eq!(vector, builder.func.dfg.value_type(b));
    let a = builder.ins().bitcast(types::I8X16, flags, a);
    let b = builder.ins().bitcast(types::I8X16, flags, b);
    let v = builder.ins().shuffle(a, b, imm);
    builder.ins().bitcast(vector, flags, v)
}
// Each half of SHUFPS comes from one operand. Form a pair only when
// its two values lie in different registers, then combine both pairs.
// All literal masks match the baseline SSE2 SHUFPS lowering.
fn perm(builder: &mut FunctionBuilder<'_>, values: &[Value], lanes: [usize; 4]) -> Value {
    fn pair(
        builder: &mut FunctionBuilder<'_>,
        values: &[Value],
        a: usize,
        b: usize,
    ) -> (Value, [usize; 2]) {
        if a / 4 == b / 4 {
            return (values[a / 4], [a % 4, b % 4]);
        }
        let x = a % 4;
        let y = b % 4 + 4;
        (
            shuffle2(builder, values[a / 4], values[b / 4], [x, x, y, y]),
            [0, 2],
        )
    }
    let (a, lo) = pair(builder, values, lanes[0], lanes[1]);
    let (b, hi) = pair(builder, values, lanes[2], lanes[3]);
    shuffle2(builder, a, b, [lo[0], lo[1], hi[0] + 4, hi[1] + 4])
}
fn perm64(builder: &mut FunctionBuilder<'_>, values: &[Value], lanes: [usize; 2]) -> Value {
    let a = values[lanes[0] / 2];
    let b = values[lanes[1] / 2];
    let bytes = [lanes[0] % 2, lanes[1] % 2 + 2]
        .into_iter()
        .flat_map(|i| (0..8).map(move |j| (i * 8 + j) as u8))
        .collect::<Vec<_>>();
    let imm = builder
        .func
        .dfg
        .immediates
        .push(super::ir::ConstantData::from(bytes));
    let flags = MemFlagsData::new().with_endianness(super::ir::Endianness::Little);
    let vector = builder.func.dfg.value_type(a);
    debug_assert_eq!(vector, builder.func.dfg.value_type(b));
    let a = builder.ins().bitcast(types::I8X16, flags, a);
    let b = builder.ins().bitcast(types::I8X16, flags, b);
    let v = builder.ins().shuffle(a, b, imm);
    builder.ins().bitcast(vector, flags, v)
}
fn pack(builder: &mut FunctionBuilder<'_>, source: Value, fields: usize, lane: Lane) -> Vec<Value> {
    let raw = (0..fields)
        .map(|j| {
            builder
                .ins()
                .load(lane.vector(), MemFlagsData::new(), source, (j * 16) as i32)
        })
        .collect::<Vec<_>>();
    (0..fields)
        .map(|field| match lane {
            Lane::F32 | Lane::U32 => {
                perm(builder, &raw, std::array::from_fn(|i| i * fields + field))
            }
            Lane::F64 | Lane::U64 => {
                perm64(builder, &raw, std::array::from_fn(|i| i * fields + field))
            }
            Lane::U8 | Lane::U16 => unreachable!("flat only small word maps"),
        })
        .collect()
}
fn unpack(builder: &mut FunctionBuilder<'_>, dest: Value, values: &[Value], lane: Lane) {
    let fields = values.len();
    for chunk in 0..fields {
        let index = |i| {
            let at = chunk * lane.lanes() + i;
            (at % fields) * lane.lanes() + at / fields
        };
        let out = match lane {
            Lane::F32 | Lane::U32 => perm(builder, values, std::array::from_fn(index)),
            Lane::F64 | Lane::U64 => perm64(builder, values, std::array::from_fn(index)),
            Lane::U8 | Lane::U16 => unreachable!("flat only small word maps"),
        };
        builder
            .ins()
            .store(MemFlagsData::new(), out, dest, (chunk * 16) as i32);
    }
}
// If every output component has exactly the same expression DAG after
// remapping its input field, the packed chunks already have the desired
// layout. No cross-register transpose or arithmetic reassociation is needed.
fn flat_compatible(plan: &Plan) -> bool {
    let width = plan.outputs.len();
    if !plan.input_fields.iter().all(|&n| n == width) {
        return false;
    }
    for field in 0..width {
        let mut pending = vec![(plan.outputs[0], plan.outputs[field])];
        let mut visited = std::collections::HashSet::new();
        while let Some((a, b)) = pending.pop() {
            if !visited.insert((a, b)) {
                continue;
            }
            let x = plan.nodes[a];
            let y = plan.nodes[b];
            if x.uniform || y.uniform {
                if a != b {
                    return false;
                }
                continue;
            }
            match (x.kind, y.kind) {
                (Kind::Input(a), Kind::Input(b)) if a % width == 0 && b == a + field => {}
                (Kind::Neg(a), Kind::Neg(b)) => pending.push((a, b)),
                (Kind::Shift(op, a, n), Kind::Shift(other, b, m)) if op == other && n == m => {
                    pending.push((a, b))
                }
                (Kind::Binary(op, a, b), Kind::Binary(other, c, d)) if op == other => {
                    pending.push((a, c));
                    pending.push((b, d));
                }
                (Kind::Bits(op, a, b), Kind::Bits(other, c, d)) if op == other => {
                    pending.push((a, c));
                    pending.push((b, d));
                }
                _ => return false,
            }
        }
    }
    true
}
// A masked byte multiplied by 0x0101... cannot carry between bytes:
// 0 <= byte <= 255 and the multiplier's nonzero bytes are all one.
// Restrict this rewrite to the unsigned widths admitted by the map analyzer,
// with native SSSE3 support. Keep the original scalar and portable lowering.
fn byte_repeat(plan: &Plan, kind: Kind) -> Option<(usize, Vec<u8>)> {
    if !plan.byte_repeat_shuffle || !matches!(plan.lane, Lane::U16 | Lane::U32) {
        return None;
    }
    let Kind::Binary(BinOp::Mul, mut byte, mut factor) = kind else {
        return None;
    };
    if !matches!(plan.nodes[factor].kind, Kind::Const(_)) {
        std::mem::swap(&mut byte, &mut factor);
    }
    let Kind::Const(factor) = plan.nodes[factor].kind else {
        return None;
    };
    let width = plan.lane.bytes();
    let repeat = (2..=width).find(|&n| factor == (0..n).map(|b| 1u64 << (8 * b)).sum::<u64>())?;
    let Kind::Bits(IntBitsOp::And, mut source, mut mask) = plan.nodes[byte].kind else {
        return None;
    };
    if !matches!(plan.nodes[mask].kind, Kind::Const(255)) {
        std::mem::swap(&mut source, &mut mask);
    }
    if !matches!(plan.nodes[mask].kind, Kind::Const(255)) {
        return None;
    }
    let mut offset = 0;
    if let Kind::Shift(IntBitsOp::Shr, input, count) = plan.nodes[source].kind {
        if count % 8 != 0 || usize::from(count) >= width * 8 {
            return None;
        }
        source = input;
        offset = usize::from(count) / 8;
    }
    let bytes = (0..16)
        .map(|i| {
            if i % width < repeat {
                (i / width * width + offset) as u8
            } else {
                128 // PSHUFB high-bit zeroing.
            }
        })
        .collect();
    Some((source, bytes))
}
// Exact composition of uniform bitwise operations.  Each stage has the
// form (base & keep) ^ flip.  All scalar masks are available at entry;
// calculate the combined masks there rather than inside each vector chunk.
fn affine_bit_masks(
    builder: &mut FunctionBuilder<'_>,
    plan: &Plan,
    uniform: &[Option<Value>],
) -> Vec<Option<(usize, Value, Value)>> {
    let mut result = vec![None; plan.nodes.len()];
    if !plan.lane.integer() {
        return result;
    }
    // Flat evaluation uses the first field's representative DAG only.
    // Avoid calculating redundant masks for the other identical fields or
    // nested stages already subsumed by a longer chain.
    let mut pending = vec![plan.outputs[0]];
    let mut visited = vec![false; plan.nodes.len()];
    while let Some(id) = pending.pop() {
        if plan.nodes[id].uniform || std::mem::replace(&mut visited[id], true) {
            continue;
        }
        let mut base = id;
        let mut chain = Vec::new();
        while let Kind::Bits(op, mut a, mut b) = plan.nodes[base].kind {
            if !matches!(op, IntBitsOp::And | IntBitsOp::Or | IntBitsOp::Xor) {
                break;
            }
            if plan.nodes[a].uniform {
                std::mem::swap(&mut a, &mut b);
            }
            if plan.nodes[a].uniform || !plan.nodes[b].uniform {
                break;
            }
            let Some(mask) = uniform[b] else {
                break;
            };
            chain.push((op, mask));
            base = a;
        }
        if chain.len() < 3 {
            match plan.nodes[id].kind {
                Kind::Neg(a) | Kind::Shift(_, a, _) => pending.push(a),
                Kind::Binary(_, a, b) | Kind::Bits(_, a, b) => pending.extend([a, b]),
                _ => {}
            }
            continue;
        }
        pending.push(base);
        let mut keep = builder.ins().iconst(plan.lane.scalar(), -1);
        let mut flip = builder.ins().iconst(plan.lane.scalar(), 0);
        for (op, mask) in chain.into_iter().rev() {
            match op {
                IntBitsOp::And => {
                    keep = builder.ins().band(keep, mask);
                    flip = builder.ins().band(flip, mask);
                }
                IntBitsOp::Or => {
                    let inverse = builder.ins().bnot(mask);
                    keep = builder.ins().band(keep, inverse);
                    flip = builder.ins().bor(flip, mask);
                }
                IntBitsOp::Xor => {
                    flip = builder.ins().bxor(flip, mask);
                }
                _ => unreachable!("checked bit operation"),
            }
        }
        result[id] = Some((
            base,
            builder.ins().splat(plan.lane.vector(), keep),
            builder.ins().splat(plan.lane.vector(), flip),
        ));
    }
    result
}
// Same exact no-carry rule as scalar maps: adjacent unsigned byte
// products are independent inside a 16-bit word when a shared coefficient
// is uniform and each original product is provably <=255.
fn no_carry_byte_products(
    builder: &mut FunctionBuilder<'_>,
    plan: &Plan,
    uniform: &[Option<Value>],
) -> Vec<Option<(usize, Value)>> {
    let mut result = vec![None; plan.nodes.len()];
    if plan.lane != Lane::U8 {
        return result;
    }
    let mut upper = Vec::<u64>::with_capacity(plan.nodes.len());
    let mut coefficients = vec![None; plan.nodes.len()];
    for (id, n) in plan.nodes.iter().enumerate() {
        let bound = match n.kind {
            Kind::Const(v) => v,
            Kind::Bits(IntBitsOp::And, a, b) => upper[a].min(upper[b]),
            Kind::Binary(BinOp::Add, a, b) => upper[a] + upper[b],
            Kind::Binary(BinOp::Mul, a, b) => {
                let product = upper[a] * upper[b];
                if !n.uniform && product <= 255 && plan.nodes[a].uniform != plan.nodes[b].uniform {
                    let (coefficient, input) = if plan.nodes[a].uniform { (a, b) } else { (b, a) };
                    let value = *coefficients[coefficient].get_or_insert_with(|| {
                        let v = builder.ins().uextend(types::I16, uniform[coefficient].unwrap());
                        builder.ins().splat(types::I16X8, v)
                    });
                    result[id] = Some((input, value));
                }
                product
            }
            _ => 255,
        };
        // A wrapped result remains a byte, but no narrower fact follows.
        upper.push(bound.min(255));
    }
    result
}
// Conservative exact unsigned bounds for the flat record expression DAG.
// Full lane range is retained if arithmetic may wrap or a bound is unknown.
fn narrow_record_products(plan: &Plan) -> Vec<bool> {
    let mut narrow = vec![false; plan.nodes.len()];
    let (max, narrow_max) = match plan.lane {
        Lane::U32 => (u32::MAX as u64, i16::MAX as u64),
        Lane::U64 => (u64::MAX, u32::MAX as u64),
        _ => return narrow,
    };
    let mut upper = Vec::<u64>::with_capacity(plan.nodes.len());
    for (id, n) in plan.nodes.iter().enumerate() {
        let bound = match n.kind {
            Kind::Const(v) => Some(v),
            Kind::Bits(IntBitsOp::And, a, b) => Some(upper[a].min(upper[b])),
            Kind::Shift(IntBitsOp::Shr, a, shift) => Some(upper[a] >> shift),
            Kind::Binary(BinOp::Add, a, b) => upper[a].checked_add(upper[b]),
            Kind::Binary(BinOp::Mul, a, b) => {
                narrow[id] = !n.uniform && upper[a] <= narrow_max && upper[b] <= narrow_max;
                upper[a].checked_mul(upper[b])
            }
            _ => None,
        };
        upper.push(bound.filter(|&v| v <= max).unwrap_or(max));
    }
    narrow
}
// Only the selected dword is observed; exact low-mask and >>32 operations
// need not be emitted solely to obtain that packed operand.
fn record_dword_source(plan: &Plan, mut id: usize) -> (usize, bool) {
    while let Kind::Bits(IntBitsOp::And, a, b) = plan.nodes[id].kind {
        if matches!(plan.nodes[a].kind, Kind::Const(v) if v & u32::MAX as u64 == u32::MAX as u64) {
            id = b;
        } else if matches!(plan.nodes[b].kind, Kind::Const(v) if v & u32::MAX as u64 == u32::MAX as u64) {
            id = a;
        } else { break; }
    }
    if let Kind::Shift(IntBitsOp::Shr, source, 32) = plan.nodes[id].kind {
        (source, true)
    } else {
        (id, false)
    }
}
fn prepare_record_narrow_uniform(
    builder: &mut FunctionBuilder<'_>, plan: &Plan, packed_uniform: &[Option<Value>],
) -> Vec<Option<Value>> {
    let mut result = vec![None; plan.nodes.len()];
    if plan.lane != Lane::U64 { return result; }
    for (id, &n) in plan.nodes.iter().enumerate() {
        if plan.narrow_products[id] {
            let Kind::Binary(BinOp::Mul, a, b) = n.kind else { unreachable!() };
            for operand in [a, b] {
                if plan.nodes[operand].uniform && result[operand].is_none() {
                    let (source, high) = record_dword_source(plan, operand);
                    result[operand] = Some(super::scalar_map::compact_dwords(builder, packed_uniform[source].unwrap(), high));
                }
            }
        }
    }
    result
}
fn flat_value(
    builder: &mut FunctionBuilder<'_>,
    plan: &Plan,
    id: usize,
    values: &mut [Option<Value>],
    inputs: &[Option<Value>],
) -> Value {
    if let Some(v) = values[id] {
        return v;
    }
    let kind = plan.nodes[id].kind;
    if let Some(Some((base, keep, flip))) = plan.affine_bits.get(id).copied() {
        let input = flat_value(builder, plan, base, values, inputs);
        let kept = builder.ins().band(input, keep);
        let v = builder.ins().bxor(kept, flip);
        values[id] = Some(v);
        return v;
    }
    if let Some(Some((source, coefficient))) = plan.no_carry_bytes.get(id).copied() {
        let input = flat_value(builder, plan, source, values, inputs);
        let flags = MemFlagsData::new().with_endianness(super::ir::Endianness::Little);
        let pairs = builder.ins().bitcast(types::I16X8, flags, input);
        let product = builder.ins().imul(pairs, coefficient);
        let product = builder.ins().bitcast(types::I8X16, flags, product);
        values[id] = Some(product);
        return product;
    }
    if let Some((source, bytes)) = byte_repeat(plan, kind) {
        let input = flat_value(builder, plan, source, values, inputs);
        let flags = MemFlagsData::new().with_endianness(super::ir::Endianness::Little);
        let packed = builder.ins().bitcast(types::I8X16, flags, input);
        // Use the explicitly defined native byte shuffle; high-bit mask
        // bytes zero the result without a second vector or extra OR.
        let mask = builder
            .func
            .dfg
            .constants
            .insert(super::ir::ConstantData::from(bytes));
        let mask = builder.ins().vconst(types::I8X16, mask);
        let v = builder.ins().x86_pshufb(packed, mask);
        let v = builder.ins().bitcast(plan.lane.vector(), flags, v);
        values[id] = Some(v);
        return v;
    }
    if plan.narrow_products.get(id).copied().unwrap_or(false) {
        let Kind::Binary(BinOp::Mul, a, b) = kind else { unreachable!() };
        let v = if plan.lane == Lane::U32 {
            let lhs = flat_value(builder, plan, a, values, inputs);
            let rhs = flat_value(builder, plan, b, values, inputs);
            super::scalar_map::emit_narrow_product(builder, lhs, rhs)
        } else {
            let mut low = |operand| {
                if let Some(v) = plan.narrow_uniform[operand] {
                    v
                } else {
                    let (source, high) = record_dword_source(plan, operand);
                    let input = flat_value(builder, plan, source, values, inputs);
                    super::scalar_map::compact_dwords(builder, input, high)
                }
            };
            let a = low(a);
            let b = low(b);
            let a = builder.ins().uwiden_low(a);
            let b = builder.ins().uwiden_low(b);
            builder.ins().imul(a, b)
        };
        values[id] = Some(v);
        return v;
    }
    match kind {
        Kind::Neg(a) | Kind::Shift(_, a, _) => {
            flat_value(builder, plan, a, values, inputs);
        }
        Kind::Binary(_, a, b) | Kind::Bits(_, a, b) => {
            flat_value(builder, plan, a, values, inputs);
            flat_value(builder, plan, b, values, inputs);
        }
        _ => {}
    }
    // All uniform nodes are already available, so no parameter memory load
    // is emitted by this recursive evaluator.
    let v = emit(builder, kind, values, None, inputs, true, plan.lane);
    values[id] = Some(v);
    v
}
// The caller proves a whole number of packed chunks inside complete records.
// Use a running byte offset shared by all tightly packed views.
fn flat_chunks(
    builder: &mut FunctionBuilder<'_>,
    plan: &Plan,
    sources: &[Value],
    dst: Value,
    offset: Value,
    uniform: &[Option<Value>],
    chunks: usize,
) {
    let width = plan.outputs.len();
    let addresses = sources
        .iter()
        .map(|&src| builder.ins().iadd(src, offset))
        .collect::<Vec<_>>();
    let dest = builder.ins().iadd(dst, offset);
    for chunk in 0..chunks {
        let mut inputs = vec![None; width * sources.len()];
        for (source, &addr) in addresses.iter().enumerate() {
            inputs[source * width] = Some(builder.ins().load(
                plan.lane.vector(),
                MemFlagsData::new(),
                addr,
                (chunk * 16) as i32,
            ));
        }
        let mut values = uniform.to_vec();
        let output = flat_value(builder, plan, plan.outputs[0], &mut values, &inputs);
        builder
            .ins()
            .store(MemFlagsData::new(), output, dest, (chunk * 16) as i32);
    }
}
fn flat_group_loop(
    builder: &mut FunctionBuilder<'_>,
    plan: &Plan,
    sources: &[Value],
    dst: Value,
    len: Value,
    start: [Value; 2],
    uniform: &[Option<Value>],
    records: usize,
) -> [Value; 2] {
    let group = records as i64;
    let fields = records * plan.outputs.len();
    debug_assert!(records.is_power_of_two() && fields % plan.lane.lanes() == 0);
    let chunks = fields / plan.lane.lanes();
    let full = builder.ins().band_imm_s(len, -group);
    let body = builder.create_block();
    let done = builder.create_block();
    let i = builder.append_block_param(body, types::I64);
    let offset = builder.append_block_param(body, types::I64);
    let end_i = builder.append_block_param(done, types::I64);
    let end_offset = builder.append_block_param(done, types::I64);
    let active = builder.ins().icmp(IntCC::UnsignedLessThan, start[0], full);
    builder.ins().brif(
        active,
        body,
        &[start[0].into(), start[1].into()],
        done,
        &[start[0].into(), start[1].into()],
    );
    builder.switch_to_block(body);
    flat_chunks(builder, plan, sources, dst, offset, uniform, chunks);
    let next = builder.ins().iadd_imm_u(i, group);
    let next_offset = builder.ins().iadd_imm_u(
        offset,
        group * (plan.outputs.len() * plan.lane.bytes()) as i64,
    );
    let active = builder.ins().icmp(IntCC::UnsignedLessThan, next, full);
    builder.ins().brif(
        active,
        body,
        &[next.into(), next_offset.into()],
        done,
        &[next.into(), next_offset.into()],
    );
    builder.seal_block(body);
    builder.switch_to_block(done);
    builder.seal_block(done);
    [end_i, end_offset]
}
pub(super) fn lower(builder: &mut FunctionBuilder<'_>, mut plan: Plan, native_ssse3: bool) {
    plan.byte_repeat_shuffle = native_ssse3;
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);
    let parameters = builder.block_params(entry);
    let start = usize::from(plan.has_uniform);
    let parent = plan.has_uniform.then(|| parameters[0]);
    let views = &parameters[start..];
    assert_eq!(views.len(), plan.view_count * 2, "checked record map ABI");
    let sources = plan
        .input_views
        .iter()
        .map(|&view| views[2 * view])
        .collect::<Vec<_>>();
    let dst = views[views.len() - 2];
    let len = views[views.len() - 1];
    let dst_stride = (plan.outputs.len() * plan.lane.bytes()) as i64;
    let mut uniform = vec![None; plan.nodes.len()];
    for (i, node) in plan.nodes.iter().enumerate() {
        if node.uniform {
            uniform[i] = Some(emit(
                builder,
                node.kind,
                &uniform,
                parent,
                &[],
                false,
                plan.lane,
            ));
        }
    }
    let packed_uniform = uniform
        .iter()
        .map(|v| v.map(|v| builder.ins().splat(plan.lane.vector(), v)))
        .collect::<Vec<_>>();
    let tail = builder.create_block();
    let scalar = builder.create_block();
    let done = builder.create_block();
    let j = builder.append_block_param(tail, types::I64);
    if flat_compatible(&plan) {
        plan.affine_bits = affine_bit_masks(builder, &plan, &uniform);
        plan.no_carry_bytes = no_carry_byte_products(builder, &plan, &uniform);
        plan.narrow_products = narrow_record_products(&plan);
        plan.narrow_uniform = prepare_record_narrow_uniform(builder, &plan, &packed_uniform);
        let zero = builder.ins().iconst(types::I64, 0);
        let mut state = [zero, zero];
        // Limit replicated code size for complex expressions; group4 still
        // gets byte induction and a single bottom test.
        let groups = if plan.nodes.len() <= 48 { 4 } else { 1 };
        let lanes = plan.lane.lanes();
        let width = plan.outputs.len();
        // Both the lane count and its gcd with width are powers of two.
        // A minimum group is still an exact number of 16-byte chunks.
        let divisor = 1usize << width.trailing_zeros().min(lanes.trailing_zeros());
        let minimum = lanes / divisor;
        // Measured budget is in emitted vector chunks, not records: a
        // four-field record otherwise replicates four times the code of a
        // single lane map. Keep power-of-two whole-record groups and bound
        // the main body to eight vector chunks on the simple fast path.
        let chunks_per_min = minimum * width / lanes;
        // The narrower integer maps tolerate fewer replicated chunks. Wider
        // integer and floating-point maps retain the existing throughput
        // choice: their measured load/compute balance benefits from it.
        let chunk_budget = if matches!(plan.lane, Lane::U8 | Lane::U16 | Lane::U32) { 8 } else { 16 };
        let capacity = (chunk_budget / chunks_per_min).max(1);
        let multiplier = 1usize << (usize::BITS - 1 - capacity.leading_zeros());
        let main_records = (minimum * multiplier).min(lanes * groups);
        if groups > 1 && main_records > minimum {
            state = flat_group_loop(
                builder,
                &plan,
                &sources,
                dst,
                len,
                state,
                &packed_uniform,
                main_records,
            );
        }
        state = flat_group_loop(
            builder,
            &plan,
            &sources,
            dst,
            len,
            state,
            &packed_uniform,
            if groups > 1 { minimum } else { lanes },
        );
        builder.ins().jump(tail, &[state[0].into()]);
    } else {
        let full = builder.ins().band_imm_s(len, -(plan.lane.lanes() as i64));
        let zero = builder.ins().iconst(types::I64, 0);
        let head = builder.create_block();
        let body = builder.create_block();
        let i = builder.append_block_param(head, types::I64);
        builder.ins().jump(head, &[zero.into()]);
        builder.switch_to_block(head);
        let active = builder.ins().icmp(IntCC::UnsignedLessThan, i, full);
        builder.ins().brif(active, body, &[], tail, &[i.into()]);
        builder.switch_to_block(body);
        builder.seal_block(body);
        let dest_offset = builder.ins().imul_imm_u(i, dst_stride);
        let dest = builder.ins().iadd(dst, dest_offset);
        let mut inputs = Vec::new();
        for (&src, &fields) in sources.iter().zip(&plan.input_fields) {
            let stride = (fields * plan.lane.bytes()) as i64;
            let offset = if stride == dst_stride {
                dest_offset
            } else {
                builder.ins().imul_imm_u(i, stride)
            };
            let source = builder.ins().iadd(src, offset);
            inputs.extend(pack(builder, source, fields, plan.lane));
        }
        let outputs = exprs(builder, &plan, parent, &packed_uniform, &inputs, true);
        unpack(builder, dest, &outputs, plan.lane);
        let advance = builder.ins().iadd_imm_u(i, plan.lane.lanes() as i64);
        builder.ins().jump(head, &[advance.into()]);
        builder.seal_block(head);
    }
    builder.switch_to_block(tail);
    let active = builder.ins().icmp(IntCC::UnsignedLessThan, j, len);
    builder.ins().brif(active, scalar, &[], done, &[]);
    builder.switch_to_block(scalar);
    builder.seal_block(scalar);
    let dest_offset = builder.ins().imul_imm_u(j, dst_stride);
    let dest = builder.ins().iadd(dst, dest_offset);
    let mut inputs = Vec::new();
    for (&src, &fields) in sources.iter().zip(&plan.input_fields) {
        let stride = (fields * plan.lane.bytes()) as i64;
        let offset = if stride == dst_stride {
            dest_offset
        } else {
            builder.ins().imul_imm_u(j, stride)
        };
        let source = builder.ins().iadd(src, offset);
        for i in 0..fields {
            inputs.push(builder.ins().load(
                plan.lane.scalar(),
                MemFlagsData::new(),
                source,
                (i * plan.lane.bytes()) as i32,
            ));
        }
    }
    let outputs = exprs(builder, &plan, parent, &uniform, &inputs, false);
    for (i, value) in outputs.into_iter().enumerate() {
        builder.ins().store(
            MemFlagsData::new(),
            value,
            dest,
            (i * plan.lane.bytes()) as i32,
        );
    }
    let advance = builder.ins().iadd_imm_u(j, 1);
    builder.ins().jump(tail, &[advance.into()]);
    builder.seal_block(tail);
    builder.switch_to_block(done);
    builder.seal_block(done);
    builder.ins().return_(&[]);
}

// Exact two-output position/history loop. All original elements are captured
// before their corresponding update; full views must be independently disjoint.
pub(super) struct HistoryPlan {
    width: usize,
    changes: [Option<u32>; 4],
    operation: BinOp,
}
fn history_field(e: &Expr, input: usize, field: usize) -> bool {
    matches!(&e.kind,E::Field(base,n) if *n==field && local(base,input)) && e.ty == Type::CFloat(32)
}
pub(super) fn eligible_history(
    program: &Program<'_>,
    f: &Function,
    abi: &super::Abi,
) -> Option<HistoryPlan> {
    if program.instrument_trust
        || program.origin(f.id) != f.id
        || !program.check.summaries.get(f.id)?.independently_verified()
        || f.signature.foreign.is_some()
        || f.signature.ffi.is_some()
        || f.signature.type_params != 0
        || !f.callees.is_empty()
        || !f.address_taken.is_empty()
        || f.signature.ret != Type::Unit
    {
        return None;
    }
    use super::AbiValue as A;
    if !matches!(abi.result, A::Unit) || !matches!(abi.params.as_slice(), [A::Pair, A::Pair]) {
        return None;
    }
    let [position, history] = f.signature.params.as_slice() else {
        return None;
    };
    if position.ty != history.ty {
        return None;
    }
    let Type::Ptr {
        mutable: true,
        inner,
    } = &position.ty
    else {
        return None;
    };
    let Type::Slice(record) = inner.as_ref() else {
        return None;
    };
    let Type::Record(shape) = record.as_ref() else {
        return None;
    };
    if !record.is_copy() || shape.enum_variant.is_some() {
        return None;
    }
    let width = record_fields(record, f.signature.declaration, Lane::F32)?;
    let signature = &program.check.functions[f.id].signature;
    let length = |e: &Expr, id| matches!(&e.kind,E::Len(v) if local(v,id));
    let full = |a: &Expr, n: &Expr, id| local(a, id) && length(n, id);
    if !signature.requires.iter().any(|q|matches!(&q.kind,E::MemoryPredicate(MemoryPredicate::Disjoint,args)
        if matches!(args.as_slice(),[a,n,b,m] if full(a,n,0)&&full(b,m,1)||full(a,n,1)&&full(b,m,0))))
        || !signature.requires.iter().any(|q|matches!(&q.kind,E::Binary(BinOp::Eq,a,b)
            if length(a,0)&&length(b,1)||length(a,1)&&length(b,0))) {return None;}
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
    let [start, limit] = entry.instructions.as_slice() else {
        return None;
    };
    let I::Live(i, Some(start)) = &start.kind else {
        return None;
    };
    let I::Live(end, Some(limit)) = &limit.kind else {
        return None;
    };
    if start.ty != Type::USIZE || !integer(start, 0) || !length(limit, 0) {
        return None;
    }
    let [bind] = head.instructions.as_slice() else {
        return None;
    };
    let I::Live(binder, Some(value)) = &bind.kind else {
        return None;
    };
    if !local(value, *i)
        || !matches!(&head.end,T::Branch{condition,yes:2,no:4} if matches!(&condition.kind,E::Binary(BinOp::Lt,a,b) if local(a,*i)&&local(b,*end)))
    {
        return None;
    }
    let [load, update, save] = body.instructions.as_slice() else {
        return None;
    };
    let I::Live(old, Some(source)) = &load.kind else {
        return None;
    };
    if !index(source, 0, *binder) || source.ty != **record {
        return None;
    }
    let I::Store {
        place,
        value,
        op: AssignOp::Set,
    } = &update.kind
    else {
        return None;
    };
    if !index(place, 0, *binder) || place.ty != **record || value.ty != **record {
        return None;
    }
    let E::Record(fields) = &value.kind else {
        return None;
    };
    if fields.len() != width {
        return None;
    }
    let I::Store {
        place,
        value,
        op: AssignOp::Set,
    } = &save.kind
    else {
        return None;
    };
    if !index(place, 1, *binder)
        || place.ty != **record
        || value.ty != **record
        || !local(value, *old)
    {
        return None;
    }
    let [increment] = step.instructions.as_slice() else {
        return None;
    };
    if !matches!(&increment.kind,I::Store{place,value,op:AssignOp::Add} if local(place,*i)&&integer(value,1))
    {
        return None;
    }
    let ids = [*i, *end, *binder, *old];
    if ids
        .iter()
        .enumerate()
        .any(|(j, id)| *id < 2 || *id >= f.locals.len() || ids[..j].contains(id))
    {
        return None;
    }
    let mut changes = [None; 4];
    let mut operation = None;
    for (field, (at, value)) in fields.iter().enumerate() {
        if *at != field || value.ty != Type::CFloat(32) {
            return None;
        }
        if history_field(value, *old, field) {
            continue;
        }
        let E::Binary(op, a, b) = &value.kind else {
            return None;
        };
        if !matches!(op, BinOp::Add | BinOp::Sub)
            || !history_field(a, *old, field)
            || b.ty != Type::CFloat(32)
        {
            return None;
        }
        let E::Int(bits) = b.kind else {
            return None;
        };
        let bits = u32::try_from(bits).ok()?;
        if !f32::from_bits(bits).is_finite() || operation.is_some_and(|x| x != *op) {
            return None;
        }
        operation = Some(*op);
        changes[field] = Some(bits);
    }
    Some(HistoryPlan {
        width,
        changes,
        operation: operation?,
    })
}
pub(super) fn lower_history(builder: &mut FunctionBuilder<'_>, plan: HistoryPlan) {
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);
    let [position, len, history, _] = *builder.block_params(entry) else {
        unreachable!("checked history ABI");
    };
    let group = match plan.width {
        2 => 2,
        3 => 4,
        4 => 1,
        _ => unreachable!("checked history width"),
    };
    let chunks = plan.width * group / 4;
    let mut masks = [None; 3];
    let mut constants = [None; 3];
    let mut all_active = [false; 3];
    for chunk in 0..chunks {
        let zero = builder.ins().iconst(types::I32, 0);
        let mut mask = builder.ins().splat(types::I32X4, zero);
        let z = builder.ins().f32const(Ieee32::with_bits(0));
        let mut delta = builder.ins().splat(types::F32X4, z);
        for lane in 0..4 {
            if let Some(bits) = plan.changes[(chunk * 4 + lane) % plan.width] {
                let all = builder.ins().iconst(types::I32, -1);
                mask = builder.ins().insertlane(mask, all, lane as u8);
                let value = builder.ins().f32const(Ieee32::with_bits(bits));
                delta = builder.ins().insertlane(delta, value, lane as u8);
            }
        }
        masks[chunk] = Some(mask);
        constants[chunk] = Some(delta);
        all_active[chunk] =
            (0..4).all(|lane| plan.changes[(chunk * 4 + lane) % plan.width].is_some());
    }
    let full = builder.ins().band_imm_s(len, -(group as i64));
    let zero = builder.ins().iconst(types::I64, 0);
    let head = builder.create_block();
    let body = builder.create_block();
    let tail = builder.create_block();
    let scalar = builder.create_block();
    let done = builder.create_block();
    let i = builder.append_block_param(head, types::I64);
    let j = builder.append_block_param(tail, types::I64);
    builder.ins().jump(head, &[zero.into()]);
    builder.switch_to_block(head);
    let active = builder.ins().icmp(IntCC::UnsignedLessThan, i, full);
    builder.ins().brif(active, body, &[], tail, &[i.into()]);
    builder.switch_to_block(body);
    builder.seal_block(body);
    let offset = builder.ins().imul_imm_u(i, (plan.width * 4) as i64);
    let pos = builder.ins().iadd(position, offset);
    let prev = builder.ins().iadd(history, offset);
    let flags = MemFlagsData::new();
    for chunk in 0..chunks {
        let offset = (chunk * 16) as i32;
        let old = builder.ins().load(types::I32X4, flags, pos, offset);
        let mask = masks[chunk].expect("created history mask");
        let delta = constants[chunk].expect("created history delta");
        let masked = if all_active[chunk] {
            old
        } else {
            builder.ins().band(old, mask)
        };
        let input = builder.ins().bitcast(types::F32X4, flags, masked);
        // Inactive lanes perform arithmetic only on +0/+0, never on the
        // original inactive fields (which may be signed zero or signaling NaN).
        let updated = match plan.operation {
            BinOp::Add => builder.ins().fadd(input, delta),
            BinOp::Sub => builder.ins().fsub(input, delta),
            _ => unreachable!(),
        };
        let bits = builder.ins().bitcast(types::I32X4, flags, updated);
        let merged = if all_active[chunk] {
            bits
        } else {
            let inverse = builder.ins().bnot(mask);
            let unchanged = builder.ins().band(old, inverse);
            let changed = builder.ins().band(bits, mask);
            builder.ins().bor(unchanged, changed)
        };
        builder.ins().store(flags, old, prev, offset);
        builder.ins().store(flags, merged, pos, offset);
    }
    let next = builder.ins().iadd_imm_u(i, group as i64);
    builder.ins().jump(head, &[next.into()]);
    builder.seal_block(head);
    builder.switch_to_block(tail);
    let active = builder.ins().icmp(IntCC::UnsignedLessThan, j, len);
    builder.ins().brif(active, scalar, &[], done, &[]);
    builder.switch_to_block(scalar);
    builder.seal_block(scalar);
    let offset = builder.ins().imul_imm_u(j, (plan.width * 4) as i64);
    let pos = builder.ins().iadd(position, offset);
    let prev = builder.ins().iadd(history, offset);
    let originals = (0..plan.width)
        .map(|k| builder.ins().load(types::F32, flags, pos, (k * 4) as i32))
        .collect::<Vec<_>>();
    for (field, old) in originals.into_iter().enumerate() {
        let offset = (field * 4) as i32;
        builder.ins().store(flags, old, prev, offset);
        if let Some(bits) = plan.changes[field] {
            let delta = builder.ins().f32const(Ieee32::with_bits(bits));
            let updated = match plan.operation {
                BinOp::Add => builder.ins().fadd(old, delta),
                BinOp::Sub => builder.ins().fsub(old, delta),
                _ => unreachable!(),
            };
            builder.ins().store(flags, updated, pos, offset);
        }
    }
    let next = builder.ins().iadd_imm_u(j, 1);
    builder.ins().jump(tail, &[next.into()]);
    builder.seal_block(tail);
    builder.switch_to_block(done);
    builder.seal_block(done);
    builder.ins().return_(&[]);
}
