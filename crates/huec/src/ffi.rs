use crate::ir::{RecordField, Type};
use serde::Serialize;

pub mod bindgen;

impl CAbi {
    pub(crate) const fn long_bytes(self) -> u8 {
        match self {
            Self::Sysv64 | Self::Aapcs64 | Self::AppleArm64 => 8,
            Self::Win64 => 4,
        }
    }

    /// The external C ABI selects an explicit instruction set, not the build host.
    pub fn architecture(self) -> &'static str {
        match self { Self::Aapcs64 | Self::AppleArm64 => "aarch64", _ => "x86_64" }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Sysv64 => "sysv64",
            Self::Aapcs64 => "aapcs64",
            Self::AppleArm64 => "apple_arm64",
            Self::Win64 => "win64",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CAbi {
    Sysv64,
    Win64,
    Aapcs64,
    AppleArm64,
}

impl Default for CAbi {
    fn default() -> Self {
        if cfg!(windows) {
            Self::Win64
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            Self::AppleArm64
        } else {
            Self::Sysv64
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub enum CScalar {
    Int,
    UInt,
    Long,
    Char,
    Float,
    Double,
    Size,
    Str,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, serde::Deserialize)]
pub struct CLayout {
    pub size: u64,
    pub align: u64,
    pub offsets: Vec<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum LinkKind {
    Static,
    Dynamic,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct FfiInterface {
    pub symbol: String,
    pub library: Option<FfiLibrary>,
    pub abi: crate::syntax::FfiAbi,
    pub export: bool,
    pub trusted_caller: bool,
    /// Metadata on the selected scalar declaration, included in fingerprints.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_copy: Option<String>,
    /// Only generated typed bridges carry a selected owning native function
    /// and module path. Different adapter modules cannot share a proof key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_copy_dispatch: Option<(usize,std::path::PathBuf)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct FfiLibrary {
    pub source: String,
    pub link_name: String,
    pub kind: LinkKind,
}

impl FfiLibrary {
    pub(crate) fn parse(source: &str, abi: CAbi) -> Option<Self> {
        let lower = source.to_ascii_lowercase();
        let normalize = |suffix: &str, strip_lib: bool, kind| {
            let stem = &source[..source.len() - suffix.len()];
            let stem = if strip_lib {
                stem.strip_prefix("lib").unwrap_or(stem)
            } else {
                stem
            };
            (stem, kind)
        };
        let (link_name, kind) = if lower.ends_with(".dll.a") && abi == CAbi::Win64 {
            normalize(".dll.a", true, LinkKind::Dynamic)
        } else if lower.ends_with(".dll") && abi == CAbi::Win64 {
            normalize(".dll", false, LinkKind::Dynamic)
        } else if lower.ends_with(".lib") && abi == CAbi::Win64 {
            normalize(".lib", false, LinkKind::Static)
        } else if lower.ends_with(".dylib") && abi == CAbi::AppleArm64 {
            normalize(".dylib", true, LinkKind::Dynamic)
        } else if lower.ends_with(".so") && matches!(abi, CAbi::Sysv64 | CAbi::Aapcs64) {
            normalize(".so", true, LinkKind::Dynamic)
        } else if lower.ends_with(".a") {
            normalize(".a", true, LinkKind::Static)
        } else if source.contains('.') {
            return None;
        } else {
            (source, LinkKind::Dynamic)
        };
        if link_name.is_empty()
            || link_name.starts_with('-')
            || !link_name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'+'))
        {
            return None;
        }
        Some(Self {
            source: source.into(),
            link_name: link_name.into(),
            kind,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ForeignSignature {
    pub abi: CAbi,
    pub trust: Option<ForeignTrust>,
    pub trust_span: Option<crate::diag::Span>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, serde::Deserialize)]
pub enum ForeignTrust {
    Declared {
        noalloc: bool,
    },
    Scalar {
        noalloc: bool,
    },
    CStr {
        pointer: usize,
        noalloc: bool,
    },
    Read {
        pointer: usize,
        count: usize,
        noalloc: bool,
    },
}

impl ForeignTrust {
    pub fn noalloc(self) -> bool {
        match self {
            Self::Declared { noalloc }
            | Self::Scalar { noalloc }
            | Self::Read { noalloc, .. }
            | Self::CStr { noalloc, .. } => noalloc,
        }
    }
}

pub(crate) fn c_copy_value(ty: &Type) -> bool {
    match ty {
        Type::Int(_) | Type::CFloat(_) => true,
        Type::Inline(element, count) => *count != 0 && c_copy_value(element),
        Type::Record(record) => {
            record.c_layout.is_some()
                && !record.fields.is_empty()
                && record.fields.iter().all(|field| c_copy_value(&field.ty))
        }
        _ => false,
    }
}

pub(crate) fn c_argument(ty: &Type) -> bool {
    match ty {
        Type::Ptr { inner, .. } | Type::RawPtr { inner, .. } => {
            c_copy_value(inner)
                || c_handle_type(ty)
                || c_slice_element(ty).is_some()
                || c_str_view(ty)
        }
        _ => c_copy_value(ty) || c_callback_type(ty),
    }
}

/// Trusted interfaces flatten a C-layout view to a pointer and an element count.
pub(crate) fn c_slice_element(ty: &Type) -> Option<&Type> {
    let Type::Ptr { inner, .. } = ty else {
        return None;
    };
    let Type::Slice(element) = inner.as_ref() else {
        return None;
    };
    c_partition_element(element).then_some(element)
}

fn c_partition_element(ty: &Type) -> bool {
    c_scalar(ty) || matches!(ty, Type::Record(_)) && c_copy_value(ty)
}

/// A scoped partition callback gets one initialized element or chunk, plus
/// optional scalar context copied by value.
pub(crate) fn c_partition_callback(ty: &Type) -> Option<&Type> {
    let Type::Function {
        params,
        ret,
        allocation,
    } = ty
    else {
        return None;
    };
    if **ret != Type::Unit || *allocation != crate::syntax::AllocationEffect::Free {
        return None;
    }
    let (
        Type::Ptr {
            mutable: true,
            inner,
        },
        context,
    ) = params.split_first()?
    else {
        return None;
    };
    if !context.iter().all(c_scalar) {
        return None;
    }
    match inner.as_ref() {
        Type::Slice(element) if c_partition_element(element) => Some(element),
        element if c_partition_element(element) => Some(element),
        _ => None,
    }
}

pub(crate) fn c_str_view(ty: &Type) -> bool {
    matches!(ty, Type::Ptr { mutable: false, inner } if **inner == Type::CStr)
}

pub(crate) fn c_handle_type(ty: &Type) -> bool {
    c_handle_pointee(ty).is_some()
}

pub(crate) fn c_handle_pointee(ty: &Type) -> Option<&Type> {
    match ty {
        Type::RawPtr { mutable, inner }
            if matches!(**inner, Type::COpaque { .. }) || (*mutable && **inner == Type::Unit) =>
        {
            Some(inner)
        }
        _ => None,
    }
}

pub(crate) fn c_owned_handle(ty: &Type) -> bool {
    matches!(ty, Type::RawPtr { mutable: true, .. }) && c_handle_type(ty)
}

pub(crate) fn c_raw_address(ty: &Type) -> bool {
    matches!(ty, Type::RawPtr { .. }) && type_layout(ty).is_some()
}

pub(crate) fn c_scalar(ty: &Type) -> bool {
    matches!(ty, Type::Int(_) | Type::CFloat(_))
}

pub(crate) fn c_scalar_callback(ty: &Type) -> bool {
    matches!(ty, Type::Function { params, ret, allocation: crate::syntax::AllocationEffect::Free }
        if params.iter().all(|ty| c_scalar(ty) || c_raw_address(ty))
            && (**ret == Type::Unit || c_scalar(ret)))
}

/// The queue owns a bitwise copy. A copyable pointer or view still aliases
/// the sender, so check every field, including nested arrays and options.
pub(crate) fn thread_data(ty: &Type) -> bool {
    fn closed(ty: &Type) -> bool {
        match ty {
            Type::Bool | Type::Char | Type::Int(_) | Type::CFloat(_) | Type::SlotKey => true,
            Type::Record(r) => r.enum_subset().is_none() && r.fields.iter().all(|f| closed(&f.ty)),
            Type::Inline(t, _) | Type::Simd(t, _) | Type::SimdMask(t, _) | Type::Option(t) => closed(t),
            _ => false,
        }
    }
    ty.is_copy() && closed(ty) && crate::layout::value(ty).is_some_and(|l| l.size > 0 && l.align <= 16)
}

pub(crate) fn copy_callback(ty: &Type) -> bool {
    matches!(ty, Type::Function { params, ret, allocation: crate::syntax::AllocationEffect::Free }
        if matches!(params.as_slice(), [Type::Ptr { mutable:false, inner }] if thread_data(inner))
        && **ret == Type::USIZE)
}

pub(crate) fn c_thread_entry(ty: &Type) -> bool {
    matches!(ty, Type::Function { params, ret, allocation: crate::syntax::AllocationEffect::Free }
        if params.iter().all(c_scalar) && (**ret == Type::Unit || c_scalar(ret)))
}

/// A synchronous foreign lender must supply a valid initialized reference
/// to a closed C-layout value, disjoint from the caller's environment.
/// The environment is the very same tracked mutable reference passed to C.
/// Scalar-only payloads and results prevent a borrowed pointer from escaping.
pub(crate) fn c_lent_object(ty: &Type) -> bool {
    fn closed(ty: &Type) -> bool {
        match ty {
            Type::Record(record) => record.c_layout.is_some() && record.invariants.is_empty()
                && record.prefix.is_none() && record.enum_payloads.is_none()
                && record.enum_variant.is_none() && !record.unit_enum && !record.fields.is_empty()
                && record.fields.iter().all(|field| closed(&field.ty)),
            Type::Inline(element, count) => *count != 0 && closed(element),
            _ => c_scalar(ty),
        }
    }
    // A whole-object Disjoint(..., 1, ..., 1) must cover each referent.
    (matches!(ty, Type::Record(_)) || c_scalar(ty)) && closed(ty)
}

pub(crate) fn c_scoped_loan(ty: &Type) -> Option<&Type> {
    match ty {
        Type::RawPtr { mutable: true, inner } if c_lent_object(inner) || ty.is_private_record_loan() => Some(inner),
        _ => None,
    }
}

pub(crate) fn c_lent_callback(ty: &Type) -> Option<&Type> {
    let Type::Function { params, ret, allocation } = ty else { return None; };
    if *allocation != crate::syntax::AllocationEffect::Free || !(**ret == Type::Unit || c_scalar(ret)) {
        return None;
    }
    let [Type::Ptr { inner: object, .. }, environment @ Type::Ptr { mutable: true, inner: env }] = params.as_slice() else {
        return None;
    };
    (c_lent_object(object) && c_lent_object(env)).then_some(environment)
}

/// Both callback protocols use a thin native function pointer.
pub(crate) fn c_callback_type(ty: &Type) -> bool {
    copy_callback(ty) || c_scalar_callback(ty) || c_partition_callback(ty).is_some() || c_lent_callback(ty).is_some()
}

pub(crate) fn type_layout(ty: &Type) -> Option<(u64, u64)> {
    match ty {
        Type::Int(int) => {
            let bytes = u64::from(int.bits / 8);
            Some((bytes, bytes))
        }
        Type::CFloat(bits) => {
            let bytes = u64::from(*bits / 8);
            Some((bytes, bytes))
        }
        Type::RawPtr { inner, .. }
            if matches!(
                inner.as_ref(),
                Type::Unit | Type::CStr | Type::COpaque { .. }
            ) || type_layout(inner).is_some() =>
        {
            Some((8, 8))
        }
        Type::Record(record) => record
            .c_layout
            .as_ref()
            .map(|layout| (layout.size, layout.align)),
        Type::Inline(item, count) if *count != 0 => {
            let (size, align) = type_layout(item)?;
            Some((size.checked_mul(*count as u64)?, align))
        }
        _ => None,
    }
}

pub(crate) fn record_layout(fields: &[RecordField]) -> Option<CLayout> {
    fn align_up(offset: u64, alignment: u64) -> Option<u64> {
        offset
            .checked_add(alignment - 1)
            .map(|n| n & !(alignment - 1))
    }

    let mut align = 1;
    let mut size = 0;
    let mut offsets = Vec::with_capacity(fields.len());
    for field in fields {
        let (field_size, field_align) = type_layout(&field.ty)?;
        let offset = align_up(size, field_align)?;
        offsets.push(offset);
        align = align.max(field_align);
        size = offset.checked_add(field_size)?;
    }
    Some(CLayout {
        size: align_up(size, align)?,
        align,
        offsets,
    })
}
