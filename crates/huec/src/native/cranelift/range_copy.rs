//! Hosted release lowering for the reviewed primitive scalar specialization of copy_within.
use super::{
    Function, FunctionBuilder, InstBuilder, IntCC, Module, ObjectModule, Program, Type, types,
};
use crate::resolve::TargetKind;
use sha2::{Digest, Sha256};

// Pin the reviewed implementation across compiler rebuilds too. A modified
// library, even one preserving the signature and proof status, uses its own
// body until its semantics have been reviewed and tested again.
const CLONE_SHA256: &str = "8b9f1d12fd2644ed8f91a3661863f4501a31a9acd12defb75e3c9d970a48a42c";

fn reviewed(source: &str) -> bool {
    let digest = Sha256::digest(source.replace("\r\n", "\n").as_bytes());
    format!("{digest:x}") == CLONE_SHA256
}

pub(super) fn eligible(program: &Program<'_>, function: &Function) -> Option<u8> {
    let origin = program.origin(function.id);
    if origin == function.id {
        return None;
    }
    let original = &program.check.functions[origin].signature;
    let project = &program.check.project;
    let module = program.module(function.id);
    if original.name != "copy_within"
        || original.type_params != 1
        || project.target != TargetKind::Hosted
        || project.ape
        || project.firmware.is_some()
        || !project.is_std_module(module)
        || project.modules[module].name != "clone"
        || !program.check.summaries[origin].independently_verified()
        || function.signature.ffi.is_some()
        || function.signature.ret != Type::Bool
    {
        return None;
    }
    let [items, from, to, count] = function.signature.params.as_slice() else {
        return None;
    };
    if ![from, to, count].iter().all(|p| p.ty == Type::USIZE)
        || !reviewed(&program.check.sources.files[project.modules[module].file].text)
    { return None; }
    let Type::Ptr { mutable: true, inner } = &items.ty else { return None; };
    let Type::Slice(element) = inner.as_ref() else { return None; };
    match element.as_ref() {
        Type::Int(int) if matches!(int.bits, 8 | 16 | 32 | 64) => Some(int.bits / 8),
        Type::CFloat(bits @ (32 | 64)) => Some(*bits / 8),
        _ => None,
    }
}

pub(super) fn lower(builder: &mut FunctionBuilder<'_>, module: &ObjectModule, width: u8) {
    let entry = builder.create_block();
    let lengths = builder.create_block();
    let valid = builder.create_block();
    let copy = builder.create_block();
    let success = builder.create_block();
    let invalid = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    let [base, len, from, to, count] = <[_; 5]>::try_from(builder.block_params(entry)).unwrap();
    // The larger start determines the smaller suffix. Check even an empty
    // range before subtracting, and form no addresses on the failure path.
    let last = builder.ins().umax(from, to);
    let mut outside = builder.ins().icmp(IntCC::UnsignedGreaterThan, last, len);
    if width > 1 {
        // All valid slice extents fit native address arithmetic. Refuse a
        // malformed foreign extent before scaling offsets or the byte count.
        let oversized = builder.ins().icmp_imm_u(IntCC::UnsignedGreaterThan, len, (u64::MAX / u64::from(width)) as i64);
        outside = builder.ins().bor(outside, oversized);
    }
    builder.ins().brif(outside, invalid, &[], lengths, &[]);
    builder.switch_to_block(lengths);
    let room = builder.ins().isub(len, last);
    let short = builder.ins().icmp(IntCC::UnsignedGreaterThan, count, room);
    builder.ins().brif(short, invalid, &[], valid, &[]);
    builder.switch_to_block(valid);
    let empty = builder.ins().icmp_imm_u(IntCC::Equal, count, 0);
    let same = builder.ins().icmp(IntCC::Equal, from, to);
    let done = builder.ins().bor(empty, same);
    builder.ins().brif(done, success, &[], copy, &[]);
    builder.switch_to_block(copy);
    let (from, to, count) = if width == 1 { (from, to, count) } else {
        let shift = i64::from(width.trailing_zeros());
        (builder.ins().ishl_imm_u(from, shift), builder.ins().ishl_imm_u(to, shift), builder.ins().ishl_imm_u(count, shift))
    };
    let src = builder.ins().iadd(base, from);
    let dst = builder.ins().iadd(base, to);
    builder.call_memmove(module.target_config(), dst, src, count);
    builder.ins().jump(success, &[]);
    builder.switch_to_block(success);
    let yes = builder.ins().iconst(types::I8, 1);
    builder.ins().return_(&[yes]);
    builder.switch_to_block(invalid);
    let no = builder.ins().iconst(types::I8, 0);
    builder.ins().return_(&[no]);
    builder.seal_all_blocks();
}

#[test]
fn changed_copy_implementation_requires_review_even_after_a_rebuild() {
    let stock = include_str!("../../../../../std/src/clone.hue");
    assert!(reviewed(stock));
    assert!(!reviewed(&stock.replace("to > from", "to < from")));
}
