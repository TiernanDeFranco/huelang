//! Stable SIMD compaction of verified, fixed-extent numeric record lanes.
//! Recognize the complete loop and its return, not the name of a function.
//! Source fields are separate from the destination, and only matched indices
//! are written. The original proof has already checked both scalar cursors.
use super::{
    FloatCC, Function, FunctionBuilder, Ieee32, InstBuilder, IntCC, MemFlagsData, Program, Type,
    Value, types,
};
use crate::{
    ir::{Expr, ExprKind as E, InstrKind as I, Int, Terminator as T},
    syntax::{AssignOp, BinOp},
};

#[derive(Clone, Copy)]
struct Compare {
    lane: usize,
    cc: FloatCC,
    value: u32,
}
pub(super) struct Plan {
    cap: i64,
    source: [i64; 2],
    output: i64,
    compares: Vec<Compare>,
}
fn local(e: &Expr, id: usize) -> bool {
    matches!(e.kind,E::Local(x) if x==id)
}
fn integer(e: &Expr, n: u128) -> bool {
    matches!(e.kind,E::Int(x) if x==n)
}
fn index_field(e: &Expr, pointer: usize, index: usize) -> Option<(usize, usize)> {
    let E::Index(base, at) = &e.kind else {
        return None;
    };
    if !local(at, index) {
        return None;
    }
    let E::Field(frame, field) = &base.kind else {
        return None;
    };
    let E::Deref(ptr) = &frame.kind else {
        return None;
    };
    if !local(ptr, pointer) {
        return None;
    }
    let Type::Inline(_, len) = &base.ty else {
        return None;
    };
    Some((*field, *len))
}
fn is_inc(i: &crate::ir::Instr, id: usize) -> bool {
    matches!(&i.kind,I::Store{place,value,op:AssignOp::Add} if local(place,id)&&integer(value,1))
}
fn literal(e: &Expr) -> Option<u32> {
    if e.ty != Type::CFloat(32) {
        return None;
    }
    match &e.kind {
        E::Int(n) => u32::try_from(*n).ok(),
        E::Neg(x) => Some(literal(x)? ^ 0x80000000),
        _ => None,
    }
}
fn predicates(expr: &Expr, ids: [usize; 2], out: &mut Vec<Compare>) -> Option<()> {
    let E::Binary(op, a, b) = &expr.kind else {
        return None;
    };
    if *op == BinOp::And {
        predicates(a, ids, out)?;
        predicates(b, ids, out)?;
        return Some(());
    }
    if out.len() >= 8 || a.ty != Type::CFloat(32) || expr.ty != Type::Bool {
        return None;
    }
    let lane = ids.iter().position(|id| local(a, *id))?;
    let value = literal(b)?;
    let cc = match op {
        BinOp::Ge => FloatCC::GreaterThanOrEqual,
        BinOp::Le => FloatCC::LessThanOrEqual,
        BinOp::Gt => FloatCC::GreaterThan,
        BinOp::Lt => FloatCC::LessThan,
        BinOp::Eq => FloatCC::Equal,
        BinOp::Ne => FloatCC::NotEqual,
        _ => return None,
    };
    out.push(Compare { lane, cc, value });
    Some(())
}
pub(super) fn eligible(program: &Program<'_>, f: &Function) -> Option<Plan> {
    if program.instrument_trust
        || program.origin(f.id) != f.id
        || !program
            .check
            .summaries
            .get(f.id)
            .is_some_and(|s| s.independently_verified())
        || f.signature.foreign.is_some()
        || f.signature.type_params != 0
        || !f.callees.is_empty()
        || f.signature.ret != Type::USIZE
    {
        return None;
    }
    let [frame, origin] = f.signature.params.as_slice() else {
        return None;
    };
    if origin.ty != Type::USIZE {
        return None;
    }
    let (inner, raw) = match &frame.ty {
        Type::Ptr {
            mutable: true,
            inner,
        } => (inner.as_ref(), false),
        Type::RawPtr {
            mutable: true,
            inner,
        } => (inner.as_ref(), true),
        _ => return None,
    };
    let Type::Record(record) = inner else {
        return None;
    };
    if !record.invariants.is_empty() || record.enum_payloads.is_some() {
        return None;
    }
    let [entry, head, body, done, yes, no, join] = f.blocks.as_slice() else {
        return None;
    };
    if entry.end != T::Goto(1)
        || !head.instructions.is_empty()
        || yes.end != T::Goto(6)
        || no.end != T::Goto(6)
        || !no.instructions.is_empty()
        || join.end != T::Goto(1)
    {
        return None;
    }
    let (pointer, initial) = if raw {
        let (first, rest) = entry.instructions.split_first()?;
        let I::Live(p, Some(expr)) = &first.kind else {
            return None;
        };
        if !matches!(&expr.kind,E::RawToRef{pointer,mutable:true} if local(pointer,0)) {
            return None;
        }
        (*p, rest)
    } else {
        (0, entry.instructions.as_slice())
    };
    let [x0, y0, init_i, init_n] = initial else {
        return None;
    };
    let I::Live(x, Some(xv)) = &x0.kind else {
        return None;
    };
    let I::Live(y, Some(yv)) = &y0.kind else {
        return None;
    };
    if xv.ty != Type::CFloat(32) || yv.ty != xv.ty {
        return None;
    }
    let (xf, xlen) = index_field(xv, pointer, 1)?;
    let (yf, ylen) = index_field(yv, pointer, 1)?;
    let I::Live(i, Some(iv)) = &init_i.kind else {
        return None;
    };
    let I::Live(n, Some(nv)) = &init_n.kind else {
        return None;
    };
    if iv.ty != Type::USIZE || nv.ty != Type::USIZE || !integer(iv, 0) || !integer(nv, 0) {
        return None;
    }
    let T::Branch {
        condition,
        yes: 2,
        no: 3,
    } = &head.end
    else {
        return None;
    };
    let E::Binary(BinOp::Lt, index, bound) = &condition.kind else {
        return None;
    };
    let E::Int(cap) = bound.kind else {
        return None;
    };
    let cap = usize::try_from(cap).ok()?;
    if cap < 4 || cap > (i32::MAX as usize / 4) || cap > xlen || cap > ylen || !local(index, *i) {
        return None;
    }
    let [dx, dy] = body.instructions.as_slice() else {
        return None;
    };
    let I::Live(dxid, Some(dxv)) = &dx.kind else {
        return None;
    };
    let I::Live(dyid, Some(dyv)) = &dy.kind else {
        return None;
    };
    for (v, field, len, center) in [(dxv, xf, xlen, *x), (dyv, yf, ylen, *y)] {
        let E::Binary(BinOp::Sub, a, b) = &v.kind else {
            return None;
        };
        if v.ty != Type::CFloat(32)
            || index_field(a, pointer, *i) != Some((field, len))
            || !local(b, center)
        {
            return None;
        }
    }
    let T::Branch {
        condition,
        yes: 4,
        no: 5,
    } = &body.end
    else {
        return None;
    };
    let mut compares = Vec::new();
    predicates(condition, [*dxid, *dyid], &mut compares)?;
    let [store, advance] = yes.instructions.as_slice() else {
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
    let (of, olen) = index_field(place, pointer, *n)?;
    if place.ty
        != (Type::Int(Int {
            signed: false,
            bits: 32,
        }))
        || of == xf
        || of == yf
        || cap > olen
        || !matches!(&value.kind,E::IntCast(expr) if local(expr,*i))
        || !is_inc(advance, *n)
    {
        return None;
    }
    let [step] = join.instructions.as_slice() else {
        return None;
    };
    if !is_inc(step, *i) {
        return None;
    }
    let T::Return(ret) = &done.end else {
        return None;
    };
    match done.instructions.as_slice() {
        [] if local(ret, *n) => {}
        [one] if matches!(&one.kind,I::Live(id,Some(v)) if local(v,*n)&&local(ret,*id)) => {}
        _ => return None,
    }
    // Every read and write is within distinct ordinary fixed-array fields.
    // Validate physical offsets as well as the source shape; no assumed aliasing.
    let offset = |id| {
        super::layout::field_offset(inner, id, f.signature.declaration)
            .ok()
            .map(i64::from)
    };
    let source = [offset(xf)?, offset(yf)?];
    let output = offset(of)?;
    let extent = cap as i64 * 4;
    if source
        .iter()
        .any(|s| *s < output + extent && output < *s + extent)
    {
        return None;
    }
    Some(Plan {
        cap: cap as i64,
        source,
        output,
        compares,
    })
}

fn mask(
    builder: &mut FunctionBuilder<'_>,
    plan: &Plan,
    delta: [Value; 2],
    packed_literals: Option<&[Value]>,
) -> Value {
    let mut all = None;
    for (i, cmp) in plan.compares.iter().enumerate() {
        let literal = if let Some(literals) = packed_literals {
            literals[i]
        } else {
            builder.ins().f32const(Ieee32::with_bits(cmp.value))
        };
        let value = builder.ins().fcmp(cmp.cc, delta[cmp.lane], literal);
        all = Some(if let Some(prior) = all {
            builder.ins().band(prior, value)
        } else {
            value
        });
    }
    all.expect("recognized nonempty predicate")
}
// All compared values are ordinary, nonvolatile reads of the two source
// fields established in the plan. Evaluate one axis for a whole group first;
// if it has no passing lanes, the other axis cannot contribute any output.
fn axis_mask(
    builder: &mut FunctionBuilder<'_>,
    plan: &Plan,
    delta: Value,
    literals: &[Value],
    lane: usize,
) -> Value {
    let mut all = None;
    for (i, cmp) in plan
        .compares
        .iter()
        .enumerate()
        .filter(|(_, c)| c.lane == lane)
    {
        let v = builder.ins().fcmp(cmp.cc, delta, literals[i]);
        all = Some(if let Some(prev) = all {
            builder.ins().band(prev, v)
        } else {
            v
        });
    }
    all.expect("axis has a comparison")
}
pub(super) fn lower(builder: &mut FunctionBuilder<'_>, plan: Plan) {
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);
    let [frame, origin] =
        <[_; 2]>::try_from(builder.block_params(entry)).expect("checked record ABI");
    let source = plan
        .source
        .map(|offset| builder.ins().iadd_imm_s(frame, offset));
    let out = builder.ins().iadd_imm_s(frame, plan.output);
    let origin_bytes = builder.ins().ishl_imm_u(origin, 2);
    let centers = source.map(|p| {
        let ptr = builder.ins().iadd(p, origin_bytes);
        builder.ins().load(types::F32, MemFlagsData::new(), ptr, 0)
    });
    let packed_centers = centers.map(|v| builder.ins().splat(types::F32X4, v));
    let packed_literals: Vec<_> = plan
        .compares
        .iter()
        .map(|cmp| {
            let scalar = builder.ins().f32const(Ieee32::with_bits(cmp.value));
            builder.ins().splat(types::F32X4, scalar)
        })
        .collect();
    // Independent packed comparisons can execute together. For large scans
    // collect four 4-lane masks before branching, preserving ascending index
    // order while reducing loop-control and sparse-mask branches.
    let group = if plan.cap >= 64 { 16 } else { 4 };
    let packed_end = plan.cap & !(group - 1);
    // Every bit set means the stable compaction is exactly a contiguous
    // sequence of IDs. Materialize that vector once; no padding stores.
    let full_lanes = if group >= 16 {
        let zero = builder.ins().iconst(types::I32, 0);
        let mut lane_ids = builder.ins().splat(types::I32X4, zero);
        for lane in 1..4 {
            let index = builder.ins().iconst(types::I32, lane);
            lane_ids = builder.ins().insertlane(lane_ids, index, lane as u8);
        }
        let four = builder.ins().iconst(types::I32, 4);
        let step = builder.ins().splat(types::I32X4, four);
        Some((lane_ids, step))
    } else {
        None
    };

    let zero = builder.ins().iconst(types::I64, 0);
    let mut count = zero;
    // Four or sixteen packed values per scan. A sparse mask skips output entirely;
    // ctz extracts selected lane indices in ascending order without padding writes.
    let head = builder.create_block();
    let body = builder.create_block();
    let select = builder.create_block();
    let hit = builder.create_block();
    let next = builder.create_block();
    let done = builder.create_block();
    let i = builder.append_block_param(head, types::I64);
    let n = builder.append_block_param(head, types::I64);
    let bits = builder.append_block_param(select, types::I32);
    let used = builder.append_block_param(select, types::I64);
    let next_n = builder.append_block_param(next, types::I64);
    builder.ins().jump(head, &[zero.into(), count.into()]);
    builder.switch_to_block(head);
    let active = builder
        .ins()
        .icmp_imm_u(IntCC::UnsignedLessThan, i, packed_end);
    builder.ins().brif(active, body, &[], done, &[]);
    builder.switch_to_block(body);
    builder.seal_block(body);
    let byte_i = builder.ins().ishl_imm_u(i, 2);
    let bases = source.map(|ptr| builder.ins().iadd(ptr, byte_i));
    let first = plan.compares[0].lane;
    let other = 1 - first;
    let high = if group >= 16 && plan.compares.iter().any(|c| c.lane == other) {
        let mut masks = Vec::with_capacity((group / 4) as usize);
        let mut any = None;
        for chunk in 0..group / 4 {
            let v = builder.ins().load(
                types::F32X4,
                MemFlagsData::new(),
                bases[first],
                (chunk * 16) as i32,
            );
            let d = builder.ins().fsub(v, packed_centers[first]);
            let m = axis_mask(builder, &plan, d, &packed_literals, first);
            masks.push(m);
            any = Some(if let Some(old) = any {
                builder.ins().bor(old, m)
            } else {
                m
            });
        }
        let bits = builder
            .ins()
            .vhigh_bits(types::I32, any.expect("nonempty group"));
        let need_other = builder.ins().icmp_imm_u(IntCC::NotEqual, bits, 0);
        let second = builder.create_block();
        builder
            .ins()
            .brif(need_other, second, &[], next, &[n.into()]);
        builder.switch_to_block(second);
        builder.seal_block(second);
        let mut high = None;
        for (chunk, m) in masks.into_iter().enumerate() {
            let v = builder.ins().load(
                types::F32X4,
                MemFlagsData::new(),
                bases[other],
                (chunk * 16) as i32,
            );
            let d = builder.ins().fsub(v, packed_centers[other]);
            let m2 = axis_mask(builder, &plan, d, &packed_literals, other);
            let both = builder.ins().band(m, m2);
            let mut bits = builder.ins().vhigh_bits(types::I32, both);
            if chunk != 0 {
                bits = builder.ins().ishl_imm_u(bits, (chunk * 4) as i64);
            }
            high = Some(if let Some(old) = high {
                builder.ins().bor(old, bits)
            } else {
                bits
            });
        }
        high.expect("nonempty packed group")
    } else {
        let mut high = None;
        for chunk in 0..group / 4 {
            let loaded = bases.map(|addr| {
                builder
                    .ins()
                    .load(types::F32X4, MemFlagsData::new(), addr, (chunk * 16) as i32)
            });
            let delta = [
                builder.ins().fsub(loaded[0], packed_centers[0]),
                builder.ins().fsub(loaded[1], packed_centers[1]),
            ];
            let m = mask(builder, &plan, delta, Some(&packed_literals));
            let mut bits = builder.ins().vhigh_bits(types::I32, m);
            if chunk != 0 {
                bits = builder.ins().ishl_imm_u(bits, (chunk * 4) as i64);
            }
            high = Some(if let Some(prior) = high {
                builder.ins().bor(prior, bits)
            } else {
                bits
            });
        }
        high.expect("nonempty packed group")
    };
    if let Some((lanes, step)) = full_lanes {
        let all = builder
            .ins()
            .icmp_imm_u(IntCC::Equal, high, (1i64 << group) - 1);
        let full = builder.create_block();
        builder
            .ins()
            .brif(all, full, &[], select, &[high.into(), n.into()]);
        builder.switch_to_block(full);
        builder.seal_block(full);
        let start = builder.ins().ireduce(types::I32, i);
        let start = builder.ins().splat(types::I32X4, start);
        let mut ids = builder.ins().iadd(start, lanes);
        let byte_n = builder.ins().ishl_imm_u(n, 2);
        let addr = builder.ins().iadd(out, byte_n);
        for chunk in 0..group / 4 {
            builder
                .ins()
                .store(MemFlagsData::new(), ids, addr, (chunk * 16) as i32);
            if chunk + 1 < group / 4 {
                ids = builder.ins().iadd(ids, step);
            }
        }
        let used = builder.ins().iadd_imm_u(n, group);
        builder.ins().jump(next, &[used.into()]);
    } else {
        builder.ins().jump(select, &[high.into(), n.into()]);
    }
    builder.switch_to_block(select);
    let found = builder.ins().icmp_imm_u(IntCC::NotEqual, bits, 0);
    builder.ins().brif(found, hit, &[], next, &[used.into()]);
    builder.switch_to_block(hit);
    builder.seal_block(hit);
    let lane = builder.ins().ctz(bits);
    let lane = builder.ins().uextend(types::I64, lane);
    let id = builder.ins().iadd(i, lane);
    let id = builder.ins().ireduce(types::I32, id);
    let pos = builder.ins().ishl_imm_u(used, 2);
    let addr = builder.ins().iadd(out, pos);
    builder.ins().store(MemFlagsData::new(), id, addr, 0);
    let advance = builder.ins().iadd_imm_u(used, 1);
    let minus = builder.ins().iadd_imm_s(bits, -1);
    let rest = builder.ins().band(bits, minus);
    builder.ins().jump(select, &[rest.into(), advance.into()]);
    builder.seal_block(select);
    builder.switch_to_block(next);
    builder.seal_block(next);
    let advance = builder.ins().iadd_imm_u(i, group);
    builder.ins().jump(head, &[advance.into(), next_n.into()]);
    builder.seal_block(head);
    builder.switch_to_block(done);
    builder.seal_block(done);
    count = n;
    // Known fixed remainder: exact scalar reads and stores, zero extra lanes.
    for i in packed_end..plan.cap {
        let delta = std::array::from_fn(|k| {
            let v = builder
                .ins()
                .load(types::F32, MemFlagsData::new(), source[k], (i * 4) as i32);
            builder.ins().fsub(v, centers[k])
        });
        let selected = mask(builder, &plan, delta, None);
        let write = builder.create_block();
        let join = builder.create_block();
        let after = builder.append_block_param(join, types::I64);
        builder
            .ins()
            .brif(selected, write, &[], join, &[count.into()]);
        builder.switch_to_block(write);
        builder.seal_block(write);
        let id = builder.ins().iconst(types::I32, i);
        let pos = builder.ins().ishl_imm_u(count, 2);
        let addr = builder.ins().iadd(out, pos);
        builder.ins().store(MemFlagsData::new(), id, addr, 0);
        let next = builder.ins().iadd_imm_u(count, 1);
        builder.ins().jump(join, &[next.into()]);
        builder.switch_to_block(join);
        builder.seal_block(join);
        count = after;
    }
    builder.ins().return_(&[count]);
}
