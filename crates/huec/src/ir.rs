use crate::{
    diag::Span,
    syntax::{AllocationEffect, AssignOp, BinOp},
};
use sha2::{Digest, Sha256};
use std::{
    fmt,
    hash::{Hash, Hasher},
    ops::Deref,
};

pub(crate) const CUSTOM_SLOT_BYTES: u64 = 64;
pub(crate) const INITIAL_GROWABLE_CAPACITY: usize = 4;
pub(crate) const INLINE_TRAIT_PAYLOAD_BYTES: u64 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Int {
    pub signed: bool,
    pub bits: u8,
}

impl Int {
    pub(crate) fn limits(&self) -> (i128, i128) {
        let width = 1_i128 << (self.bits - u8::from(self.signed));
        (if self.signed { -width } else { 0 }, width - 1)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Type {
    Unit,
    Bool,
    Char,
    Str,
    /// Validated, read-only UTF-8 view (pointer and byte count).
    String,
    CStr,
    /// An opaque C struct or union tag, with no known value layout.
    COpaque {
        tag: String,
        is_union: bool,
        header: std::sync::Arc<std::path::PathBuf>,
        file: usize,
    },
    CFloat(u8),
    RawPtr {
        mutable: bool,
        inner: Box<Type>,
    },
    Int(Int),
    TypeParam(usize),
    Record(std::sync::Arc<Record>),
    /// A read-only borrow plus the implementation chosen at its construction.
    TraitRef(std::sync::Arc<TraitObject>),
    /// The original hosted allocation and the implementation chosen at erasure.
    TraitOwner(std::sync::Arc<TraitObject>),
    /// A move-only inline value with the chosen trait implementation.
    TraitInline(std::sync::Arc<TraitObject>),
    Function {
        params: Vec<Type>,
        ret: Box<Type>,
        allocation: AllocationEffect,
    },
    Inline(Box<Type>, usize),
    /// A fixed-width explicit portable vector, distinct from inline arrays.
    Simd(Box<Type>, usize),
    /// Nominal comparison mask. Each lane is all zero bits or all one bits.
    SimdMask(Box<Type>, usize),
    SlotMap(Box<Type>, usize),
    HashMap(Box<Type>),
    SlotKey,
    Shared(Box<Type>, SharingMode),
    Watch(Box<Type>, SharingMode),
    HeapArray(Box<Type>),
    OwnedString,
    DataArray(Box<Type>, usize),
    Slice(Box<Type>),
    Owner(Box<Type>),
    Ptr {
        mutable: bool,
        inner: Box<Type>,
    },
    Option(Box<Type>),
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct TraitObject {
    pub id: usize,
    pub name: String,
    pub methods: Vec<TraitObjectMethod>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct TraitObjectMethod {
    pub visibility: crate::syntax::Visibility,
    pub name: String,
    /// Explicit arguments, excluding the erased receiver.
    pub params: Vec<Type>,
    pub ret: Type,
    pub(crate) argument_names: Vec<String>,
    /// Scalar clauses use the ordinary method local numbering, reserving zero for self.
    pub(crate) requires: Vec<Expr>,
    pub(crate) ensures: Vec<Expr>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Record {
    definition: RecordDefinition,
    fingerprint: [u8; 32],
    contains_prefix: bool,
    #[serde(default)]
    enum_subset: Option<EnumSubset>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct EnumSubset {
    pub mask: u128,
    /// Declaration-order canonical names, never caller alias spellings.
    pub names: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct RecordDefinition {
    pub module: usize,
    pub name: String,
    pub(crate) invariants: Vec<RecordInvariant>,
    /// A single inline array whose initialized prefix is tracked separately.
    pub(crate) prefix: Option<InlinePrefix>,
    pub fields: Vec<RecordField>,
    pub(crate) unit_enum: bool,
    /// A parent enum, indexed by discriminant. Unit variants have no payload slot.
    pub(crate) enum_payloads: Option<Vec<Option<usize>>>,
    /// Nominal parent and discriminant of a first-class variant.
    pub(crate) enum_variant: Option<(String, usize)>,
    pub(crate) type_args: Vec<Type>,
    pub(crate) tuple: bool,
    /// A concrete async handle has one execution state even without a destructor.
    pub(crate) scheduled_task: bool,
    pub c_layout: Option<crate::ffi::CLayout>,
    pub(crate) private_layout: Option<crate::ffi::CLayout>,
    pub(crate) minimum_align: Option<u8>,
    pub(crate) cost: usize,
}

/// Field indices and the fixed extent of a record's initialized array prefix.
/// This metadata is structural and participates in the record fingerprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct InlinePrefix {
    pub data: usize,
    pub len: usize,
    pub capacity: usize,
    pub span: Span,
}

/// Projection from a direct reference parameter to a prefix-bearing
/// record. Field numbers are relative to the corresponding record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PrefixPath {
    pub child: Option<usize>,
    pub prefix: InlinePrefix,
}

impl PrefixPath {
    pub fn fields(self, leaf: usize) -> Vec<usize> {
        self.child.into_iter().chain([leaf]).collect()
    }
}

/// Canonical proof data. Included in the record fingerprint, never its layout.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct RecordInvariant {
    pub left: InvariantOperand,
    pub op: BinOp,
    pub right: InvariantOperand,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) enum InvariantOperand {
    Field(Vec<usize>),
    Literal(i128),
}

pub(crate) fn record_cost(ty: &Type) -> usize {
    match ty {
        Type::Record(record) => record.cost.saturating_add(1),
        Type::Inline(inner, _)
        | Type::SlotMap(inner, _)
        | Type::Shared(inner, _)
        | Type::Watch(inner, _)
        | Type::HeapArray(inner)
        | Type::Slice(inner)
        | Type::Owner(inner)
        | Type::Option(inner)
        | Type::Ptr { inner, .. } => record_cost(inner),
        _ => 1,
    }
}

impl Record {
    pub(crate) fn new(definition: RecordDefinition) -> Self {
        let mut hash = RecordHasher(Sha256::new());
        definition.hash(&mut hash);
        Self {
            contains_prefix: definition.prefix.is_some()
                || definition
                    .fields
                    .iter()
                    .any(|f| f.ty.contains_inline_prefix()),
            definition,
            fingerprint: hash.0.finalize().into(),
            enum_subset: None,
        }
    }

    pub(crate) fn in_place(&self) -> bool {
        self.contains_prefix
            && !self.tuple
            && !self.is_enum_type()
            && !self.scheduled_task
            && (self.prefix.is_some()
                || self.fields.iter().all(|field| {
                    matches!(field.ty, Type::Int(_))
                        || matches!(&field.ty, Type::Record(child) if child.prefix.is_some())
                }))
    }

    pub(crate) fn native_layout(&self) -> Option<&crate::ffi::CLayout> {
        self.c_layout.as_ref().or(self.private_layout.as_ref())
    }

    pub(crate) fn is_enum_type(&self) -> bool {
        self.enum_payloads.is_some() || self.enum_variant.is_some()
    }

    pub(crate) fn enum_subset(&self) -> Option<&EnumSubset> { self.enum_subset.as_ref() }

    /// Same nominal parent and exact physical layout, but a distinct set of
    /// legal discriminants. Singleton and full-set canonicalization happens
    /// before creating this record.
    pub(crate) fn with_enum_subset(&self, subset: EnumSubset) -> Self {
        debug_assert!(self.enum_payloads.is_some() && self.enum_variant.is_none());
        debug_assert!(subset.mask.count_ones() as usize == subset.names.len());
        let mut record=Self::new(self.definition.clone());
        let mut hash=RecordHasher(Sha256::new());
        hash.write(&record.fingerprint);
        hash.write(b"hue-enum-subset-v1");
        subset.hash(&mut hash);
        record.fingerprint=hash.0.finalize().into();
        record.enum_subset=Some(subset);
        record
    }

    pub(crate) fn same_enum_representation(&self, other:&Self)->bool{
        self.enum_payloads.is_some()&&other.enum_payloads.is_some()
            &&self.definition==other.definition
    }

    pub(crate) fn allows_enum_tag(&self, tag:usize)->bool{
        self.enum_subset.as_ref().is_none_or(|set|tag<128&&set.mask&(1u128<<tag)!=0)
    }


    pub(crate) fn kind_name(&self) -> &'static str {
        if self.is_enum_type() {
            "enum"
        } else {
            "record"
        }
    }

    pub(crate) fn instantiate_record(&self, args: Vec<Type>, fields: Vec<RecordField>) -> Self {
        let mut definition = self.definition.clone();
        definition.type_args = args;
        definition.fields = fields;
        definition.cost = definition.fields.iter().fold(0usize, |cost, field| {
            cost.saturating_add(record_cost(&field.ty))
        });
        definition.private_layout = if definition.enum_payloads.is_some() {
            crate::layout::sum(&definition.fields)
        } else {
            crate::layout::record(&definition.fields, 1)
        };
        let result=Self::new(definition);
        if let Some(subset)=&self.enum_subset {result.with_enum_subset(subset.clone())}else{result}
    }
}

impl Deref for Record {
    type Target = RecordDefinition;

    fn deref(&self) -> &Self::Target {
        &self.definition
    }
}

impl Hash for Record {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Typed IR can mention the same wide record at every field access.
        state.write(&self.fingerprint);
    }
}

struct RecordHasher(Sha256);

impl Hasher for RecordHasher {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    fn finish(&self) -> u64 {
        u64::from_le_bytes(self.0.clone().finalize()[..8].try_into().unwrap())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct RecordField {
    pub forward: bool,
    pub name: String,
    pub ty: Type,
    pub visibility: crate::syntax::Visibility,
}

impl Type {
    /// Portable vector widths are bounded; native chunks are 128 bits each.
    pub(crate) fn simd_bytes(lane: &Type, count: usize) -> Option<usize> {
        let bits = match lane {
            Type::CFloat(bits @ (32 | 64)) => *bits,
            Type::Int(int) if matches!(int.bits, 8 | 16 | 32 | 64) => int.bits,
            Type::RawPtr { inner, .. }
                if !matches!(inner.as_ref(), Type::Slice(_) | Type::Str | Type::CStr) =>
            {
                64
            }
            _ => return None,
        };
        if !(1..=64).contains(&count) {
            return None;
        }
        count.checked_mul(usize::from(bits / 8))
    }
    pub(crate) fn simd_shape(lane: &Type, count: usize) -> bool {
        Self::simd_bytes(lane, count).is_some()
    }

    pub const I32: Self = Self::Int(Int {
        signed: true,
        bits: 32,
    });
    pub const USIZE: Self = Self::Int(Int {
        signed: false,
        bits: 64,
    });

    pub(crate) fn contains_trait_handle(&self) -> bool {
        match self {
            Self::TraitRef(_) | Self::TraitOwner(_) | Self::TraitInline(_) => true,
            Self::Record(record) => record
                .fields
                .iter()
                .any(|field| field.ty.contains_trait_handle()),
            Self::Function { params, ret, .. } => {
                params.iter().any(Self::contains_trait_handle) || ret.contains_trait_handle()
            }
            Self::Owner(inner)
            | Self::Option(inner)
            | Self::HeapArray(inner)
            | Self::DataArray(inner, _)
            | Self::Slice(inner)
            | Self::Inline(inner, _)
            | Self::SlotMap(inner, _)
            | Self::Shared(inner, _)
            | Self::Watch(inner, _)
            | Self::Ptr { inner, .. }
            | Self::RawPtr { inner, .. } => inner.contains_trait_handle(),
            _ => false,
        }
    }

    // A prefix record may only be used in place or via a direct borrow.
    // Record fields are checked separately while building each layout.
    pub(crate) fn contains_inline_prefix(&self) -> bool {
        match self {
            Self::Record(record) => record.contains_prefix,
            Self::Function { params, ret, .. } => {
                params.iter().any(Self::contains_inline_prefix) || ret.contains_inline_prefix()
            }
            Self::Inline(inner, _)
            | Self::DataArray(inner, _)
            | Self::HeapArray(inner)
            | Self::SlotMap(inner, _)
            | Self::HashMap(inner)
            | Self::Shared(inner, _)
            | Self::Watch(inner, _)
            | Self::Slice(inner)
            | Self::Owner(inner)
            | Self::Option(inner)
            | Self::Ptr { inner, .. }
            | Self::RawPtr { inner, .. } => inner.contains_inline_prefix(),
            _ => false,
        }
    }

    pub(crate) fn contains_data_array(&self) -> bool {
        match self {
            Self::DataArray(..) => true,
            Self::Record(record) => record
                .fields
                .iter()
                .any(|field| field.ty.contains_data_array()),
            Self::Function { params, ret, .. } => {
                params.iter().any(Self::contains_data_array) || ret.contains_data_array()
            }
            Self::Inline(inner, _)
            | Self::HeapArray(inner)
            | Self::SlotMap(inner, _)
            | Self::Shared(inner, _)
            | Self::Watch(inner, _)
            | Self::Slice(inner)
            | Self::Owner(inner)
            | Self::Option(inner)
            | Self::Ptr { inner, .. }
            | Self::RawPtr { inner, .. } => inner.contains_data_array(),
            _ => false,
        }
    }

    /// Self-contained payloads with a supported hosted allocation layout.
    pub(crate) fn heap_payload(&self) -> bool {
        // The hosted allocator guarantees fundamental alignment on our x64 targets.
        const MAX_HOSTED_ALIGNMENT: u64 = 16;
        match self {
            Self::Int(_) | Self::Bool | Self::Char | Self::CFloat(_) => true,
            Self::Inline(element, _) => {
                element.heap_payload() && crate::layout::value(self).is_some()
            }
            Self::Record(record) => {
                record.enum_subset().is_none()
                    && record.prefix.is_none()
                    && record
                        .native_layout()
                        .is_some_and(|layout| layout.align <= MAX_HOSTED_ALIGNMENT)
                    && record.fields.iter().all(|field| field.ty.heap_payload())
            }
            _ => false,
        }
    }

    /// Unique allocations can also own a closed, ordinary record containing
    /// owned strings. This deliberately does not enlarge the Copy/shared,
    /// trait-object, slot-map or array payload policy.
    pub(crate) fn unique_heap_payload(&self) -> bool {
        if self.heap_payload() { return true; }
        match self {
            Self::Option(inner) => (matches!(inner.as_ref(), Self::OwnedString) || inner.unique_heap_payload())
                && crate::layout::value(self).is_some_and(|layout|layout.align<=16),
            Self::Inline(inner,_) => self.is_copy() && inner.unique_heap_payload()
                && crate::layout::value(self).is_some_and(|layout|layout.align<=16),
            Self::HeapArray(item) => item.is_copy() && item.heap_payload()
                && crate::layout::value(self).is_some_and(|layout|layout.align<=16),
            Self::Record(record) => record.prefix.is_none()
                && record.invariants.is_empty()
                && !record.is_enum_type() && !record.scheduled_task
                && record.native_layout().is_some_and(|layout| layout.align <= 16)
                && record.fields.iter().all(|f| matches!(&f.ty, Self::OwnedString)
                    || f.ty.unique_heap_payload()),
            _ => false,
        }
    }

    pub(crate) fn boxed_payload(&self) -> Option<&Type> {
        match self {
            Self::Owner(payload) if payload.unique_heap_payload() => Some(payload),
            _ => None,
        }
    }

    /// A unique record owner has a thin opaque native transfer representation,
    /// usable only at explicitly trusted exported definitions.
    pub fn is_opaque_owner_transfer(&self) -> bool {
        self.boxed_payload().or_else(|| self.optional_boxed_payload())
            .is_some_and(|payload| matches!(payload, Self::Record(_)))
    }
    /// Private read-only C ABI access to a live closed ordinary Hue record.
    /// Copy fields and uniquely owned fields are both supported; the
    /// exported body never exposes its layout.
    pub fn is_opaque_owner_borrow(&self) -> bool {
        matches!(self, Self::RawPtr { mutable: false, inner }
            if matches!(inner.as_ref(), Self::Record(record) if record.c_layout.is_none()
                && !record.is_enum_type() && record.invariants.is_empty()
                && !record.scheduled_task && !record.fields.is_empty())
                && inner.unique_heap_payload())
    }
    /// Executable-internal read-only native byte span (data, length).
    /// The trusted caller owns and keeps the initialized bytes alive.
    pub fn is_native_byte_span(&self) -> bool {
        matches!(self, Self::Ptr { mutable: false, inner }
            if matches!(inner.as_ref(), Self::Slice(element) if matches!(element.as_ref(),Self::Int(Int {bits:8,signed:false}))))
    }
    /// A private native loan into a live ordinary Hue record. Its native
    /// representation is an opaque pointer, not a public C record.
    pub fn is_private_record_loan(&self) -> bool {
        matches!(self, Self::RawPtr { mutable: true, inner }
            if matches!(inner.as_ref(), Self::Record(record) if record.c_layout.is_none()
                && !record.is_enum_type() && record.invariants.is_empty()
                && !record.fields.is_empty())
                && inner.unique_heap_payload())
    }
    pub(crate) fn growable_element(&self) -> bool {
        matches!(
            self,
            Self::TraitRef(_) | Self::TraitOwner(_) | Self::TraitInline(_)
        ) || self.heap_payload()
    }

    pub(crate) fn inline_trait_payload(&self) -> bool {
        matches!(
            self,
            Self::Record(_) | Self::Int(_) | Self::Bool | Self::Char
        ) && self.heap_payload()
            && crate::layout::value(self).is_some_and(|layout| {
                layout.size <= INLINE_TRAIT_PAYLOAD_BYTES
                    && layout.align <= INLINE_TRAIT_PAYLOAD_BYTES
            })
    }

    pub(crate) fn optional_boxed_payload(&self) -> Option<&Type> {
        match self {
            Self::Option(owner) => owner.boxed_payload(),
            _ => None,
        }
    }

    pub(crate) fn contains_enum_subset(&self)->bool{
        match self {
            Self::Record(r)=>r.enum_subset().is_some() || r.type_args.iter().any(Self::contains_enum_subset) || r.fields.iter().any(|f|f.ty.contains_enum_subset()),
            Self::Inline(t,_)|Self::Option(t)|Self::HeapArray(t)|Self::Owner(t)|Self::Slice(t)
            |Self::SlotMap(t,_)|Self::DataArray(t,_)|Self::Simd(t,_)|Self::SimdMask(t,_)
            |Self::Shared(t,_)|Self::Watch(t,_)|Self::Ptr{inner:t,..}|Self::RawPtr{inner:t,..}=>t.contains_enum_subset(),
            Self::Function{params,ret,..}=>params.iter().any(Self::contains_enum_subset)||ret.contains_enum_subset(),
            _=>false,
        }
    }

    /// The initial owner-subset profile is direct by-value (including the
    /// existing Option transfer wrapper), not arbitrary storage or callbacks.
    pub(crate) fn contains_owning_enum_subset(&self)->bool{
        match self {
            Self::Record(r)=>(r.enum_subset().is_some()&&self.needs_drop())
                ||r.fields.iter().any(|f|f.ty.contains_owning_enum_subset())
                ||r.type_args.iter().any(Self::contains_owning_enum_subset),
            Self::Inline(t,_)|Self::Option(t)|Self::HeapArray(t)|Self::Owner(t)|Self::Slice(t)
            |Self::SlotMap(t,_)|Self::HashMap(t)|Self::DataArray(t,_)|Self::Simd(t,_)|Self::SimdMask(t,_)
            |Self::Shared(t,_)|Self::Watch(t,_)|Self::Ptr{inner:t,..}|Self::RawPtr{inner:t,..}=>t.contains_owning_enum_subset(),
            Self::Function{params,ret,..}=>params.iter().any(Self::contains_owning_enum_subset)||ret.contains_owning_enum_subset(),
            _=>false,
        }
    }
    // Initial shared-reference lane: concrete ordinary Copy sum with the
    // original closed payload layout. Never admit a pointer/owner payload.
    pub(crate) fn direct_copy_subset(&self)->Option<&Record>{
        let Self::Record(r)=self else{return None;};
        let set=r.enum_subset()?;let variants=r.enum_payloads.as_ref()?;
        if !self.is_copy()||r.type_args.len()!=0||r.native_layout().is_none()
            ||r.c_layout.is_some()||r.prefix.is_some()||!r.invariants.is_empty()
            ||r.scheduled_task||r.enum_variant.is_some()||variants.len()>128||variants.is_empty()
            ||set.mask==0||set.mask.count_ones()<2||set.mask.count_ones() as usize>=variants.len()
            ||set.mask.leading_zeros()<128-variants.len() as u32
            ||!matches!(r.fields.first().map(|f|&f.ty),Some(Self::Int(_)))
            ||!r.fields.iter().all(|f|f.ty.is_copy()&&f.ty.heap_payload()){
            return None;
        }
        Some(r)
    }

    pub(crate) fn shared_copy_subset_pointee(&self)->Option<&Type>{
        let Self::Ptr{mutable:false,inner}=self else{return None;};
        inner.direct_copy_subset()?;Some(inner)
    }

    pub(crate) fn contains_subset_reference(&self)->bool{
        match self {
            Self::Ptr{inner,..}|Self::RawPtr{inner,..}=>inner.contains_enum_subset()||inner.contains_subset_reference(),
            Self::Record(r)=>r.fields.iter().any(|f|f.ty.contains_subset_reference())||r.type_args.iter().any(Self::contains_subset_reference),
            Self::Inline(t,_)|Self::Option(t)|Self::HeapArray(t)|Self::Owner(t)|Self::Slice(t)
            |Self::SlotMap(t,_)|Self::HashMap(t)|Self::DataArray(t,_)|Self::Simd(t,_)|Self::SimdMask(t,_)
            |Self::Shared(t,_)|Self::Watch(t,_)=>t.contains_subset_reference(),
            Self::Function{params,ret,..}=>params.iter().any(Self::contains_subset_reference)||ret.contains_subset_reference(),
            _=>false,
        }
    }

    /// Detect mixed unit/owning sums newly admitted to the closed by-value lane.
    /// Retain the full original parent's drop semantics, including in subsets.
    pub(crate) fn contains_mixed_owner_enum(&self)->bool {
        match self {
            Self::Record(r)=>(self.needs_drop() && r.enum_payloads.as_ref().is_some_and(|v|v.iter().any(Option::is_none)))
                ||r.fields.iter().any(|f|f.ty.contains_mixed_owner_enum())
                ||r.type_args.iter().any(Self::contains_mixed_owner_enum),
            Self::Inline(t,_)|Self::Option(t)|Self::HeapArray(t)|Self::Owner(t)|Self::Slice(t)
            |Self::SlotMap(t,_)|Self::HashMap(t)|Self::DataArray(t,_)|Self::Simd(t,_)|Self::SimdMask(t,_)
            |Self::Shared(t,_)|Self::Watch(t,_)|Self::Ptr{inner:t,..}|Self::RawPtr{inner:t,..}=>t.contains_mixed_owner_enum(),
            Self::Function{params,ret,..}=>params.iter().any(Self::contains_mixed_owner_enum)||ret.contains_mixed_owner_enum(),
            _=>false,
        }
    }

    pub fn is_copy(&self) -> bool {
        match self {
            Self::Record(record) => {
                record.prefix.is_none()
                    && !record.scheduled_task
                    && record.fields.iter().all(|field| field.ty.is_copy())
            }
            Self::Inline(inner, _) | Self::Option(inner) => inner.is_copy(),
            Self::Owner(_)
            | Self::TraitOwner(_)
            | Self::TraitInline(_)
            | Self::HeapArray(_)
            | Self::OwnedString
            | Self::DataArray(..)
            | Self::Slice(_)
            | Self::Str
            | Self::CStr
            | Self::COpaque { .. }
            | Self::SlotMap(..)
            | Self::HashMap(_)
            | Self::Shared(..)
            | Self::Watch(..) => false,
            _ => true,
        }
    }

    pub fn needs_drop(&self) -> bool {
        match self {
            Self::Owner(_)
            | Self::TraitOwner(_)
            | Self::HeapArray(_)
            | Self::OwnedString
            | Self::HashMap(_)
            | Self::Shared(..)
            | Self::Watch(..) => true,
            Self::Record(record) => record.fields.iter().any(|field| field.ty.needs_drop()),
            Self::Inline(inner, _) | Self::Option(inner) => inner.needs_drop(),
            _ => false,
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unit => f.write_str("()"),
            Self::Bool => f.write_str("bool"),
            Self::Char => f.write_str("char"),
            Self::Str => f.write_str("str"),
            Self::String => f.write_str("string"),
            Self::CStr => f.write_str("CStr"),
            Self::COpaque { tag, .. } => f.write_str(tag),
            Self::CFloat(32) => f.write_str("CFloat"),
            Self::CFloat(_) => f.write_str("CDouble"),
            Self::Simd(lane, count) => write!(f, "Simd<{lane}; {count}>"),
            Self::SimdMask(lane, count) => write!(f, "Mask<{lane}; {count}>"),
            Self::RawPtr { mutable, inner } => {
                write!(f, "^{}{inner}", if *mutable { "mut " } else { "" })
            }
            Self::Record(record) => {
                if record.tuple {
                    f.write_str("(")?;
                    for (index, field) in record.fields.iter().enumerate() {
                        if index != 0 {
                            f.write_str(", ")?;
                        }
                        write!(f, "{}", field.ty)?;
                    }
                    if record.fields.len() == 1 {
                        f.write_str(",")?;
                    }
                    return f.write_str(")");
                }
                f.write_str(&record.display_name())?;
                if !record.type_args.is_empty() {
                    f.write_str("<")?;
                    for (index, ty) in record.type_args.iter().enumerate() {
                        if index != 0 {
                            f.write_str(", ")?;
                        }
                        write!(f, "{ty}")?;
                    }
                    f.write_str(">")?;
                }
                if let Some(set)=record.enum_subset(){write!(f,"[{}]",set.names.join(", "))?;}
                Ok(())
            }
            Self::TraitRef(trait_object) => write!(f, "&{}", trait_object.name),
            Self::TraitOwner(trait_object) => write!(f, "@{}", trait_object.name),
            Self::TraitInline(trait_object) => f.write_str(&trait_object.name),
            Self::Function {
                params,
                ret,
                allocation,
            } => {
                if *allocation == AllocationEffect::MayAllocate {
                    f.write_str("@")?;
                }
                f.write_str("fn(")?;
                for (index, param) in params.iter().enumerate() {
                    if index != 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{param}")?;
                }
                f.write_str(")")?;
                if **ret != Self::Unit {
                    write!(f, " -> {ret}")?;
                }
                Ok(())
            }
            Self::TypeParam(index) => write!(f, "type parameter {}", index + 1),
            Self::Int(Int { signed, bits }) => {
                write!(f, "{}{bits}", if *signed { 'i' } else { 'u' })
            }
            Self::Inline(inner, n) => write!(f, "[{inner}; {n}]"),
            Self::SlotMap(inner, n) => write!(f, "SlotMap<{inner}; {n}>"),
            Self::HashMap(inner) if **inner == Type::Unit => write!(f, "HashSet"),
            Self::HashMap(inner) => write!(f, "HashMap<{inner}>"),
            Self::SlotKey => f.write_str("SlotKey"),
            Self::Shared(inner, mode) => write!(f, "Shared<{inner}, {mode:?}>"),
            Self::Watch(inner, mode) => write!(f, "Watch<{inner}, {mode:?}>"),
            Self::HeapArray(inner) => write!(f, "@[{inner}]"),
            Self::OwnedString => f.write_str("@String"),
            Self::DataArray(inner, _) => write!(f, "[{inner}]"),
            Self::Slice(inner) => write!(f, "[{inner}]"),
            Self::Owner(inner) => write!(f, "@{inner}"),
            Self::Ptr { mutable, inner } => {
                write!(f, "&{}{inner}", if *mutable { "mut " } else { "" })
            }
            Self::Option(inner) => write!(f, "Option<{inner}>"),
            Self::Error => f.write_str("<error>"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: Type,
    pub span: Span,
}

impl Expr {
    /// Identify the field owner in an entry or exit expression. The
    /// caller checks that the pointer is an actual parameter.
    pub(crate) fn prefix_owner(&self) -> Option<(&Self, PrefixPath)> {
        let Type::Record(record) = &self.ty else {
            return None;
        };
        let prefix = record.prefix?;
        let (owner, child) = match &self.kind {
            ExprKind::Field(parent, child) => (parent.as_ref(), Some(*child)),
            _ => (self, None),
        };
        let ExprKind::Deref(pointer) = &owner.kind else {
            return None;
        };
        Some((pointer, PrefixPath { child, prefix }))
    }

    pub(crate) fn prefix_data(&self) -> Option<(&Self, PrefixPath)> {
        let ExprKind::Field(owner, field) = &self.kind else {
            return None;
        };
        let (reference, path) = owner.prefix_owner()?;
        (*field == path.prefix.data).then_some((reference, path))
    }

    /// Only the entry length of this particular record identifies the
    /// next physical slot. This is a coordinate, never access permission.
    pub(crate) fn entry_frontier(&self, owner: usize, prefix: Option<PrefixPath>) -> bool {
        matches!((&self.kind, prefix), (ExprKind::Old {
            parameter, deref: true, fields, element: None
        }, Some(p)) if *parameter == owner &&
            fields.iter().copied().eq(p.child.into_iter().chain([p.prefix.len])))
    }

    /// Stable owner place, without indexing, indirect access or temporaries.
    pub(crate) fn local_field_path(&self) -> bool {
        match &self.kind {
            ExprKind::Local(_) => true,
            ExprKind::Field(base, _) => base.local_field_path(),
            _ => false,
        }
    }

    /// Shape only. The verifier must also establish vacancy on every path
    /// before moving the RHS. Restrict this to whole local slots;
    /// no projected moves, allocation, calls or conditional RHS effects.
    /// Explicit replace_owned only: exact field of a uniquely owned record,
    /// using a distinct named ownership value. No arbitrary pointer loans.
    pub(crate) fn owner_projection_replace(&self,op:AssignOp,value:&Self)->bool {
        fn owner_root(expr:&Expr)->bool {
            match &expr.kind {
                ExprKind::Deref(base) => matches!(base.kind,ExprKind::Local(_))
                    && matches!(&base.ty,Type::Owner(inner) if matches!(inner.as_ref(),Type::Record(record) if record.enum_payloads.is_none())),
                ExprKind::Field(base,_) => owner_root(base),
                _=>false,
            }
        }
        op==AssignOp::Set && self.ty==value.ty && self.ty.needs_drop()
            && crate::layout::value(&self.ty).is_some()
            && matches!(&self.kind,ExprKind::Field(base,_) if owner_root(base))
            && matches!(value.kind,ExprKind::Local(_))
    }

    /// Explicit take_owned: consume only the outer unique box, preserving its
    /// entire non-Copy payload in a vacant named local. Ordinary dereference
    /// assignments cannot produce this owning Store shape.
    pub(crate) fn owner_unbox(&self,op:AssignOp,value:&Self)->bool {
        op==AssignOp::Set && self.ty==value.ty && self.ty.needs_drop()
            && matches!(self.kind,ExprKind::Local(_))
            && matches!(&value.kind,ExprKind::Deref(base) if matches!(base.kind,ExprKind::Local(_))
                && matches!(&base.ty,Type::Owner(inner) if inner.as_ref()==&self.ty
                    && matches!(inner.as_ref(),Type::Record(record) if record.enum_payloads.is_none())))
    }

    pub(crate) fn owner_refill(&self, op: AssignOp, value: &Self) -> bool {
        if op != AssignOp::Set || !matches!(self.kind, ExprKind::Local(_)) || self.ty != value.ty {
            return false;
        }
        self.ty.needs_drop()
            && crate::layout::value(&self.ty).is_some()
            && match &value.kind {
                ExprKind::Local(_) => true,
                ExprKind::None => matches!(self.ty, Type::Option(_)),
                ExprKind::Some(inner) => matches!(inner.kind, ExprKind::Local(_)),
                _ => false,
            }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SharingMode {
    Local,
    Atomic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SharedOp {
    New,
    TryNew,
    Share,
    Watch,
    Upgrade,
    Borrow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum HashMapOp {
    New,
    Len,
    Get,
    ContainsKey,
    Insert,
    Remove,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SimdOp {
    FromArray,
    ToArray,
    FromSlice,
    BorrowArray,
    LaneCount,
    ExtractRange,
    InterleavePair,
    DeinterleavePair,
    CopyToSlice,
    LoadChunkProven,
    StoreChunkProven,
    LoadChunkOr,
    StoreChunkIfPresent,
    LoadOr,
    LoadOrDefault,
    LoadSelect,
    LoadSelectProven,
    StoreSelect,
    StoreSelectProven,
    GatherOr,
    GatherOrDefault,
    GatherSelect,
    GatherSelectProven,
    GatherProven,
    Scatter,
    ScatterSelect,
    ScatterSelectProven,
    ScatterProven,
    PtrIsNull,
    PtrAddr,
    PtrCast,
    PtrWithAddrUnproven,
    PtrWrappingOffset { bytes: bool, subtract: bool },
    PtrFromAddrUnproven,
    PtrsFromSlice,
    PtrsFromSliceSelect,
    GatherPointers,
    GatherPointersSelect,
    ScatterPointers,
    ScatterPointersSelect,
    Splat,
    WrappingAdd,
    WrappingSub,
    WrappingMul,
    BitAnd,
    BitOr,
    BitXor,
    Compare(crate::syntax::BinOp),
    MaskAny,
    MaskAll,
    MaskSelect,
    MaskAnd,
    MaskOr,
    MaskXor,
    MaskNot,
    MaskClamp,
    MaskClampOr,
    MaskFromArray,
    MaskToArray,
    MaskSplat,
    MaskFromBitmask,
    MaskToBitmask,
    MaskFirstSet,
    MaskLastSet,
    LaneExtract,
    LaneExtractOr,
    LaneReplace,
    LaneReplaceChecked,
    LaneSet,
    LaneSetChecked,
    Swizzle,
    SwizzleOr,
    Shuffle,
    ShuffleOr,
    RotateLanesLeft,
    RotateLanesRight,
    ShiftLanesLeft,
    ShiftLanesRight,
    BitNot,
    WrappingNeg,
    WrappingAbs,
    IntSignum,
    IntAbsDiff,
    SaturatingNeg,
    SaturatingAbs,
    SaturatingAdd,
    SaturatingSub,
    IntMin,
    IntMax,
    WrappingShl,
    WrappingShr,
    BitRotateLeft,
    BitRotateRight,
    CountOnes,
    CountZeros,
    LeadingZeros,
    TrailingZeros,
    LeadingOnes,
    TrailingOnes,
    ReverseBits,
    SwapBytes,
    ReduceSum,
    ReduceProduct,
    ReduceMin,
    ReduceMax,
    ReduceAnd,
    ReduceOr,
    ReduceXor,
    ProvenAdd,
    ProvenSub,
    ProvenMul,
    ProvenDiv,
    ProvenRem,
    DivOr,
    RemOr,
    IntClamp,
    AddOr,
    SubOr,
    MulOr,
    ClampOr,
    NumericCast,
    ProvenCast,
    FloatToIntProven,
    ToBits,
    FromBits,
    ByteReshape { encode: bool, order: SimdByteOrder },
    MaskCast,
    MaskToSimd,
    MaskFromSimd,
    MaskFromNonzero,
    FloatAbs,
    FloatNeg,
    FloatRecip,
    FloatSqrt,
    FloatSignum,
    FloatToDegrees,
    FloatToRadians,
    FloatMulAdd,
    FloatSin,
    FloatCos,
    FloatExp,
    FloatExp2,
    FloatLn,
    FloatLog,
    FloatLog2,
    FloatLog10,
    FloatTrunc,
    FloatFloor,
    FloatCeil,
    FloatRound,
    FloatRoundTiesEven,
    FloatFract,
    FloatCopySign,
    FloatMin,
    FloatMax,
    FloatClamp,
    FloatClampOr,
    FloatIsNan,
    FloatIsFinite,
    FloatIsInfinite,
    FloatIsSignPositive,
    FloatIsSignNegative,
    FloatIsNormal,
    FloatIsSubnormal,
    FloatIsZero,
    FloatReduceSum,
    FloatReduceProduct,
    FloatReduceMin,
    FloatReduceMax,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SimdByteOrder {
    Little,
    Big,
    Native,
}

impl SimdOp {
    // The following operations have hosted math-library semantics. A backend
    // may replace them with an equivalent hardware implementation.
    pub(crate) fn hosted_math(self) -> bool {
        matches!(
            self,
            Self::FloatMulAdd
                | Self::FloatSin
                | Self::FloatCos
                | Self::FloatExp
                | Self::FloatExp2
                | Self::FloatLn
                | Self::FloatLog
                | Self::FloatLog2
                | Self::FloatLog10
        )
    }
    pub(crate) fn math_symbol(self, width: u8) -> Option<&'static str> {
        Some(match (self, width) {
            (Self::FloatMulAdd, 32) => "fmaf",
            (Self::FloatMulAdd, 64) => "fma",
            (Self::FloatSin, 32) => "sinf",
            (Self::FloatSin, 64) => "sin",
            (Self::FloatCos, 32) => "cosf",
            (Self::FloatCos, 64) => "cos",
            (Self::FloatExp, 32) => "expf",
            (Self::FloatExp, 64) => "exp",
            (Self::FloatExp2, 32) => "exp2f",
            (Self::FloatExp2, 64) => "exp2",
            (Self::FloatLn | Self::FloatLog, 32) => "logf",
            (Self::FloatLn | Self::FloatLog, 64) => "log",
            (Self::FloatLog2, 32) => "log2f",
            (Self::FloatLog2, 64) => "log2",
            (Self::FloatLog10, 32) => "log10f",
            (Self::FloatLog10, 64) => "log10",
            _ => return None,
        })
    }
    pub(crate) fn is_float_class(self) -> bool {
        matches!(
            self,
            Self::FloatIsNan
                | Self::FloatIsFinite
                | Self::FloatIsInfinite
                | Self::FloatIsSignPositive
                | Self::FloatIsSignNegative
                | Self::FloatIsNormal
                | Self::FloatIsSubnormal
                | Self::FloatIsZero
        )
    }
    pub(crate) fn is_float_reduce(self) -> bool {
        matches!(
            self,
            Self::FloatReduceSum
                | Self::FloatReduceProduct
                | Self::FloatReduceMin
                | Self::FloatReduceMax
        )
    }
    pub(crate) fn is_float_op(self) -> bool {
        self.is_float_class()
            || self.is_float_reduce()
            || self.hosted_math()
            || matches!(
                self,
                Self::FloatAbs
                    | Self::FloatNeg
                    | Self::FloatRecip
                    | Self::FloatSqrt
                    | Self::FloatSignum
                    | Self::FloatToDegrees
                    | Self::FloatToRadians
                    | Self::FloatTrunc
                    | Self::FloatFloor
                    | Self::FloatCeil
                    | Self::FloatRound
                    | Self::FloatRoundTiesEven
                    | Self::FloatFract
                    | Self::FloatCopySign
                    | Self::FloatMin
                    | Self::FloatMax
                    | Self::FloatClamp
                    | Self::FloatClampOr
            )
    }
    pub(crate) fn is_bit_count(self) -> bool {
        matches!(
            self,
            Self::CountOnes
                | Self::CountZeros
                | Self::LeadingZeros
                | Self::TrailingZeros
                | Self::LeadingOnes
                | Self::TrailingOnes
        )
    }
    pub(crate) fn is_bit_transform(self) -> bool {
        self.is_bit_count() || matches!(self, Self::ReverseBits | Self::SwapBytes)
    }
    pub(crate) fn is_reduce_integer(self) -> bool {
        matches!(
            self,
            Self::ReduceSum
                | Self::ReduceProduct
                | Self::ReduceMin
                | Self::ReduceMax
                | Self::ReduceAnd
                | Self::ReduceOr
                | Self::ReduceXor
        )
    }
    pub(crate) fn is_extended_integer(self) -> bool {
        matches!(
            self,
            Self::BitNot
                | Self::WrappingNeg
                | Self::WrappingAbs
                | Self::IntSignum
                | Self::IntAbsDiff
                | Self::SaturatingNeg
                | Self::SaturatingAbs
                | Self::SaturatingAdd
                | Self::SaturatingSub
                | Self::IntMin
                | Self::IntMax
                | Self::WrappingShl
                | Self::WrappingShr
                | Self::BitRotateLeft
                | Self::BitRotateRight
        )
    }

    pub(crate) fn is_integer_binary(self) -> bool {
        matches!(
            self,
            Self::WrappingAdd
                | Self::WrappingSub
                | Self::WrappingMul
                | Self::BitAnd
                | Self::BitOr
                | Self::BitXor
                | Self::ProvenAdd
                | Self::ProvenSub
                | Self::ProvenMul
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SlotOp {
    New,
    Capacity,
    Insert,
    Get,
    Take,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum MemoryPredicate {
    Allocated,
    Aligned,
    Readable,
    Writable,
    Initialized,
    Uninitialized,
    Disjoint,
    /// Two safe references designate the same sized storage location.
    SamePlace,
    /// Two safe references designate the same live instance location.
    SameInstance,
    /// The first value is copied from the old value of the second storage
    /// element. This is restricted to direct, typed slice accesses.
    CopiedFrom,
    /// Writes through the first slice are restricted to the listed indices.
    WritesOnly,
}

impl MemoryPredicate {
    pub fn name(self) -> &'static str {
        match self {
            Self::Allocated => "Allocated",
            Self::Aligned => "Aligned",
            Self::Readable => "Readable",
            Self::Writable => "Writable",
            Self::Initialized => "Initialized",
            Self::Uninitialized => "Uninitialized",
            Self::Disjoint => "Disjoint",
            Self::SamePlace => "SamePlace",
            Self::SameInstance => "SameInstance",
            Self::CopiedFrom => "CopiedFrom",
            Self::WritesOnly => "WritesOnly",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum IntBitsOp {
    Shl,
    Shr,
    And,
    Or,
    Xor,
    WrapAdd,
    WrapSub,
    WrapMul,
}

impl IntBitsOp {
    /// Explicit unsigned arithmetic modulo the destination bit width.
    pub fn wrapped(self, left: i128, right: i128, bits: u8) -> Option<i128> {
        if !(1..=64).contains(&bits) || left < 0 || right < 0 { return None; }
        let a = left as u128;
        let b = right as u128;
        let value = match self {
            Self::WrapAdd => a.wrapping_add(b),
            Self::WrapSub => a.wrapping_sub(b),
            Self::WrapMul => a.wrapping_mul(b),
            _ => return None,
        };
        Some((value & ((1u128 << bits)-1)) as i128)
    }
    pub fn is_wrapping(self) -> bool {
        matches!(self, Self::WrapAdd | Self::WrapSub | Self::WrapMul)
    }
}

/// Pure integer candidate for a counted append. No pointers, array reads,
/// calls, statics, or effects; the caller supplies allowed scalar bindings.
pub(crate) fn scalar_append_expr(expr:&Expr,allowed:&impl Fn(usize)->bool)->bool {
    if !matches!(expr.ty,Type::Int(_)){return false;}
    match &expr.kind {
        ExprKind::Int(_)=>true,
        ExprKind::Local(id)=>allowed(*id),
        ExprKind::IntCast(inner)|ExprKind::Neg(inner)=>scalar_append_expr(inner,allowed),
        ExprKind::Binary(_,a,b)|ExprKind::IntBits(_,a,b)=>scalar_append_expr(a,allowed)&&scalar_append_expr(b,allowed),
        _=>false
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ExprKind {
    Int(u128),
    Bool(bool),
    Char(char),
    Text(String),
    Comptime(Box<Expr>),
    // Embedded code carries its own signature and must be lowered afresh.
    ComptimeBlock(#[serde(with = "embedded_code")] Box<Function>),
    None,
    Some(Box<Expr>),
    Unit,
    Local(usize),
    Static(std::sync::Arc<Static>),
    OldStatic(std::sync::Arc<Static>),
    Old {
        parameter: usize,
        deref: bool,
        fields: Vec<usize>,
        /// A typed slice element captured by an old slice access.
        /// Scalar field snapshots leave this absent.
        element: Option<Box<Expr>>,
    },
    Array(Vec<Expr>),
    Record(Vec<(usize, Expr)>),
    Field(Box<Expr>, usize),
    HeapArray(Vec<Expr>),
    CopySlice(Box<Expr>),
    FillArray(Box<Expr>,Box<Expr>),
    DataArray(Vec<Expr>),
    Alloc(Box<Expr>),
    Borrow {
        mutable: bool,
        raw: bool,
        place: Box<Expr>,
    },
    Deref(Box<Expr>),
    Neg(Box<Expr>),
    /// An explicit integer conversion. Verification proves representability.
    IntCast(Box<Expr>),
    IntBits(IntBitsOp, Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    ArithmeticFits(BinOp, Box<Expr>, Box<Expr>),
    MemoryPredicate(MemoryPredicate, Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Subslice {
        base: Box<Expr>,
        start: Box<Expr>,
        end: Box<Expr>,
    },
    Quantified {
        binder: usize,
        start: Box<Expr>,
        end: Box<Expr>,
        predicate: Box<Expr>,
    },
    Ghost {
        bindings: Vec<(usize, Expr)>,
        condition: Box<Expr>,
    },
    Len(Box<Expr>),
    DataCapacity(Box<Expr>),
    DataPush {
        array: Box<Expr>,
        item: Box<Expr>,
        fallible: bool,
    },
    DataPop(Box<Expr>),
    /// Shorten an initialized Copy-element array to length zero without releasing capacity.
    DataClear(Box<Expr>),
    Push(Box<Expr>, Box<Expr>),
    /// Failure leaves the array intact. The candidate is consumed on either edge.
    TryPush(Box<Expr>, Box<Expr>),
    /// Native-only append with a verified spare slot. The source operation's
    /// logical view invalidation still applies.
    PushWithinCapacity(Box<Expr>, Box<Expr>),
    Slots(SlotOp, Vec<Expr>),
    Simd(SimdOp, Vec<Expr>),
    HashMap(HashMapOp, Vec<Expr>),
    OwnedString(OwnedStringOp, Vec<Expr>),
    Shared(SharedOp, Box<Expr>),
    RawIsNull(Box<Expr>),
    RawToRef {
        pointer: Box<Expr>,
        mutable: bool,
    },
    RawInit {
        pointer: Box<Expr>,
        value: Box<Expr>,
    },
    InlineC(#[serde(with = "embedded_code")] Box<InlineC>),
    Inner(Box<Expr>),
    Call(usize, Vec<Expr>, AllocationEffect, Vec<Type>),
    FunctionRef(usize),
    CallIndirect(Box<Expr>, Vec<Expr>, AllocationEffect),
    PackTraitRef {
        reference: Box<Expr>,
        methods: Vec<usize>,
    },
    PackTraitOwner {
        owner: Box<Expr>,
        methods: Vec<usize>,
    },
    BorrowTraitOwner(Box<Expr>),
    PackTraitInline {
        value: Box<Expr>,
        methods: Vec<usize>,
    },
    BorrowTraitInline(Box<Expr>),
    /// Native-only projection carrying the concrete receiver of a proven witness.
    TraitOwnerData(Box<Expr>),
    CallTrait {
        receiver: Box<Expr>,
        slot: usize,
        args: Vec<Expr>,
    },
    Slice(Box<Expr>),
    StringFromBytes(Box<Expr>),
    Error,
    /// Preserve capacity and shorten a Copy array to min(len, requested).
    DataTruncate(Box<Expr>,Box<Expr>),
    /// Remove an existing indexed Copy element, preserving order.
    DataRemove(Box<Expr>,Box<Expr>),
    /// Immutable file snapshot in static native storage.
    AssetBytes(std::sync::Arc<[u8]>),
    /// Interstitial staged request, never a native or cached executable value.
    GpuKernelArtifact(#[serde(with="embedded_code")] GpuKernelRequest),
    /// A verifier-checked refinement or widening of the same Copy enum layout.
    EnumRetype(Box<Expr>),
}

#[derive(Clone,Debug,PartialEq,Eq,Hash)]
pub struct GpuKernelRequest {pub function:usize,pub width:u32,pub resident:bool,pub packed8:bool,pub f16_bits:bool,pub wide128:bool}

/// Runtime operands only. Proof expressions carry additional children that
/// must stay out of native lowering and optimization.
macro_rules! runtime_children_impl {
    ($kind:expr,$visit:ident,$iter:ident) => {{
        use ExprKind as E;
        match $kind {
            E::Some(value)
            | E::Field(value, _)
            | E::Alloc(value)
            | E::Deref(value)
            | E::Neg(value)
            | E::IntCast(value)
            | E::EnumRetype(value)
            | E::Not(value)
            | E::Len(value)
            | E::DataCapacity(value)
            | E::DataPop(value)
        | E::DataClear(value)
            | E::RawIsNull(value)
            | E::Inner(value)
            | E::StringFromBytes(value)
            | E::CopySlice(value)
            | E::Slice(value)
            | E::PackTraitRef {
                reference: value, ..
            }
            | E::PackTraitOwner { owner: value, .. }
            | E::PackTraitInline { value, .. }
            | E::BorrowTraitInline(value)
            | E::BorrowTraitOwner(value)
            | E::TraitOwnerData(value)
            | E::Borrow { place: value, .. }
            | E::RawToRef { pointer: value, .. }
            | E::Shared(_, value) => $visit(value)?,
            E::FillArray(left,right)
            | E::Binary(_, left, right)
            | E::ArithmeticFits(_, left, right)
            | E::IntBits(_, left, right)
            | E::DataPush {
                array: left,
                item: right,
                ..
            }
            | E::DataTruncate(left,right)
            | E::DataRemove(left,right)
            | E::Push(left, right)
            | E::TryPush(left, right)
            | E::PushWithinCapacity(left, right)
            | E::Index(left, right)
            | E::RawInit {
                pointer: left,
                value: right,
            } => {
                $visit(left)?;
                $visit(right)?;
            }
            E::Subslice { base, start, end } => {
                $visit(base)?;
                $visit(start)?;
                $visit(end)?;
            }
            E::Record(fields) => {
                for (_, value) in fields {
                    $visit(value)?;
                }
            }
            E::Array(values)
            | E::HashMap(_, values)
            | E::OwnedString(_, values)
            | E::HeapArray(values)
            | E::DataArray(values)
            | E::Call(_, values, ..)
            | E::Slots(_, values)
            | E::Simd(_, values)
            | E::MemoryPredicate(_, values) => {
                for value in values {
                    $visit(value)?;
                }
            }
            E::InlineC(block) => {
                for value in block.arguments.$iter() {
                    $visit(value)?;
                }
            }
            E::CallIndirect(target, values, _) => {
                $visit(target)?;
                for value in values {
                    $visit(value)?;
                }
            }
            E::CallTrait { receiver, args, .. } => {
                $visit(receiver)?;
                for value in args {
                    $visit(value)?;
                }
            }
            E::Int(_)
            | E::Bool(_)
            | E::Char(_)
            | E::Text(_) | E::AssetBytes(_) | E::GpuKernelArtifact(_)
            | E::None
            | E::Unit
            | E::Local(_)
            | E::Static(_)
            | E::OldStatic(_)
            | E::FunctionRef(_)
            | E::Old { .. }
            | E::Quantified { .. }
            | E::Ghost { .. }
            | E::Comptime(_)
            | E::ComptimeBlock(_)
            | E::Error => {}
        }
        Ok(())
    }};
}
/// Read-only traversal of exactly the same runtime children as the mutable
/// visitor. A shared match keeps proof-only expression treatment identical.
pub(crate) fn runtime_children<T>(
    expr: &Expr,
    mut visit: impl FnMut(&Expr) -> Result<(), T>,
) -> Result<(), T> {
    runtime_children_impl!(&expr.kind, visit, iter)
}
pub(crate) fn runtime_children_mut<T>(
    expr: &mut Expr,
    mut visit: impl FnMut(&mut Expr) -> Result<(), T>,
) -> Result<(), T> {
    runtime_children_impl!(&mut expr.kind, visit, iter_mut)
}

// Keep both variant numbers in the binary format. Skipping an enum
// variant can shift the numeric tags of subsequent variants on decode.
mod embedded_code {
    pub fn serialize<T, S: serde::Serializer>(_: &T, _: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom(
            "embedded function requires lowering",
        ))
    }

    pub fn deserialize<'de, T, D: serde::Deserializer<'de>>(_: D) -> Result<T, D::Error> {
        Err(serde::de::Error::custom(
            "embedded function requires lowering",
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum OwnedStringOp {
    New,
    WithCapacity,
    FromString,
    FromBytes,
    Len,
    Capacity,
    View,
    Append,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Static {
    pub constant: bool,
    pub id: usize,
    pub name: String,
    pub ty: Type,
    pub mutable: bool,
    pub initial: ScalarStatic,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ScalarStatic {
    Int(i128),
    Bool(bool),
    Char(char),
}

impl Expr {
    pub(crate) fn unchecked_array_read(&self) -> Option<(&Expr, &Expr, usize)> {
        let ExprKind::Index(base, index) = &self.kind else {
            return None;
        };
        let Type::Inline(item, n) = &base.ty else {
            return None;
        };
        if *n == 0
            || !matches!(self.ty, Type::Int(_))
            || **item != self.ty
            || index.ty != Type::USIZE
            || !matches!(index.kind, ExprKind::Local(_))
        {
            return None;
        }
        match &base.kind {
            ExprKind::Local(_) => {}
            ExprKind::Deref(pointer)
                if matches!(pointer.kind, ExprKind::Local(_))
                    && matches!(&pointer.ty, Type::Ptr {mutable:false, inner} if **inner == base.ty) =>
                {}
            _ => return None,
        }
        Some((base, index, *n))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Instr {
    pub kind: InstrKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum InstrKind {
    Live(usize, Option<Expr>),
    Eval(Expr),
    Assert(Expr),
    AssertProof(Expr),
    /// A scalar premise and its review reason. Erased outside audit builds.
    Trust(Expr, String),
    /// Exactly one fixed-array integer load. Only its bounds are unverified.
    UncheckedRead(usize, Expr, String),
    AssertMethodCoverage(String),
    ApplyContract {
        callee: usize,
        arguments: Vec<Expr>,
        guarantees: Vec<Expr>,
    },
    Store {
        place: Expr,
        value: Expr,
        op: AssignOp,
    },
    Destroy(Expr),
    End(usize),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Terminator {
    Goto(usize),
    Branch {
        condition: Expr,
        yes: usize,
        no: usize,
    },
    Return(Expr),
    Unreachable,
    RequirementFailed,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Block {
    pub instructions: Vec<Instr>,
    pub end: Terminator,
    pub(crate) allocator: AllocatorMode,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AllocatorMode {
    #[default]
    Inherit,
    Heap,
    Refuse,
    SlotProvider(usize),
}

impl AllocatorMode {
    pub(crate) fn resolve(self, inherited: Self) -> Self {
        if self == Self::Inherit {
            inherited
        } else {
            self
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Local {
    pub name: String,
    pub ty: Type,
    pub mutable: bool,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct InlineC {
    pub arguments: Vec<Expr>,
    pub source: crate::syntax::CSource,
    pub contract: Signature,
    pub module: usize,
}

/// A selected provider may refine a may-allocate interface with a plain
/// fn body. Only the current proof scheduler upgrades Candidate to
/// VerifiedFree, after independent verification of the selected closure.
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq,Hash)]
pub(crate) enum ProviderAllocation {
    #[default]
    None,
    Candidate,
    VerifiedFree,
}

/// The declared native-borrow frame of a statically selected trait method
/// matched the current typed implementation. Only the proof scheduler may
/// publish Verified after completing that exact ordinary method.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum TraitHandleContract {
    #[default]
    None,
    Matched,
    Verified,
}

/// The current typed implementation matches an explicitly empty trait
/// memory frame. Only the proof scheduler may publish Verified.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum TraitMemoryContract {
    #[default]
    None,
    Matched,
    Verified,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Signature {
    pub(crate) generated_thread_copy: bool,
    pub(crate) provider_allocation: ProviderAllocation,
    pub(crate) trait_handle_contract: TraitHandleContract,
    pub(crate) trait_memory_contract: TraitMemoryContract,
    /// A typed signature-only reachability dependency. When a selected
    /// BorrowHandle closer is unavailable, no permission frame is installed
    /// and this function cannot supply a proof or executable definition.
    pub(crate) unavailable_effect_closers: Vec<usize>,
    pub name: String,
    pub type_params: usize,
    pub foreign: Option<crate::ffi::ForeignSignature>,
    pub ffi: Option<Box<crate::ffi::FfiInterface>>,
    pub allocation: AllocationEffect,
    pub body_allocation: AllocationEffect,
    pub declaration: Span,
    pub params: Vec<Local>,
    pub ret: Type,
    pub span: Span,
    pub requires: Vec<Expr>,
    pub inferred_requirement: bool,
    pub inferred_origins: Vec<Vec<Span>>,
    pub(crate) call_write_footprint: Option<std::sync::Arc<WriteFootprint>>,
    pub permission_frame: Option<Box<PermissionFrame>>,
    pub(crate) call_permissions: Option<std::sync::Arc<CallPermissions>>,
    pub(crate) call_memory: Option<std::sync::Arc<CallMemory>>,
    pub(crate) dispatch_ready: bool,
    pub(crate) static_effects: Option<std::sync::Arc<StaticEffects>>,
    pub(crate) starts_program: bool,
    pub(crate) mutable_statics: bool,
    pub ensures: Vec<Expr>,
    pub(crate) declared_ensures: Option<usize>,
}

/// Field or element indices relative to the entry pointee of one parameter.
/// The parent's type determines the kind of each index. An empty path denotes
/// the whole pointee. An unresolved index widens to the containing array.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Deserialize, serde::Serialize,
)]
pub struct WritePath {
    pub parameter: usize,
    pub projections: Vec<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, serde::Deserialize, serde::Serialize)]
pub struct WriteFootprint {
    pub unknown: bool,
    pub writes: Vec<WritePath>,
    /// No parameter write can reach a return other than Some.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_on_some: bool,
    /// Necessary entry conditions for each possible nested array write.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) indexed: Vec<IndexedWrite>,
    /// Guarded helper guarantees common to all present returns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) forwarded: Vec<ForwardedCopy>,
    /// A present return requires this two-step entry lookup to match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) required_match: Option<Box<EntryMatch>>,
    /// Every first parameter write and every true result require a live
    /// selector whose entry value lies outside the dense prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) required_vacancy: Option<Box<EntryMatch>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Deserialize, serde::Serialize)]
pub(crate) struct EntryMatch {
    pub selector: [usize; 2],
    pub field: usize,
    pub rows: [usize; 2],
}

impl EntryMatch {
    // Check the actual prefix layout on publication, cache import and use.
    // A numeric field path alone is not evidence of an initialized array.
    pub(crate) fn lengths(&self, params: &[Local]) -> Option<[usize; 2]> {
        let [receiver, key] = params else { return None };
        let Type::Ptr {
            mutable: true,
            inner,
        } = &receiver.ty
        else {
            return None;
        };
        let (Type::Record(owner), Type::Record(record)) = (inner.as_ref(), &key.ty) else {
            return None;
        };
        if key.mutable
            || record.is_enum_type()
            || record.fields.get(self.field)?.ty != Type::USIZE
            || !record.fields.iter().all(|f| matches!(f.ty, Type::Int(_)))
        {
            return None;
        }
        let length = |[child, data]: [usize; 2], expected: &Type| {
            let Type::Record(column) = &owner.fields.get(child)?.ty else {
                return None;
            };
            let prefix = column.prefix?;
            let Type::Inline(element, _) = &column.fields.get(data)?.ty else {
                return None;
            };
            (prefix.data == data && element.as_ref() == expected).then_some(prefix.len)
        };
        Some([
            length(self.selector, &Type::USIZE)?,
            length(self.rows, &key.ty)?,
        ])
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Deserialize, serde::Serialize)]
pub(crate) struct ForwardedCopy {
    // The helper's index is entry(selector[argument.field]).
    pub selector: [usize; 2],
    pub field: usize,
    pub exit_length: [usize; 2],
    pub action: ForwardedAction,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Deserialize, serde::Serialize)]
pub(crate) enum ForwardedAction {
    // data[index] = entry(data[len - 1])
    Tail {
        data: [usize; 2],
        len: usize,
    },
    // data[entry(rows[len - 1].field)] = index
    Repair {
        data: [usize; 2],
        rows: [usize; 2],
        len: usize,
        field: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Deserialize, serde::Serialize)]
pub(crate) struct IndexedWrite {
    pub target: [usize; 2],
    // None denotes the written coordinate itself. Otherwise test a value
    // in a parallel column at that same coordinate.
    pub observed: Option<([usize; 2], Option<usize>)>,
    pub expected: EntryNumber,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Deserialize, serde::Serialize)]
pub(crate) enum EntryNumber {
    ArgumentField(usize, usize),
    Predecessor([usize; 2]),
    Length([usize; 2]),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize)]
pub struct PermissionFrame {
    pub span: Span,
    pub reads: Vec<WritePath>,
    pub writes: Vec<WritePath>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub static_reads: Vec<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub static_writes: Vec<usize>,
    pub allocates: bool,
    pub deallocates: bool,
    pub callbacks: Vec<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub spawned_callbacks: Vec<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub spawned_partitions: Vec<SpawnedPartition>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lent_callbacks: Vec<LentCallback>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub started_callbacks: Vec<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dispatched_callbacks: Vec<usize>,
    pub(crate) handle: Option<HandleEffect>,
    pub(crate) handle_borrows: Vec<HandleBorrow>,
    /// Paired trusted copyable-key registry lifecycle; never a Hue handle or
    /// proof that a key is live. Both actions conservatively may deallocate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) registry: Option<RegistryEffect>,
    /// Exact trusted scalar Dispatch function owning the private queue that
    /// this drain may execute and release. This grants no callback/handle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) queue_drain: Option<usize>,
}

impl PermissionFrame {
    pub(crate) fn empty_trait_memory(&self)->bool {
        // Exhaustive: any added permission must be considered here.
        let Self {span:_,reads,writes,static_reads,static_writes,allocates,deallocates,
            callbacks,spawned_callbacks,spawned_partitions,lent_callbacks,started_callbacks,
            dispatched_callbacks,handle,handle_borrows,registry,queue_drain}=self;
        reads.is_empty()&&writes.is_empty()&&static_reads.is_empty()&&static_writes.is_empty()
            && !*allocates&&!*deallocates&&callbacks.is_empty()&&spawned_callbacks.is_empty()
            && spawned_partitions.is_empty()&&lent_callbacks.is_empty()&&started_callbacks.is_empty()
            && dispatched_callbacks.is_empty()&&handle.is_none()&&handle_borrows.is_empty()
            && registry.is_none()&&queue_drain.is_none()
    }
}

impl Signature {
    pub(crate) fn empty_trait_memory_shape(&self)->bool {
        let closed=|ty:&Type|crate::generics::supported_argument(ty)
            && crate::generics::substitute(ty,&|_|None).is_some();
        self.type_params==0 && self.foreign.is_none() && self.ffi.is_none()
            && self.allocation==crate::syntax::AllocationEffect::Free
            && self.body_allocation==crate::syntax::AllocationEffect::Free
            && self.unavailable_effect_closers.is_empty()
            && self.declared_ensures.is_some()
            && self.params.len()==1 && self.params[0].name=="self" && !self.params[0].mutable
            && closed(&self.params[0].ty)&&closed(&self.ret)
            && self.permission_frame.as_ref().is_some_and(|frame|frame.empty_trait_memory())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize)]
pub(crate) enum RegistryEffect {
    Create { stop: usize },
    Stop { parameter: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)]
pub struct SpawnedPartition {
    pub callback: usize,
    pub slice: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)]
pub struct LentCallback {
    pub callback: usize,
    pub environment: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct StaticEffects {
    pub reads: Vec<std::sync::Arc<Static>>,
    pub writes: Vec<std::sync::Arc<Static>>,
    pub unknown: bool,
}

impl StaticEffects {
    pub(crate) fn is_empty(&self) -> bool {
        !self.unknown && self.reads.is_empty() && self.writes.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize)]
pub(crate) enum HandleEffect {
    Acquire { closer: usize },
    Release { parameter: usize },
    Loan { closer: usize },
    EndLoan { parameter: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize)]
pub(crate) struct HandleBorrow {
    pub parameter: usize,
    pub closer: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, serde::Deserialize, serde::Serialize)]
pub struct ReadFootprint {
    pub unknown: bool,
    pub reads: Vec<WritePath>,
}

#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct CallPermissions {
    pub reads: ReadFootprint,
    pub deallocates: bool,
}

impl WritePath {
    pub(crate) fn covers(&self, other: &Self) -> bool {
        self.parameter == other.parameter && other.projections.starts_with(&self.projections)
    }

    pub(crate) fn type_in<'a>(&self, params: &'a [Local]) -> Option<&'a Type> {
        if !matches!(
            params.get(self.parameter)?.ty,
            Type::Ptr { mutable: true, .. } | Type::RawPtr { mutable: true, .. }
        ) {
            return None;
        }
        self.read_type_in(params)
    }

    pub(crate) fn read_type_in<'a>(&self, params: &'a [Local]) -> Option<&'a Type> {
        let (Type::Ptr { inner, .. } | Type::RawPtr { inner, .. }) =
            &params.get(self.parameter)?.ty
        else {
            return None;
        };
        let mut ty = inner.as_ref();
        for &id in &self.projections {
            ty = match ty {
                Type::Record(record) => &record.fields.get(id)?.ty,
                Type::Inline(item, length) if id < *length => item,
                Type::Slice(item) => item,
                _ => return None,
            };
        }
        Some(ty)
    }
}

impl ReadFootprint {
    pub(crate) fn is_empty(&self) -> bool {
        !self.unknown && self.reads.is_empty()
    }

    pub(crate) fn valid_for(&self, signature: &Signature) -> bool {
        if self.unknown {
            return self.reads.is_empty() && signature.permission_frame.is_none();
        }
        self.reads.len() <= WriteFootprint::MAX_WRITES
            && self.reads.iter().all(|read| {
                (read.read_type_in(&signature.params).is_some()
                    || read.projections.is_empty()
                        && matches!(
                            signature
                                .params
                                .get(read.parameter)
                                .map(|parameter| &parameter.ty),
                            Some(Type::TraitRef(_))
                        ))
                    && signature
                        .permission_frame
                        .as_ref()
                        .is_none_or(|frame| frame.reads.iter().any(|place| place.covers(read)))
            })
    }
}

impl ForwardedCopy {
    pub(crate) fn valid_for(&self, signature: &Signature) -> bool {
        let [receiver, key] = signature.params.as_slice() else {
            return false;
        };
        let Type::Ptr {
            mutable: true,
            inner,
        } = &receiver.ty
        else {
            return false;
        };
        let (Type::Record(owner), Type::Record(key_ty)) = (inner.as_ref(), &key.ty) else {
            return false;
        };
        let prefix = |i: usize| {
            let Type::Record(column) = &owner.fields.get(i)?.ty else {
                return None;
            };
            column.prefix
        };
        let element = |[i, j]: [usize; 2]| {
            if prefix(i)?.data != j {
                return None;
            }
            let Type::Record(column) = &owner.fields.get(i)?.ty else {
                return None;
            };
            let Type::Inline(element, _) = &column.fields.get(j)?.ty else {
                return None;
            };
            Some(element.as_ref())
        };
        !key.mutable
            && key_ty
                .fields
                .get(self.field)
                .is_some_and(|f| f.ty == Type::USIZE)
            && element(self.selector) == Some(&Type::USIZE)
            && prefix(self.exit_length[0]).is_some_and(|p| p.len == self.exit_length[1])
            && match self.action {
                ForwardedAction::Tail { data, len } => {
                    element(data).is_some() && prefix(data[0]).is_some_and(|p| p.len == len)
                }
                ForwardedAction::Repair {
                    data,
                    rows,
                    len,
                    field,
                } => {
                    element(data) == Some(&Type::USIZE)
                        && prefix(rows[0]).is_some_and(|p| p.len == len)
                        && matches!(element(rows),Some(Type::Record(row)) if row.fields.get(field).is_some_and(|f| f.ty == Type::USIZE))
                }
            }
    }
}

impl IndexedWrite {
    pub(crate) fn valid_for(&self, signature: &Signature) -> bool {
        let path = |fields: [usize; 2]| {
            WritePath {
                parameter: 0,
                projections: fields.to_vec(),
            }
            .type_in(&signature.params)
        };
        if !matches!(path(self.target), Some(Type::Inline(..))) {
            return false;
        }
        if let Some((column, field)) = self.observed {
            let Some(Type::Inline(element, _)) = path(column) else {
                return false;
            };
            match (element.as_ref(), field) {
                (Type::Record(record), Some(i))
                    if record.fields.get(i).is_some_and(|f| f.ty == Type::USIZE) => {}
                (ty, None) if *ty == Type::USIZE => {}
                _ => return false,
            }
        }
        match self.expected {
            EntryNumber::ArgumentField(p, i) => signature.params.get(p).is_some_and(|param| {
                !param.mutable
                    && matches!(&param.ty, Type::Record(record)
                    if record.fields.get(i).is_some_and(|f| f.ty == Type::USIZE))
            }),
            EntryNumber::Predecessor(fields) => path(fields) == Some(&Type::USIZE),
            EntryNumber::Length([child, len]) => {
                let Some(Type::Record(column)) = (WritePath {
                    parameter: 0,
                    projections: vec![child],
                })
                .type_in(&signature.params) else {
                    return false;
                };
                column
                    .prefix
                    .is_some_and(|p| p.len == len && self.target == [child, p.data])
            }
        }
    }
}

impl WriteFootprint {
    pub(crate) const MAX_WRITES: usize = 64;

    pub(crate) fn is_empty(&self) -> bool {
        !self.unknown && self.writes.is_empty()
    }

    pub(crate) fn valid_for(&self, signature: &Signature) -> bool {
        if self.required_vacancy.as_ref().is_some_and(|rule| {
            !matches!(signature.ret, Type::Bool)
                || self.indexed.is_empty()
                || signature
                    .params
                    .get(..2)
                    .and_then(|params| rule.lengths(params))
                    .is_none()
        }) {
            return false;
        }
        if self.required_match.as_ref().is_some_and(|rule| {
            self.indexed.is_empty() || rule.lengths(&signature.params).is_none()
        }) {
            return false;
        }
        if !self.forwarded.is_empty()
            && (self.indexed.is_empty()
                || self.forwarded.len() > Self::MAX_WRITES
                || !self.forwarded.iter().all(|rule| rule.valid_for(signature)))
        {
            return false;
        }
        if !self.indexed.is_empty() {
            if self.unknown
                || self.writes.is_empty()
                || self.indexed.len() > Self::MAX_WRITES
                || !self.indexed.iter().all(|w| w.valid_for(signature))
            {
                return false;
            }
            if self.only_on_some {
                if self
                    .indexed
                    .iter()
                    .any(|w| matches!(w.expected, EntryNumber::Length(_)))
                {
                    return false;
                }
            } else if !matches!(signature.ret, Type::Bool)
                || !self.forwarded.is_empty()
                || self.required_match.is_some()
                || self.indexed.iter().any(|w| {
                    w.observed.is_some() || matches!(w.expected, EntryNumber::Predecessor(_))
                })
            {
                return false;
            }
        }
        if self.only_on_some
            && (self.unknown || self.writes.is_empty() || !matches!(signature.ret, Type::Option(_)))
        {
            return false;
        }
        if self.unknown {
            return self.writes.is_empty();
        }
        self.writes.len() <= Self::MAX_WRITES
            && self
                .writes
                .iter()
                .all(|write| write.type_in(&signature.params).is_some())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CallMemory {
    pub scalar_update: Option<ScalarUpdate>,
    pub owner_result: Option<crate::inference::ScalarFacts>,
    pub owner_enum_result: Option<OwnerEnumResult>,
    pub text_result: Option<TextReturn>,
    pub slice_result: Option<SliceReturn>,
}

/// Narrow direct-call fact. This is attached to the *current* exact typed
/// return signature after independent verification; persisted reports use
/// relative indices only, never a process-local type or allocation identity.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct OwnerEnumResult {
    pub return_ty: Type,
    pub tag: usize,
    pub field: usize,
}

/// Caller-relative view; mutability is preserved by the verified signature. None preserves the entire argument; Some is
/// a half-open window, proven within that argument on all return paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SliceReturn {
    pub parameter: usize,
    // Exact direct inline or shared uniquely-owned array field; None is the original shared slice.
    pub field: Option<usize>,
    pub window: Option<(SliceMeasure, SliceMeasure)>,
}

/// A constant or a copy of an immutable scalar entry argument, not an
/// abstract verification root or a callee-local expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SliceMeasure {
    Constant(u64),
    Argument(usize),
    // Snapshot of one scalar field of an unchanged record parameter.
    RecordField(usize, usize),
    // Verified zero-based prefix of a direct inline or owning array field. The actual
    // returned descriptor supplies its length; the callee proved the bound.
    ActualPrefix,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TextReturn {
    pub may_be_literal: bool,
    // Backing paths may name a whole owner solely for lifetime tracking.
    pub origin_only: bool,
    pub sources: Vec<TextSource>,
    pub may_be_absent: bool,
    pub extent: Option<TextExtent>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct TextSource {
    pub path: WritePath,
    // A known byte offset and length relative to the selected parameter place.
    // Dynamic offsets or incomplete paths retain the entire enclosing place.
    pub window: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TextExtent {
    pub min: u64,
    pub max: u64,
    pub len_argument: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ScalarUpdate {
    pub pointer: usize,
    pub operand: usize,
    pub op: BinOp,
    pub origin: Span,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Function {
    pub id: usize,
    pub signature: Signature,
    pub locals: Vec<Local>,
    pub blocks: Vec<Block>,
    pub trait_contract: Option<Span>,
    pub effects: Effects,
    pub callees: Vec<usize>,
    pub(crate) address_taken: Vec<usize>,
    pub has_staging: bool,
    /// Proved limit for direct runtime loop-body entries in one invocation.
    pub iteration_bound: Option<Box<IterationBound>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct IterationBound {
    pub span: Span,
    pub limit: u64,
    pub upper_bound: u64,
}

/// Direct, conservative candidates from typed IR. Calls are listed separately.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize)]
pub struct Effects {
    pub may_read_pointee: bool,
    pub may_write_pointee: bool,
    pub may_allocate: bool,
    pub may_resize: bool,
    pub may_deallocate: bool,
    pub may_invalidate_heap: bool,
    pub may_return_pointer: bool,
}

impl Function {
    pub(crate) fn summarize(&mut self) {
        let mut effects = Effects {
            may_read_pointee: self.signature.foreign.is_some_and(|foreign| {
                matches!(
                    foreign.trust,
                    Some(
                        crate::ffi::ForeignTrust::Read { .. }
                            | crate::ffi::ForeignTrust::CStr { .. }
                    )
                )
            }),
            may_return_pointer: contains_pointer(&self.signature.ret),
            may_invalidate_heap: self.locals.iter().any(|local| local.ty.needs_drop()),
            may_deallocate: self.locals.iter().any(|local| local.ty.needs_drop()),
            ..Effects::default()
        };
        let mut calls = CalleeUses::default();
        let mut staging = false;
        for block in &self.blocks {
            for instruction in &block.instructions {
                match &instruction.kind {
                    InstrKind::Live(_, Some(expr))
                    | InstrKind::Assert(expr)
                    | InstrKind::AssertProof(expr)
                    | InstrKind::Trust(expr, _)
                    | InstrKind::UncheckedRead(_, expr, _)
                    | InstrKind::Destroy(expr) => {
                        summarize_expr(expr, &mut effects, &mut calls, &mut staging);
                    }
                    InstrKind::Eval(expr) => {
                        effects.may_invalidate_heap |= expr.ty.needs_drop();
                        effects.may_deallocate |= expr.ty.needs_drop();
                        summarize_expr(expr, &mut effects, &mut calls, &mut staging);
                    }
                    InstrKind::ApplyContract { callee, .. } => {
                        calls.all.insert(*callee);
                    }
                    InstrKind::Store { place, value, .. } => {
                        effects.may_write_pointee |= indirect(place);
                        summarize_expr(place, &mut effects, &mut calls, &mut staging);
                        summarize_expr(value, &mut effects, &mut calls, &mut staging);
                    }
                    InstrKind::Live(_, None)
                    | InstrKind::End(_)
                    | InstrKind::AssertMethodCoverage(_) => {}
                }
            }
            match &block.end {
                Terminator::Branch { condition, .. } | Terminator::Return(condition) => {
                    summarize_expr(condition, &mut effects, &mut calls, &mut staging);
                }
                Terminator::Goto(_) | Terminator::Unreachable | Terminator::RequirementFailed => {}
            }
        }
        self.effects = effects;
        self.callees = calls.all.into_iter().collect();
        self.address_taken = calls.address_taken.into_iter().collect();
        self.has_staging = staging;
    }
}

fn contains_pointer(ty: &Type) -> bool {
    match ty {
        Type::Ptr { .. } | Type::RawPtr { .. } | Type::TraitRef(_) | Type::String => true,
        Type::Record(record) => record
            .fields
            .iter()
            .any(|field| contains_pointer(&field.ty)),
        Type::Option(inner)
        | Type::Inline(inner, _)
        | Type::Simd(inner, _)
        | Type::Owner(inner)
        | Type::HeapArray(inner)
        | Type::Slice(inner) => contains_pointer(inner),
        _ => false,
    }
}

fn indirect(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Deref(_) => true,
        ExprKind::Field(base, _) => indirect(base),
        ExprKind::Index(base, _) => {
            matches!(base.ty, Type::Ptr { .. } | Type::HeapArray(_)) || indirect(base)
        }
        _ => false,
    }
}

#[derive(Default)]
struct CalleeUses {
    all: std::collections::BTreeSet<usize>,
    address_taken: std::collections::BTreeSet<usize>,
}

fn summarize_expr(expr: &Expr, effects: &mut Effects, calls: &mut CalleeUses, staging: &mut bool) {
    use ExprKind as E;
    effects.may_read_pointee |= indirect(expr);
    match &expr.kind {
        E::FunctionRef(id) => {
            // References give the scheduler a conservative dependency set.
            // Verification records which targets actually receive a call.
            calls.address_taken.insert(*id);
            calls.all.insert(*id);
        }
        E::CallIndirect(target, args, _) => {
            summarize_expr(target, effects, calls, staging);
            for arg in args {
                summarize_expr(arg, effects, calls, staging);
            }
        }
        E::PackTraitRef { reference, methods } => {
            calls.all.extend(methods.iter().copied());
            calls.address_taken.extend(methods.iter().copied());
            summarize_expr(reference, effects, calls, staging);
        }
        E::PackTraitOwner { owner, methods } => {
            calls.all.extend(methods.iter().copied());
            calls.address_taken.extend(methods.iter().copied());
            summarize_expr(owner, effects, calls, staging);
        }
        E::PackTraitInline { value, methods } => {
            calls.all.extend(methods.iter().copied());
            calls.address_taken.extend(methods.iter().copied());
            summarize_expr(value, effects, calls, staging);
        }
        E::BorrowTraitInline(value) => summarize_expr(value, effects, calls, staging),
        E::BorrowTraitOwner(owner) | E::TraitOwnerData(owner) => {
            summarize_expr(owner, effects, calls, staging)
        }
        E::CallTrait { receiver, args, .. } => {
            effects.may_read_pointee = true;
            summarize_expr(receiver, effects, calls, staging);
            for arg in args {
                summarize_expr(arg, effects, calls, staging);
            }
        }
        E::Call(id, args, _, _) => {
            calls.all.insert(*id);
            for arg in args {
                summarize_expr(arg, effects, calls, staging);
            }
        }
        E::Shared(op, operand) => {
            let constructor = matches!(op, SharedOp::New | SharedOp::TryNew);
            effects.may_allocate |= constructor;
            effects.may_read_pointee |= !constructor;
            summarize_expr(operand, effects, calls, staging);
        }
        E::HashMap(op, args) => {
            effects.may_allocate |= *op == HashMapOp::Insert;
            effects.may_deallocate |= matches!(op, HashMapOp::Insert | HashMapOp::Remove);
            for arg in args {
                summarize_expr(arg, effects, calls, staging);
            }
        }
        E::Simd(op, args) => {
            effects.may_write_pointee |= matches!(
                op,
                SimdOp::CopyToSlice
                    | SimdOp::StoreChunkProven
                    | SimdOp::StoreChunkIfPresent
                    | SimdOp::ScatterPointers
                    | SimdOp::ScatterPointersSelect
                    | SimdOp::StoreSelect
                    | SimdOp::StoreSelectProven
                    | SimdOp::Scatter
                    | SimdOp::ScatterSelect
                    | SimdOp::ScatterProven
                    | SimdOp::ScatterSelectProven
                    | SimdOp::LaneSet
                    | SimdOp::LaneSetChecked
            );
            for arg in args {
                summarize_expr(arg, effects, calls, staging);
            }
        }
        E::Slots(op, args) => {
            if let Some(receiver) = args.first() {
                effects.may_write_pointee |=
                    matches!(op, SlotOp::Insert | SlotOp::Take) && indirect(receiver);
            }
            for arg in args {
                summarize_expr(arg, effects, calls, staging);
            }
        }
        E::OwnedString(op, args) => {
            let append = matches!(op, OwnedStringOp::Append);
            effects.may_allocate |= append
                || matches!(
                    op,
                    OwnedStringOp::WithCapacity
                        | OwnedStringOp::FromString
                        | OwnedStringOp::FromBytes
                );
            effects.may_read_pointee |=
                append || matches!(op, OwnedStringOp::FromString | OwnedStringOp::FromBytes);
            effects.may_resize |= append;
            effects.may_deallocate |= append;
            effects.may_invalidate_heap |= append;
            for arg in args {
                summarize_expr(arg, effects, calls, staging);
            }
        }
        E::Record(fields) => {
            for (_, field) in fields {
                summarize_expr(field, effects, calls, staging);
            }
        }
        E::Array(values)
        | E::HeapArray(values)
        | E::DataArray(values)
        | E::MemoryPredicate(_, values) => {
            effects.may_allocate |= !values.is_empty() && matches!(expr.kind, E::HeapArray(_));
            for value in values {
                summarize_expr(value, effects, calls, staging);
            }
        }
        E::Comptime(_) | E::ComptimeBlock(_) | E::GpuKernelArtifact(_) => *staging = true,
        E::Field(value, _)
        | E::RawIsNull(value)
        | E::RawToRef { pointer: value, .. }
        | E::Some(value)
        | E::Alloc(value)
        | E::Deref(value)
        | E::Neg(value)
        | E::IntCast(value)
            | E::EnumRetype(value)
        | E::Not(value)
        | E::Len(value)
        | E::DataCapacity(value)
        | E::DataPop(value)
        | E::DataClear(value)
        | E::Inner(value)
        | E::Slice(value)
        | E::Borrow { place: value, .. } => {
            effects.may_allocate |= matches!(expr.kind, E::Alloc(_));
            effects.may_invalidate_heap |= matches!(expr.kind,E::DataPop(_) | E::DataClear(_)) && matches!(value.ty,Type::HeapArray(_));
            effects.may_read_pointee |= matches!(expr.kind, E::Len(_) | E::Slice(_))
                && matches!(value.ty, Type::Ptr { .. } | Type::HeapArray(_));
            summarize_expr(value, effects, calls, staging);
        }
        E::DataTruncate(array,length)|E::DataRemove(array,length)=>{
            effects.may_invalidate_heap |= matches!(array.ty,Type::HeapArray(_));
            summarize_expr(array,effects,calls,staging);
            summarize_expr(length,effects,calls,staging);
        }
        E::FillArray(length,initializer) => {
            effects.may_allocate=true;
            summarize_expr(length,effects,calls,staging);
            summarize_expr(initializer,effects,calls,staging);
        }
        E::CopySlice(bytes) => {
            effects.may_allocate = true;
            effects.may_read_pointee = true;
            summarize_expr(bytes, effects, calls, staging);
        }
        E::StringFromBytes(bytes) => {
            effects.may_read_pointee = true;
            summarize_expr(bytes, effects, calls, staging);
        }
        E::RawInit { pointer, value } => {
            effects.may_write_pointee = true;
            summarize_expr(pointer, effects, calls, staging);
            summarize_expr(value, effects, calls, staging);
        }
        E::InlineC(block) => {
            if let Some(frame) = &block.contract.permission_frame {
                effects.may_read_pointee |= !frame.reads.is_empty();
                effects.may_write_pointee |= !frame.writes.is_empty();
                effects.may_allocate |= frame.allocates;
                effects.may_deallocate |= frame.deallocates;
            }
            for argument in &block.arguments {
                summarize_expr(argument, effects, calls, staging);
            }
        }
        E::Binary(_, left, right)
        | E::ArithmeticFits(_, left, right)
        | E::IntBits(_, left, right)
        | E::Index(left, right)
        | E::Push(left, right)
        | E::TryPush(left, right)
        | E::PushWithinCapacity(left, right) => {
            effects.may_invalidate_heap |= matches!(expr.kind, E::PushWithinCapacity(..));
            if matches!(expr.kind, E::Push(..) | E::TryPush(..)) {
                effects.may_allocate = true;
                effects.may_resize = true;
                effects.may_deallocate = true;
                effects.may_invalidate_heap = true;
            }
            summarize_expr(left, effects, calls, staging);
            summarize_expr(right, effects, calls, staging);
        }
        E::DataPush { array, item, .. } => {
            summarize_expr(array, effects, calls, staging);
            summarize_expr(item, effects, calls, staging);
        }
        E::Subslice { base, start, end } => {
            effects.may_read_pointee |= matches!(base.ty, Type::Ptr { .. } | Type::HeapArray(_));
            summarize_expr(base, effects, calls, staging);
            summarize_expr(start, effects, calls, staging);
            summarize_expr(end, effects, calls, staging);
        }
        E::Quantified {
            start,
            end,
            predicate,
            ..
        } => {
            summarize_expr(start, effects, calls, staging);
            summarize_expr(end, effects, calls, staging);
            summarize_expr(predicate, effects, calls, staging);
        }
        E::Ghost {
            bindings,
            condition,
        } => {
            for (_, value) in bindings {
                summarize_expr(value, effects, calls, staging);
            }
            summarize_expr(condition, effects, calls, staging);
        }
        E::Int(_)
        | E::Bool(_)
        | E::Char(_)
        | E::Text(_) | E::AssetBytes(_)
        | E::None
        | E::Unit
        | E::Local(_)
        | E::Static(_)
        | E::OldStatic(_)
        | E::Old { .. }
        | E::Error => {}
    }
}

impl Effects {
    pub(crate) fn include(&mut self, callee: Self) {
        self.may_read_pointee |= callee.may_read_pointee;
        self.may_write_pointee |= callee.may_write_pointee;
        self.may_allocate |= callee.may_allocate;
        self.may_resize |= callee.may_resize;
        self.may_deallocate |= callee.may_deallocate;
        self.may_invalidate_heap |= callee.may_invalidate_heap;
        self.may_return_pointer |= callee.may_return_pointer;
    }
}

#[cfg(test)]
mod runtime_child_walk_tests {
    use super::*;
    #[test]
    fn immutable_and_mutable_runtime_children_have_identical_order_and_proof_exclusions() {
        fn node(kind: ExprKind) -> Expr {
            Expr {
                kind,
                ty: Type::USIZE,
                span: Span::default(),
            }
        }
        fn local(id: usize) -> Expr {
            node(ExprKind::Local(id))
        }
        fn read(e: &Expr, seen: &mut Vec<usize>) {
            if let ExprKind::Local(i) = e.kind {
                seen.push(i);
            }
            runtime_children(e, |child| {
                read(child, seen);
                Ok::<(), ()>(())
            })
            .unwrap();
        }
        fn write(e: &mut Expr, seen: &mut Vec<usize>) {
            if let ExprKind::Local(i) = e.kind {
                seen.push(i);
            }
            runtime_children_mut(e, |child| {
                write(child, seen);
                Ok::<(), ()>(())
            })
            .unwrap();
        }
        let root = node(ExprKind::Array(vec![
            local(1),
            node(ExprKind::Binary(
                crate::syntax::BinOp::Add,
                Box::new(local(2)),
                Box::new(local(3)),
            )),
            node(ExprKind::Quantified {
                binder: 4,
                start: Box::new(local(5)),
                end: Box::new(local(6)),
                predicate: Box::new(local(7)),
            }),
            node(ExprKind::Comptime(Box::new(local(8)))),
            node(ExprKind::Some(Box::new(local(9)))),
            node(ExprKind::Ghost {
                bindings: vec![(10, local(11))],
                condition: Box::new(local(12)),
            }),
            node(ExprKind::Subslice {
                base: Box::new(local(13)),
                start: Box::new(local(14)),
                end: Box::new(local(15)),
            }),
        ]));
        let mut a = Vec::new();
        let mut b = Vec::new();
        read(&root, &mut a);
        write(&mut root.clone(), &mut b);
        assert_eq!(a, vec![1, 2, 3, 9, 13, 14, 15]);
        assert_eq!(a, b);
    }
}

