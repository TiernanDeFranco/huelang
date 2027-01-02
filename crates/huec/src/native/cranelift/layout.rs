use super::unsupported;
use crate::{
    diag::{Diagnostic, Span},
    ir::{Expr, ExprKind as E, Function, InstrKind as I, Terminator, Type},
};
use cranelift_codegen::ir::{self, AbiParam, types};
use cranelift_module::Module;
use cranelift_object::ObjectModule;

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub(super) size: u32,
    pub(super) align: u32,
}

impl Layout {
    fn new(size: u64, align: u32, span: Span) -> Result<Self, Diagnostic> {
        if size == 0 || size > i32::MAX as u64 || !align.is_power_of_two() {
            return Err(unsupported(
                span,
                "object exceeds the native size or alignment limit",
            ));
        }
        Ok(Self {
            size: size as u32,
            align,
        })
    }
}

pub(super) fn scalar(ty: &Type) -> Option<ir::Type> {
    if ty.boxed_payload().is_some() || ty.optional_boxed_payload().is_some() {
        return Some(types::I64);
    }
    match ty {
        Type::Int(integer) => ir::Type::int(u16::from(integer.bits)),
        Type::Bool => Some(types::I8),
        Type::Char => Some(types::I32),
        Type::CFloat(32) => Some(types::F32),
        Type::CFloat(64) => Some(types::F64),
        Type::Simd(lane, count) => match (&**lane, *count) {
            (Type::CFloat(32), 4) => Some(types::F32X4),
            (Type::CFloat(64), 2) => Some(types::F64X2),
            (Type::Int(int), 16) if int.bits == 8 => Some(types::I8X16),
            (Type::Int(int), 8) if int.bits == 16 => Some(types::I16X8),
            (Type::Int(int), 4) if int.bits == 32 => Some(types::I32X4),
            (Type::Int(int), 2) if int.bits == 64 => Some(types::I64X2),
            (Type::RawPtr{..},2)=>Some(types::I64X2),
            _ => None,
        },
        Type::SimdMask(lane, count) => {
            let bits = match &**lane {
                Type::CFloat(bits) => *bits,
                Type::Int(int) => int.bits,
                _ => return None,
            };
            match (bits, *count) {
                (8, 16) => Some(types::I8X16),
                (16, 8) => Some(types::I16X8),
                (32, 4) => Some(types::I32X4),
                (64, 2) => Some(types::I64X2),
                _ => None,
            }
        }
        Type::Ptr { .. } if crate::ffi::c_str_view(ty) => Some(types::I64),
        Type::RawPtr { .. } if crate::ffi::c_raw_address(ty) => Some(types::I64),
        Type::Ptr { inner, .. } | Type::RawPtr { inner, .. }
            if !matches!(inner.as_ref(), Type::Slice(_) | Type::Str | Type::CStr) =>
        {
            Some(types::I64)
        }
        Type::Function { .. } => Some(types::I64),
        _ => None,
    }
}

pub(super) fn is_slice(ty: &Type) -> bool {
    matches!(ty, Type::Ptr { inner, .. } if matches!(inner.as_ref(), Type::Slice(_)))
}

pub(super) fn is_pair(ty: &Type) -> bool {
    is_slice(ty)
        || super::super::utf8_view(ty)
        || matches!(
            ty,
            Type::TraitRef(_) | Type::TraitOwner(_) | Type::DataArray(..)
        )
}

pub(super) fn slice_element(ty: &Type, span: Span) -> Result<&Type, Diagnostic> {
    if let Type::Ptr { inner, .. } = ty
        && let Type::Slice(item) = inner.as_ref()
    {
        return Ok(item);
    }
    Err(unsupported(
        span,
        "range view requires a native slice reference",
    ))
}

pub(super) fn layout(ty: &Type, span: Span) -> Result<Layout, Diagnostic> {
    if let Some(ty) = scalar(ty) {
        return Ok(Layout {
            size: ty.bytes(),
            align: ty.bytes(),
        });
    }
    if is_pair(ty) {
        return Ok(Layout { size: 16, align: 8 });
    }
    if matches!(
        ty,
        Type::OwnedString | Type::HashMap(_) | Type::HeapArray(_)
    ) {
        return Ok(Layout { size: 24, align: 8 });
    }
    if matches!(ty, Type::TraitInline(_)) {
        let descriptor = crate::layout::value(ty).expect("concrete trait layout");
        return Layout::new(descriptor.size, descriptor.align as u32, span);
    }
    match ty {
        Type::Unit => Ok(Layout { size: 1, align: 1 }),
        Type::Simd(..) | Type::SimdMask(..) => {
            let shape =
                crate::layout::value(ty).ok_or_else(|| unsupported(span, "invalid SIMD layout"))?;
            Layout::new(shape.size, shape.align as u32, span)
        }
        Type::Inline(inner, count) if !inner.needs_drop() => {
            let element = layout(inner, span)?;
            let size = u64::from(element.size).saturating_mul((*count).max(1) as u64);
            Layout::new(size, element.align, span)
        }
        Type::Option(payload) if payload.is_copy() || super::super::tagged_owner(ty) => {
            let payload = layout(payload, span)?;
            Layout::new(
                u64::from(payload.align) + u64::from(payload.size),
                payload.align,
                span,
            )
        }
        Type::Record(record) => {
            let native = record
                .native_layout()
                .ok_or_else(|| unsupported(span, "record has no direct native representation"))?;
            Layout::new(native.size, native.align as u32, span)
        }
        _ => Err(unsupported(
            span,
            format!("type '{ty}' has no direct native representation"),
        )),
    }
}

pub(super) fn field_offset(ty: &Type, field: usize, span: Span) -> Result<u32, Diagnostic> {
    let Type::Record(record) = ty else {
        return Err(unsupported(
            span,
            "field selection has no native record layout",
        ));
    };
    let offset = record
        .native_layout()
        .and_then(|native| native.offsets.get(field))
        .copied()
        .ok_or_else(|| unsupported(span, "field has no direct native representation"))?;
    u32::try_from(offset)
        .map_err(|_| unsupported(span, "field offset exceeds the native size limit"))
}

pub(super) fn payload_offset(ty: &Type, span: Span) -> Result<u32, Diagnostic> {
    Ok(layout(ty, span)?.align)
}

pub(super) fn data_stack_region(
    element: Layout,
    capacity: usize,
    span: Span,
) -> Result<Layout, Diagnostic> {
    let size = u64::from(element.size).saturating_mul(capacity.max(1) as u64);
    Layout::new(size, element.align, span)
}

#[derive(Clone, Copy)]
pub(super) enum AbiValue {
    Unit,
    Scalar(AbiParam),
    Pair,
    // Private Hue calls use a caller-owned copy. Win64 C aggregates too
    // large for one register use the same transport with stronger alignment.
    Indirect(Layout),
    // C small records are transported in the low bits of an integer slot.
    Packed(Layout, ir::Type),
}

impl AbiValue {
    fn extend(self, destination: &mut Vec<AbiParam>) {
        match self {
            Self::Unit => {}
            Self::Scalar(param) => destination.push(param),
            Self::Pair => {
                destination.extend([AbiParam::new(types::I64), AbiParam::new(types::I64)])
            }
            Self::Indirect(_) => destination.push(AbiParam::new(types::I64)),
            Self::Packed(_, register) => destination.push(AbiParam::new(register)),
        }
    }
}

pub(super) struct Abi {
    pub(super) params: Vec<AbiValue>,
    pub(super) result: AbiValue,
    pub(super) signature: ir::Signature,
    foreign: bool,
    pub(super) heap_array_result: bool,
}

impl Abi {
    pub(super) fn new<'a>(
        module: &ObjectModule,
        params: impl IntoIterator<Item = &'a Type>,
        ret: &Type,
        foreign: bool,
        span: Span,
    ) -> Result<Self, Diagnostic> {
        let params: Vec<_> = params
            .into_iter()
            .map(|ty| value_abi(ty, foreign, span))
            .collect::<Result<_, _>>()?;
        let result = value_abi(ret, foreign, span)?;
        let mut signature = module.make_signature();
        if let AbiValue::Indirect(_) = result {
            result.extend(&mut signature.params);
            if foreign {
                // The native ABI returns the hidden result address in RAX.
                result.extend(&mut signature.returns);
            }
        } else {
            result.extend(&mut signature.returns);
        }
        for parameter in &params {
            parameter.extend(&mut signature.params);
        }
        Ok(Self {
            params,
            result,
            signature,
            foreign,
            heap_array_result: matches!(ret,Type::HeapArray(_)),
        })
    }

    pub(super) fn returns_address(&self) -> bool {
        self.foreign && matches!(self.result, AbiValue::Indirect(_))
    }

    pub(super) fn hue_compatible(&self) -> bool {
        !self.foreign
            || self
                .params
                .iter()
                .chain([&self.result])
                .all(|value| matches!(value, AbiValue::Unit | AbiValue::Scalar(_)))
    }
}

pub(super) fn value_abi(ty: &Type, foreign: bool, span: Span) -> Result<AbiValue, Diagnostic> {
    if foreign && matches!(ty, Type::Simd(..) | Type::SimdMask(..)) {
        return Err(unsupported(
            span,
            "portable SIMD values do not have a foreign ABI; use an explicit scalar/array bridge",
        ));
    }
    if matches!(ty, Type::DataArray(..)) || foreign && matches!(ty, Type::HeapArray(_)) {
        return Err(unsupported(span, "the owning value requires local storage"));
    }
    if *ty == Type::Unit {
        return Ok(AbiValue::Unit);
    }
    if let Some(native) = scalar(ty) {
        let param = AbiParam::new(native);
        return Ok(AbiValue::Scalar(match ty {
            Type::Int(integer) if integer.bits < 32 && integer.signed => param.sext(),
            Type::Int(integer) if integer.bits < 32 => param.uext(),
            Type::Bool => param.uext(),
            _ => param,
        }));
    }
    if if foreign {
        crate::ffi::c_slice_element(ty).is_some()
    } else {
        is_pair(ty)
    } {
        return Ok(AbiValue::Pair);
    }
    let mut layout = layout(ty, span)?;
    if !foreign {
        return Ok(AbiValue::Indirect(layout));
    }
    if !matches!(ty, Type::Record(record) if record.c_layout.is_some())
        && !matches!(ty, Type::Inline(..))
    {
        return Err(unsupported(
            span,
            format!("foreign value '{ty}' needs a scalar, thin pointer, or C-layout aggregate"),
        ));
    }
    if cfg!(windows) {
        if matches!(layout.size, 1 | 2 | 4 | 8) {
            let register = ir::Type::int((layout.size * 8) as u16).unwrap();
            return Ok(AbiValue::Packed(layout, register));
        }
        layout.align = layout.align.max(16);
        return Ok(AbiValue::Indirect(layout));
    }
    if layout.size <= 8 && c_integer_aggregate(ty) {
        // A single INTEGER eightbyte follows the same placement rules as
        // an integer parameter even when no argument register remains.
        let register = ir::Type::int((layout.size.next_power_of_two() * 8) as u16).unwrap();
        return Ok(AbiValue::Packed(layout, register));
    }
    Err(unsupported(
        span,
        "SysV by-value C aggregates currently require a single INTEGER eightbyte; use a pointer or the C backend",
    ))
}

fn c_integer_aggregate(ty: &Type) -> bool {
    match ty {
        Type::Int(_) | Type::RawPtr { .. } => true,
        Type::Inline(item, _) => c_integer_aggregate(item),
        Type::Record(record) if record.c_layout.is_some() => record
            .fields
            .iter()
            .all(|field| c_integer_aggregate(&field.ty)),
        _ => false,
    }
}

pub(super) fn addressed_locals(function: &Function) -> Vec<bool> {
    let mut addressed = vec![false; function.locals.len()];
    for block in &function.blocks {
        for instruction in &block.instructions {
            match &instruction.kind {
                I::Live(_, Some(value)) | I::Eval(value) | I::Destroy(value) => {
                    find_addresses(value, &mut addressed)
                }
                I::Store { place, value, .. } => {
                    find_addresses(place, &mut addressed);
                    find_addresses(value, &mut addressed);
                }
                _ => {}
            }
        }
        match &block.end {
            Terminator::Branch { condition, .. } | Terminator::Return(condition) => {
                find_addresses(condition, &mut addressed)
            }
            _ => {}
        }
    }
    addressed
}

fn find_addresses(expr: &Expr, addressed: &mut [bool]) {
    match &expr.kind {
        E::Borrow { place, .. } => {
            if let E::Local(id) = place.kind {
                addressed[id] = true;
            }
            find_addresses(place, addressed);
        }
        E::Deref(value)
        | E::PackTraitRef {
            reference: value, ..
        }
        | E::PackTraitOwner { owner: value, .. }
        | E::PackTraitInline { value, .. }
        | E::BorrowTraitOwner(value)
        | E::BorrowTraitInline(value)
        | E::TraitOwnerData(value)
        | E::Alloc(value)
        | E::Neg(value)
        | E::IntCast(value)
        | E::EnumRetype(value)
        | E::Not(value)
        | E::Field(value, _)
        | E::Len(value)
        | E::DataCapacity(value)
        | E::Some(value)
        | E::StringFromBytes(value)
        | E::Slice(value)
        | E::Inner(value)
        | E::DataPop(value)
        | E::DataClear(value)
        | E::RawIsNull(value)
        | E::RawToRef { pointer: value, .. } => find_addresses(value, addressed),
        E::Binary(_, left, right)
        | E::IntBits(_, left, right)
        | E::Index(left, right)
        | E::DataTruncate(left,right)
        | E::DataRemove(left,right)
        | E::TryPush(left, right)
        | E::PushWithinCapacity(left, right)
        | E::DataPush {
            array: left,
            item: right,
            ..
        }
        | E::RawInit {
            pointer: left,
            value: right,
        } => {
            find_addresses(left, addressed);
            find_addresses(right, addressed);
        }
        E::Subslice { base, start, end } => {
            find_addresses(base, addressed);
            find_addresses(start, addressed);
            find_addresses(end, addressed);
        }
        E::HashMap(_, args)
        | E::OwnedString(_, args)
        | E::Array(args)
        | E::Simd(_, args)
        | E::HeapArray(args)
        | E::DataArray(args)
        | E::Call(_, args, _, _) => args.iter().for_each(|arg| find_addresses(arg, addressed)),
        E::Record(fields) => fields
            .iter()
            .for_each(|(_, field)| find_addresses(field, addressed)),
        E::CallIndirect(target, args, _) => {
            find_addresses(target, addressed);
            args.iter().for_each(|arg| find_addresses(arg, addressed));
        }
        E::CallTrait { receiver, args, .. } => {
            find_addresses(receiver, addressed);
            args.iter().for_each(|arg| find_addresses(arg, addressed));
        }
        E::InlineC(inline) => inline
            .arguments
            .iter()
            .for_each(|arg| find_addresses(arg, addressed)),
        _ => {}
    }
}
