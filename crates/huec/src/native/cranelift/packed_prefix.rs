//! Elide intermediate record materialization in independently verified
//! sequential component-wise prefix scans. Pack independent components, not
//! the dependent iterations, therefore floating-point addition order is exact.
use super::{
    Function, FunctionBuilder, InstBuilder, IntCC, MemFlagsData, Program, Type, Value, types,
};
use crate::{
    ir::{Expr, ExprKind as E, InstrKind as I, Terminator as T},
    syntax::{AssignOp, BinOp},
};

pub(super) struct Plan {
    fields: usize,
}
fn index(e: &Expr, base: usize, at: impl FnOnce(&Expr) -> bool) -> bool {
    matches!(&e.kind,E::Index(a,b) if local(a,base)&&at(b))
}
fn local(e: &Expr, id: usize) -> bool {
    matches!(e.kind,E::Local(x) if x==id)
}
fn literal(e: &Expr, n: u128) -> bool {
    matches!(e.kind,E::Int(x) if x==n)
}
fn field(e: &Expr, id: usize, at: usize) -> bool {
    matches!(&e.kind,E::Field(b,k) if *k==at&&local(b,id))
}
fn record_add(e: &Expr, sum: usize, value: usize, fields: usize) -> bool {
    let E::Record(items) = &e.kind else {
        return false;
    };
    items.len() == fields
        && items.iter().enumerate().all(|(j, (at, v))| {
            *at == j
                && matches!(&v.kind,E::Binary(BinOp::Add,a,b) if field(a,sum,j)&&field(b,value,j))
        })
}
pub(super) fn eligible(program: &Program<'_>, f: &Function) -> Option<Plan> {
    if program.instrument_trust
        || program.origin(f.id) != f.id
        || !program
            .check
            .summaries
            .get(f.id)
            .is_some_and(|s| s.independently_verified())
        || f.signature.ffi.is_some()
        || f.signature.foreign.is_some()
        || f.signature.type_params != 0
        || !f.callees.is_empty()
        || f.signature.ret != Type::Unit
    {
        return None;
    }
    let [src, dst] = f.signature.params.as_slice() else {
        return None;
    };
    let Type::Ptr {
        mutable: false,
        inner: s,
    } = &src.ty
    else {
        return None;
    };
    let Type::Ptr {
        mutable: true,
        inner: d,
    } = &dst.ty
    else {
        return None;
    };
    let (Type::Slice(s), Type::Slice(d)) = (s.as_ref(), d.as_ref()) else {
        return None;
    };
    if s != d {
        return None;
    }
    let Type::Record(r) = s.as_ref() else {
        return None;
    };
    let fields = r.fields.len();
    if !(2..=4).contains(&fields)
        || !r.invariants.is_empty()
        || r.enum_payloads.is_some()
        || r.fields.iter().any(|f| f.ty != Type::CFloat(32))
    {
        return None;
    }
    let layout = super::layout::layout(s, f.signature.declaration).ok()?;
    if layout.size as usize != fields * 4
        || (0..fields).any(|j| {
            super::layout::field_offset(s, j, f.signature.declaration).ok() != Some((j * 4) as u32)
        })
    {
        return None;
    }
    // The independent proof includes disjoint source/destination, nonempty
    // lengths, and access bounds. Confirm the full CFG and every data effect.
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
    let [initial, first, start, end] = entry.instructions.as_slice() else {
        return None;
    };
    let I::Live(sum, Some(value)) = &initial.kind else {
        return None;
    };
    if !index(value, 0, |e| literal(e, 0)) {
        return None;
    }
    let I::Store {
        place,
        value,
        op: AssignOp::Set,
    } = &first.kind
    else {
        return None;
    };
    if !index(place, 1, |e| literal(e, 0)) || !local(value, *sum) {
        return None;
    }
    let I::Live(i, Some(value)) = &start.kind else {
        return None;
    };
    if !literal(value, 1) || value.ty != Type::USIZE {
        return None;
    }
    let I::Live(limit, Some(value)) = &end.kind else {
        return None;
    };
    if !matches!(&value.kind,E::Len(b) if local(b,1)) {
        return None;
    }
    let [bind] = head.instructions.as_slice() else {
        return None;
    };
    let I::Live(binder, Some(value)) = &bind.kind else {
        return None;
    };
    if !local(value, *i) {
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
    if !matches!(&condition.kind,E::Binary(BinOp::Lt,a,b) if local(a,*i)&&local(b,*limit)) {
        return None;
    }
    let [load, accumulate, store] = body.instructions.as_slice() else {
        return None;
    };
    let I::Live(v, Some(expr)) = &load.kind else {
        return None;
    };
    if !index(expr, 0, |e| local(e, *binder)) {
        return None;
    }
    let I::Store {
        place,
        value,
        op: AssignOp::Set,
    } = &accumulate.kind
    else {
        return None;
    };
    if !local(place, *sum) || !record_add(value, *sum, *v, fields) {
        return None;
    }
    let I::Store {
        place,
        value,
        op: AssignOp::Set,
    } = &store.kind
    else {
        return None;
    };
    if !index(place, 1, |e| local(e, *binder)) || !local(value, *sum) {
        return None;
    }
    let [increment] = step.instructions.as_slice() else {
        return None;
    };
    if !matches!(&increment.kind,I::Store{place,value,op:AssignOp::Add} if local(place,*i)&&literal(value,1))
    {
        return None;
    }
    Some(Plan { fields })
}
fn exact_load(builder: &mut FunctionBuilder<'_>, address: Value, n: usize) -> Value {
    if n == 4 {
        return builder
            .ins()
            .load(types::F32X4, MemFlagsData::new(), address, 0);
    }
    // F64 used solely as a raw 8-byte lane transport; no f64 arithmetic.
    // scalar_to_vector fills the high half with zero. Never read lane four.
    let first = builder
        .ins()
        .load(types::F64, MemFlagsData::new(), address, 0);
    let wide = builder.ins().scalar_to_vector(types::F64X2, first);
    let mut values = builder.ins().bitcast(
        types::F32X4,
        MemFlagsData::new().with_endianness(super::ir::Endianness::Little),
        wide,
    );
    if n == 3 {
        let z = builder
            .ins()
            .load(types::F32, MemFlagsData::new(), address, 8);
        values = builder.ins().insertlane(values, z, 2);
    }
    values
}
fn exact_store(builder: &mut FunctionBuilder<'_>, address: Value, value: Value, n: usize) {
    if n == 4 {
        builder.ins().store(MemFlagsData::new(), value, address, 0);
        return;
    }
    let wide = builder.ins().bitcast(
        types::F64X2,
        MemFlagsData::new().with_endianness(super::ir::Endianness::Little),
        value,
    );
    let first = builder.ins().extractlane(wide, 0);
    builder.ins().store(MemFlagsData::new(), first, address, 0);
    if n == 3 {
        let z = builder.ins().extractlane(value, 2);
        builder.ins().store(MemFlagsData::new(), z, address, 8);
    }
}
pub(super) fn lower(builder: &mut FunctionBuilder<'_>, plan: Plan) {
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);
    let [src, _, dst, len] =
        <[_; 4]>::try_from(builder.block_params(entry)).expect("checked slice ABI");
    let first = exact_load(builder, src, plan.fields);
    exact_store(builder, dst, first, plan.fields);
    let stride = (plan.fields * 4) as i64;
    let head = builder.create_block();
    let body = builder.create_block();
    let done = builder.create_block();
    let i = builder.append_block_param(head, types::I64);
    let sum = builder.append_block_param(head, types::F32X4);
    let src_at = builder.append_block_param(head, types::I64);
    let dst_at = builder.append_block_param(head, types::I64);
    let one = builder.ins().iconst(types::I64, 1);
    let sp = builder.ins().iadd_imm_s(src, stride);
    let dp = builder.ins().iadd_imm_s(dst, stride);
    builder
        .ins()
        .jump(head, &[one.into(), first.into(), sp.into(), dp.into()]);
    builder.switch_to_block(head);
    let active = builder.ins().icmp(IntCC::UnsignedLessThan, i, len);
    builder.ins().brif(active, body, &[], done, &[]);
    builder.switch_to_block(body);
    builder.seal_block(body);
    let local = exact_load(builder, src_at, plan.fields);
    let next_sum = builder.ins().fadd(sum, local);
    exact_store(builder, dst_at, next_sum, plan.fields);
    let next_i = builder.ins().iadd_imm_u(i, 1);
    let next_src = builder.ins().iadd_imm_s(src_at, stride);
    let next_dst = builder.ins().iadd_imm_s(dst_at, stride);
    builder.ins().jump(
        head,
        &[
            next_i.into(),
            next_sum.into(),
            next_src.into(),
            next_dst.into(),
        ],
    );
    builder.seal_block(head);
    builder.switch_to_block(done);
    builder.seal_block(done);
    builder.ins().return_(&[]);
}
