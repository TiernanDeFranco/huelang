//! Auto-vectorize exact verified in-place scalar maps over a slice.
//! No annotations, target-specific CPU features, alias guesses or unchecked accesses.
use super::{Function, FunctionBuilder, InstBuilder, IntCC, MemFlagsData, Program, Type, types};
use crate::ir::{Expr, ExprKind as E, InstrKind as I, Int, IntBitsOp, Terminator};
use crate::syntax::{AssignOp, BinOp};

enum MapOp {
    Bitwise(IntBitsOp),
    Float(BinOp),
}

pub(super) struct Plan {
    op: MapOp,
    lane: types::Type,
    packed: types::Type,
    bytes: i64,
    lanes: i64,
    result: Option<i64>,
}

pub(super) fn eligible(program: &Program<'_>, f: &Function) -> Option<Plan> {
    if program.instrument_trust
        || program.origin(f.id) != f.id
        || !program
            .check
            .summaries
            .get(f.id)
            .is_some_and(|summary| summary.independently_verified())
        || f.signature.foreign.is_some()
        || f.signature.ffi.is_some()
        || f.signature.type_params != 0
        || !f.callees.is_empty()
        || f.locals.len() != 3
    {
        return None;
    }
    let [view, mask] = f.signature.params.as_slice() else {
        return None;
    };
    let Type::Ptr {
        mutable: true,
        inner,
    } = &view.ty
    else {
        return None;
    };
    let Type::Slice(elem) = inner.as_ref() else {
        return None;
    };
    if mask.ty != **elem || f.locals[2].ty != Type::USIZE {
        return None;
    }
    let (lane, packed) = match elem.as_ref() {
        Type::Int(Int {
            signed: false,
            bits: 8,
        }) => (types::I8, types::I8X16),
        Type::Int(Int {
            signed: false,
            bits: 16,
        }) => (types::I16, types::I16X8),
        Type::Int(Int {
            signed: false,
            bits: 32,
        }) => (types::I32, types::I32X4),
        Type::Int(Int {
            signed: false,
            bits: 64,
        }) => (types::I64, types::I64X2),
        Type::CFloat(32) => (types::F32, types::F32X4),
        Type::CFloat(64) => (types::F64, types::F64X2),
        _ => return None,
    };
    let bytes = i64::from(lane.bytes());
    let [entry, head, body, done] = f.blocks.as_slice() else {
        return None;
    };
    let local = |e: &Expr, id| matches!(e.kind, E::Local(found) if found == id);
    let literal = |e: &Expr, v| matches!(e.kind, E::Int(n) if n == v);
    let element = |e: &Expr| {
        matches!(&e.kind, E::Index(base, index)
        if local(base, 0) && local(index, 2))
    };
    let [init] = entry.instructions.as_slice() else {
        return None;
    };
    if !matches!(&init.kind, I::Live(2, Some(expr)) if literal(expr, 0))
        || !matches!(entry.end, Terminator::Goto(1))
        || !head.instructions.is_empty()
        || !matches!(&head.end, Terminator::Branch { condition, yes: 2, no: 3 }
            if matches!(&condition.kind, E::Binary(BinOp::Lt, a, b)
                if local(a, 2) && matches!(&b.kind, E::Len(base) if local(base, 0))))
        || !matches!(body.end, Terminator::Goto(1))
        || !done.instructions.is_empty()
    {
        return None;
    }
    let [store, increment] = body.instructions.as_slice() else {
        return None;
    };
    let I::Store {
        place,
        value,
        op: AssignOp::Set,
    } = &store.kind
    else {
        return None;
    };
    let (op, left, right) = match &value.kind {
        E::IntBits(op @ (IntBitsOp::Xor | IntBitsOp::And | IntBitsOp::Or), left, right)
            if matches!(elem.as_ref(), Type::Int(_)) =>
        {
            (MapOp::Bitwise(*op), left, right)
        }
        E::Binary(op @ (BinOp::Add | BinOp::Sub | BinOp::Mul), left, right)
            if matches!(elem.as_ref(), Type::CFloat(_)) =>
        {
            (MapOp::Float(*op), left, right)
        }
        _ => return None,
    };
    if !element(place)
        || !element(left)
        || !local(right, 1)
        || !matches!(&increment.kind, I::Store { place, value, op: AssignOp::Add }
            if local(place, 2) && literal(value, 1))
    {
        return None;
    }
    let Terminator::Return(expr) = &done.end else {
        return None;
    };
    let result = match (&f.signature.ret, &expr.kind) {
        (Type::Unit, E::Unit) => None,
        (
            Type::Int(Int {
                signed: true,
                bits: 32,
            }),
            E::Int(n),
        ) if *n <= i32::MAX as u128 => Some(*n as i64),
        _ => return None,
    };
    Some(Plan {
        op,
        lane,
        packed,
        bytes,
        lanes: 16 / bytes,
        result,
    })
}

pub(super) fn lower(builder: &mut FunctionBuilder<'_>, plan: Plan) {
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);
    let [base, len, scalar] =
        <[_; 3]>::try_from(builder.block_params(entry)).expect("checked slice ABI");
    let broadcast = builder.ins().splat(plan.packed, scalar);
    let mut index = builder.ins().iconst(types::I64, 0);
    // Four 128-bit groups per iteration to reduce loop overhead; then one
    // group and an exact scalar remainder. Round down, never read past len.
    for (groups, lanes, ty, mask) in [
        (4, plan.lanes, plan.packed, broadcast),
        (1, plan.lanes, plan.packed, broadcast),
        (1, 1, plan.lane, scalar),
    ] {
        let stride = groups * lanes;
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
        let pos = builder
            .ins()
            .ishl_imm_u(i, plan.bytes.trailing_zeros() as i64);
        let addr = builder.ins().iadd(base, pos);
        for group in 0..groups {
            let offset = (group * lanes * plan.bytes) as i32;
            let flags = MemFlagsData::new();
            let old = builder.ins().load(ty, flags, addr, offset);
            let value = match plan.op {
                MapOp::Bitwise(IntBitsOp::Xor) => builder.ins().bxor(old, mask),
                MapOp::Bitwise(IntBitsOp::And) => builder.ins().band(old, mask),
                MapOp::Bitwise(IntBitsOp::Or) => builder.ins().bor(old, mask),
                MapOp::Float(BinOp::Add) => builder.ins().fadd(old, mask),
                MapOp::Float(BinOp::Sub) => builder.ins().fsub(old, mask),
                MapOp::Float(BinOp::Mul) => builder.ins().fmul(old, mask),
                _ => unreachable!("checked same-lane operation"),
            };
            builder.ins().store(flags, value, addr, offset);
        }
        let next = builder.ins().iadd_imm_u(i, stride);
        builder.ins().jump(head, &[next.into()]);
        builder.seal_block(head);
        builder.switch_to_block(done);
        builder.seal_block(done);
        index = i;
    }
    if let Some(result) = plan.result {
        let value = builder.ins().iconst(types::I32, result);
        builder.ins().return_(&[value]);
    } else {
        builder.ins().return_(&[]);
    }
}
/// Same-lane float addition, with exactly the verified complete-view
/// disjointness required by the existing explicit SIMD implementation.
pub(super) fn auto_float_add(
    program: &Program<'_>,
    f: &Function,
) -> Option<crate::resolve::SimdAdd> {
    use crate::resolve::SimdAdd;
    if program.instrument_trust
        || program.origin(f.id) != f.id
        || f.signature.ffi.is_some()
        || f.signature.foreign.is_some()
        || !f.callees.is_empty()
        || f.signature.ret != Type::Unit
    {
        return None;
    }
    let params = &f.signature.params;
    let index = params.len();
    if !matches!(index, 2 | 3) || f.locals.len() != index + 1 || f.locals[index].ty != Type::USIZE {
        return None;
    }
    let view = |ty: &Type, writable| {
        matches!(ty, Type::Ptr { mutable, inner }
        if *mutable == writable && matches!(inner.as_ref(), Type::Slice(item) if **item == Type::CFloat(32)))
    };
    let output = index - 1;
    if !view(&params[output].ty, true) || !params[..output].iter().all(|p| view(&p.ty, false)) {
        return None;
    }
    let plan = if index == 2 {
        SimdAdd::InPlaceSlice
    } else {
        SimdAdd::Slices
    };
    if !program.strict_simd_noalias(f, plan) {
        return None;
    }
    let [entry, head, body, done] = f.blocks.as_slice() else {
        return None;
    };
    let local = |expr: &Expr, id| matches!(expr.kind, E::Local(found) if found == id);
    let lit = |expr: &Expr, n| matches!(expr.kind, E::Int(found) if found == n);
    let item = |expr: &Expr, id| {
        matches!(&expr.kind, E::Index(base, i)
        if local(base, id) && local(i, index))
    };
    let [init] = entry.instructions.as_slice() else {
        return None;
    };
    if !matches!(&init.kind, I::Live(id, Some(value)) if *id == index && lit(value, 0))
        || !matches!(entry.end, Terminator::Goto(1))
        || !head.instructions.is_empty()
        || !matches!(&head.end, Terminator::Branch { condition, yes: 2, no: 3 }
            if matches!(&condition.kind, E::Binary(BinOp::Lt, a, b)
                if local(a, index) && matches!(&b.kind, E::Len(base) if local(base, output))))
        || !matches!(body.end, Terminator::Goto(1))
        || !done.instructions.is_empty()
        || !matches!(&done.end, Terminator::Return(expr) if matches!(expr.kind, E::Unit))
    {
        return None;
    }
    let [store, step] = body.instructions.as_slice() else {
        return None;
    };
    let I::Store {
        place,
        value,
        op: AssignOp::Set,
    } = &store.kind
    else {
        return None;
    };
    let E::Binary(BinOp::Add, lhs, rhs) = &value.kind else {
        return None;
    };
    let (left, right) = if index == 2 { (output, 0) } else { (0, 1) };
    (item(place, output)
        && item(lhs, left)
        && item(rhs, right)
        && matches!(&step.kind, I::Store { place, value, op: AssignOp::Add }
                    if local(place, index) && lit(value, 1)))
    .then_some(plan)
}
