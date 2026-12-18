//! Dev-only experiment: share the native body of the stock Copy prefix loop.
use super::Program;
use super::{
    AbiParam, FuncId, FunctionBuilder, FunctionBuilderContext, InstBuilder, Linkage, Module,
    ObjectModule, backend_error, ir, layout, types,
};
use crate::{
    VerificationStatus,
    diag::{Diagnostic, Span},
    ir::{Function, Type},
    resolve::TargetKind,
};
use std::collections::HashMap;

const STOCK_MEMORY: &str = include_str!("../../../../../std/src/memory.hue");
const SYMBOL: &str = "hue_copy_prefix_shared";

fn byte_size(ty: &Type, span: Span) -> Option<u32> {
    let size = layout(ty, span).ok()?.size;
    match ty {
        Type::Int(_) | Type::Bool | Type::Char | Type::CFloat(_) => Some(size),
        // Copy only fully initialized bytes. Leave padding, inactive payloads,
        // borrowed views and types with special representations on the old path.
        Type::Record(record)
            if !record.unit_enum
                && record.enum_payloads.is_none()
                && record.enum_variant.is_none()
                && !record.scheduled_task =>
        {
            let fields = record.fields.iter().try_fold(0_u32, |sum, field| {
                sum.checked_add(byte_size(&field.ty, span)?)
            })?;
            (fields == size).then_some(size)
        }
        _ => None,
    }
}

fn stride(
    program: &Program<'_>,
    function: &Function,
    stock: &mut HashMap<usize, bool>,
) -> Option<u32> {
    let origin = program.origin(function.id);
    let original = &program.check.functions[origin].signature;
    let project = &program.check.project;
    let module = program.module(function.id);
    if origin == function.id
        || original.name != "copy_prefix"
        || original.type_params != 1
        || !project.is_std_module(module)
        || project.modules[module].name != "memory"
        || program.check.summaries[origin].status != VerificationStatus::Verified
        || program.address_taken.contains(&function.id)
        || program
            .trait_tables
            .keys()
            .any(|methods| methods.contains(&function.id))
        || function.signature.ret != Type::USIZE
        || function.signature.ffi.is_some()
    {
        return None;
    }
    // Don't substitute lowering for changed std implementations, even if their
    // name and contracts match. This pilot recognizes the compiler's stock std.
    let source = &program.check.sources.files[project.modules[module].file].text;
    if !*stock
        .entry(module)
        .or_insert_with(|| source.lines().eq(STOCK_MEMORY.lines()))
    {
        return None;
    }
    let [source, dest] = function.signature.params.as_slice() else {
        return None;
    };
    let (
        Type::Ptr {
            mutable: false,
            inner: source,
        },
        Type::Ptr {
            mutable: true,
            inner: dest,
        },
    ) = (&source.ty, &dest.ty)
    else {
        return None;
    };
    let (Type::Slice(src), Type::Slice(dst)) = (source.as_ref(), dest.as_ref()) else {
        return None;
    };
    if src != dst {
        return None;
    }
    byte_size(src, function.signature.declaration)
}

pub(super) fn candidates(program: &Program<'_>, release: bool) -> HashMap<usize, u32> {
    if release || program.check.project.target != TargetKind::Hosted {
        return HashMap::new();
    }
    let mut stock = HashMap::new();
    let candidates: HashMap<_, _> = program
        .functions
        .iter()
        .filter_map(|f| Some((f.id, stride(program, f, &mut stock)?)))
        .collect();
    if candidates.len() < 2 {
        HashMap::new()
    } else {
        candidates
    }
}

pub(super) fn declare(
    module: &mut ObjectModule,
    span: Span,
) -> Result<(FuncId, ir::Signature), Diagnostic> {
    let mut signature = module.make_signature();
    signature.params.extend([AbiParam::new(types::I64); 4]);
    let id = module
        .declare_function(SYMBOL, Linkage::Local, &signature)
        .map_err(|e| backend_error(span, e))?;
    Ok((id, signature))
}

pub(super) fn lower(
    module: &ObjectModule,
    func: &mut ir::Function,
    ctx: &mut FunctionBuilderContext,
    id: FuncId,
    signature: ir::Signature,
) {
    func.signature = signature;
    func.name = ir::UserFuncName::user(0, id.as_u32());
    let config = module.target_config();
    let mut builder = FunctionBuilder::new(func, ctx);
    let entry = builder.create_block();
    let copy = builder.create_block();
    let done = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);
    let [src, dst, len, stride] = <[_; 4]>::try_from(builder.block_params(entry)).unwrap();
    builder.ins().brif(len, copy, &[], done, &[]);
    builder.switch_to_block(copy);
    builder.seal_block(copy);
    // Verified slices already provide len initialized source elements and len
    // writable destination elements of this stride, with no overlap.
    let size = builder.ins().imul(len, stride);
    builder.call_memcpy(config, dst, src, size);
    builder.ins().jump(done, &[]);
    builder.switch_to_block(done);
    builder.seal_block(done);
    builder.ins().return_(&[]);
    builder.finalize(config);
}
