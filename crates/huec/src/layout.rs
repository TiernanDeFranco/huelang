//! Layout of concrete values shared by the native x64 backends.

use crate::{
    ffi::CLayout,
    ir::{RecordField, Type},
};

pub(crate) const MAX_SIZE: u64 = i32::MAX as u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    pub size: u64,
    pub align: u64,
}

/// A region whose concrete hosted native representation is guaranteed to be
/// private to one invocation (small frame storage or virtual spill).
pub(crate) fn activation_data_stack(ty:&Type)->Option<Layout>{
    let Type::DataArray(item,capacity)=ty else{return None};
    let item=value(item)?;
    let size=item.size.checked_mul(*capacity as u64)?;
    (item.align<=16 && size>0 && size<=2*1024*1024*1024).then_some(Layout{size,align:item.align})
}

fn align_up(value: u64, align: u64) -> Option<u64> {
    value.checked_add(align - 1).map(|n| n & !(align - 1))
}

pub(crate) fn value(ty: &Type) -> Option<Layout> {
    let (size, align) = match ty {
        Type::Unit | Type::Bool => (1, 1),
        Type::Char => (4, 4),
        Type::Int(int) => {
            let width = u64::from(int.bits / 8);
            (width, width)
        }
        Type::CFloat(32) => (4, 4),
        Type::CFloat(64) => (8, 8),
        Type::Simd(lane, count) | Type::SimdMask(lane, count) => {
            let bytes = Type::simd_bytes(lane, *count)? as u64;
            let align = bytes.next_power_of_two().min(16);
            (align_up(bytes, align)?, align)
        }
        Type::TraitRef(_) | Type::TraitOwner(_) | Type::String => (16, 8),
        Type::TraitInline(_) => (32, 16),
        Type::OwnedString | Type::HashMap(_) => (24, 8),
        Type::HeapArray(item) if item.growable_element() => (24, 8),
        ty if ty.boxed_payload().is_some() || ty.optional_boxed_payload().is_some() => (8, 8),
        Type::Ptr { inner, .. } if matches!(**inner, Type::Slice(_)) => (16, 8),
        Type::Ptr { inner, mutable } if **inner == Type::CStr && !mutable => (8, 8),
        Type::Ptr { inner, .. } | Type::RawPtr { inner, .. }
            if !matches!(**inner, Type::Slice(_) | Type::Str | Type::CStr) =>
        {
            (8, 8)
        }
        Type::Inline(element, count) if !element.needs_drop() => {
            let element = value(element)?;
            (
                element.size.checked_mul((*count).max(1) as u64)?,
                element.align,
            )
        }
        Type::Option(payload) if payload.is_copy() || payload.needs_drop() => {
            let payload = value(payload)?;
            (payload.size.checked_add(payload.align)?, payload.align)
        }
        Type::Record(record) => {
            let layout = record.native_layout()?;
            (layout.size, layout.align)
        }
        _ => return None,
    };
    (size <= MAX_SIZE).then_some(Layout { size, align })
}

pub(crate) fn record(fields: &[RecordField], minimum_align: u64) -> Option<CLayout> {
    let mut align = minimum_align;
    let mut size = 0;
    let mut offsets = Vec::with_capacity(fields.len());
    for field in fields {
        let field = value(&field.ty)?;
        align = align.max(field.align);
        size = align_up(size, field.align)?;
        offsets.push(size);
        size = size.checked_add(field.size)?;
    }
    let size = align_up(size.max(1), align)?;
    (size <= MAX_SIZE).then_some(CLayout {
        size,
        align,
        offsets,
    })
}

/// Lay out a tag and one shared area for the alternative payload products.
pub(crate) fn sum(fields: &[RecordField]) -> Option<CLayout> {
    let (tag, payloads) = fields.split_first()?;
    let tag = value(&tag.ty)?;
    if payloads.is_empty() {
        return Some(CLayout {
            size: tag.size,
            align: tag.align,
            offsets: vec![0],
        });
    }

    let mut payload_size = 0;
    let mut payload_align = 1;
    for payload in payloads {
        let layout = value(&payload.ty)?;
        payload_size = payload_size.max(layout.size);
        payload_align = payload_align.max(layout.align);
    }
    let align = tag.align.max(payload_align);
    let payload_offset = align_up(tag.size, payload_align)?;
    let size = align_up(payload_offset.checked_add(payload_size)?, align)?;
    let mut offsets = vec![payload_offset; fields.len()];
    offsets[0] = 0;
    (size <= MAX_SIZE).then_some(CLayout {
        size,
        align,
        offsets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ir::Int, syntax::Visibility};

    #[test]
    fn sum_payloads_overlap_and_stride_meets_the_strictest_alignment() {
        let field = |ty| RecordField {
            forward: false,
            name: String::new(),
            ty,
            visibility: Visibility::Private,
        };
        let tag_type = Type::Int(Int {
            bits: 8,
            signed: false,
        });
        let fields = [
            field(tag_type),
            field(Type::Inline(Box::new(Type::I32), 3)),
            field(Type::USIZE),
        ];
        let layout = sum(&fields).unwrap();
        assert_eq!(layout.offsets, [0, 8, 8]);
        assert_eq!((layout.size, layout.align), (24, 8));
        let tag_only = sum(&fields[..1]).unwrap();
        assert_eq!(tag_only.offsets, [0]);
        assert_eq!((tag_only.size, tag_only.align), (1, 1));
    }
}
