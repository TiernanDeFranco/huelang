use crate::ir::{Expr, ExprKind as E, Signature, Type};

// This domain has one common memory shape: pure values with no provenance
// or destruction obligation. Each generic body is verified for that domain.
pub(crate) fn supported_argument(ty: &Type) -> bool {
    // A scheduled frame is affine even when every field is a plain scalar.
    // Preserve nominal Copy restrictions before checking the payload shape.
    ty.is_copy() && !ty.contains_enum_subset() && supported_payload(ty)
}

fn supported_payload(ty: &Type) -> bool {
    match ty {
        Type::Int(_)
        | Type::CFloat(_)
        | Type::Bool
        | Type::Char
        | Type::Unit
        | Type::TypeParam(_) => true,
        Type::Option(inner) | Type::Inline(inner, _) => supported_payload(inner),
        // Only numeric lanes are plain Copy payloads. In particular, SIMD
        // raw pointers must not escape the provenance-aware generic domain.
        Type::Simd(inner, _) | Type::SimdMask(inner, _) =>
            matches!(inner.as_ref(), Type::Int(_) | Type::CFloat(_)),
        Type::Record(record) => record
            .fields
            .iter()
            .all(|field| supported_payload(&field.ty)),
        _ => false,
    }
}

pub(crate) fn infer_parameter(pattern: &Type, actual: &Type, types: &mut [Option<Type>]) -> bool {
    match (pattern, actual) {
        (
            Type::Ptr { mutable, inner },
            Type::Ptr {
                mutable: writable,
                inner: backing,
            },
        ) if (!mutable || *writable) && matches!(inner.as_ref(), Type::Slice(_)) => {
            let Type::Slice(element) = inner.as_ref() else {
                unreachable!()
            };
            match backing.as_ref() {
                Type::Inline(actual, _) | Type::HeapArray(actual) | Type::Slice(actual) => {
                    infer_type(element, actual, types)
                }
                _ => false,
            }
        }
        (Type::Option(inner), other) if !matches!(other, Type::Option(_)) => {
            infer_type(inner, other, types)
        }
        _ => infer_type(pattern, actual, types),
    }
}

fn infer_type(pattern: &Type, actual: &Type, types: &mut [Option<Type>]) -> bool {
    match (pattern, actual) {
        (Type::TypeParam(index), actual) => match &mut types[*index] {
            Some(known) => known == actual,
            slot @ None if supported_argument(actual) => {
                *slot = Some(actual.clone());
                true
            }
            None => false,
        },
        (Type::Option(a), Type::Option(b))
        | (Type::Owner(a), Type::Owner(b))
        | (Type::Slice(a), Type::Slice(b))
        | (Type::HeapArray(a), Type::HeapArray(b)) => infer_type(a, b, types),
        (Type::Shared(a, am), Type::Shared(b, bm)) | (Type::Watch(a, am), Type::Watch(b, bm))
            if am == bm =>
        {
            infer_type(a, b, types)
        }
        (Type::Inline(a, al), Type::Inline(b, bl))
        | (Type::Simd(a, al), Type::Simd(b, bl))
        | (Type::SimdMask(a, al), Type::SimdMask(b, bl)) if al == bl => infer_type(a, b, types),
        (Type::Record(a), Type::Record(b))
            if a.module == b.module
                && a.name == b.name
                && a.enum_subset()==b.enum_subset()
                && !a.type_args.is_empty()
                && a.type_args.len() == b.type_args.len() =>
        {
            a.type_args
                .iter()
                .zip(&b.type_args)
                .all(|(expected, actual)| infer_type(expected, actual, types))
        }
        (Type::Record(a), Type::Record(b))
            if a.tuple && b.tuple && a.fields.len() == b.fields.len() =>
        {
            a.fields
                .iter()
                .zip(&b.fields)
                .all(|(expected, actual)| infer_type(&expected.ty, &actual.ty, types))
        }
        (
            Type::Ptr {
                mutable: am,
                inner: a,
            },
            Type::Ptr {
                mutable: bm,
                inner: b,
            },
        )
        | (
            Type::RawPtr {
                mutable: am,
                inner: a,
            },
            Type::RawPtr {
                mutable: bm,
                inner: b,
            },
        ) if am == bm => infer_type(a, b, types),
        _ => pattern == actual,
    }
}

pub(crate) fn substitute(ty: &Type, argument: &impl Fn(usize) -> Option<Type>) -> Option<Type> {
    let inner = |ty: &Type| substitute(ty, argument).map(Box::new);
    Some(match ty {
        Type::TypeParam(index) => argument(*index)?,
        Type::Record(record) if record.tuple || !record.type_args.is_empty() => {
            let args = record
                .type_args
                .iter()
                .map(|ty| substitute(ty, argument))
                .collect::<Option<Vec<_>>>()?;
            let fields = record
                .fields
                .iter()
                .map(|field| {
                    Some(crate::ir::RecordField {
                        ty: substitute(&field.ty, argument)?,
                        ..field.clone()
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            Type::Record(std::sync::Arc::new(record.instantiate_record(args, fields)))
        }
        Type::Inline(ty, size) => Type::Inline(inner(ty)?, *size),
        Type::Simd(ty,size) => Type::Simd(inner(ty)?,*size),
        Type::SimdMask(ty,size) => Type::SimdMask(inner(ty)?,*size),
        Type::SlotMap(ty, size) => Type::SlotMap(inner(ty)?, *size),
        Type::Shared(ty, mode) => Type::Shared(inner(ty)?, *mode),
        Type::Watch(ty, mode) => Type::Watch(inner(ty)?, *mode),
        Type::HeapArray(ty) => Type::HeapArray(inner(ty)?),
        Type::Slice(ty) => Type::Slice(inner(ty)?),
        Type::Owner(ty) => Type::Owner(inner(ty)?),
        Type::Option(ty) => Type::Option(inner(ty)?),
        Type::RawPtr { mutable, inner: ty } => Type::RawPtr {
            mutable: *mutable,
            inner: inner(ty)?,
        },
        Type::Ptr { mutable, inner: ty } => Type::Ptr {
            mutable: *mutable,
            inner: inner(ty)?,
        },
        Type::Function {
            params,
            ret,
            allocation,
        } => Type::Function {
            params: params
                .iter()
                .map(|ty| substitute(ty, argument))
                .collect::<Option<_>>()?,
            ret: inner(ret)?,
            allocation: *allocation,
        },
        ty => ty.clone(),
    })
}

pub(crate) fn instantiate(signature: &Signature, arguments: &[Type]) -> Signature {
    debug_assert_eq!(signature.type_params, arguments.len());
    let substitute_type = |ty: &Type| {
        substitute(ty, &|index| arguments.get(index).cloned()).expect("checked type arguments")
    };
    let mut signature = signature.clone();
    signature.ret = substitute_type(&signature.ret);
    for parameter in &mut signature.params {
        parameter.ty = substitute_type(&parameter.ty);
    }
    for condition in signature.requires.iter_mut().chain(&mut signature.ensures) {
        substitute_expression(condition, &substitute_type);
    }
    signature
}

fn substitute_expression(expr: &mut Expr, substitute: &impl Fn(&Type) -> Type) {
    expr.ty = substitute(&expr.ty);
    match &mut expr.kind {
        E::Some(inner)
        | E::Neg(inner)
        | E::IntCast(inner)
        | E::EnumRetype(inner)
        | E::Not(inner)
        | E::Inner(inner)
        | E::Len(inner)
        | E::Deref(inner)
        | E::Slice(inner)
        | E::StringFromBytes(inner)
        | E::Borrow { place: inner, .. }
        | E::Field(inner, _) => substitute_expression(inner, substitute),
        E::Binary(_, left, right)
        | E::IntBits(_, left, right)
        | E::ArithmeticFits(_, left, right)
        | E::Index(left, right) => {
            substitute_expression(left, substitute);
            substitute_expression(right, substitute);
        }
        E::Subslice { base, start, end } => {
            substitute_expression(base, substitute);
            substitute_expression(start, substitute);
            substitute_expression(end, substitute);
        }
        E::Quantified {
            start,
            end,
            predicate,
            ..
        } => {
            for expr in [start, end, predicate] {
                substitute_expression(expr, substitute);
            }
        }
        E::Ghost {
            bindings,
            condition,
        } => {
            for (_, initializer) in bindings {
                substitute_expression(initializer, substitute);
            }
            substitute_expression(condition, substitute);
        }
        E::Slots(_, args)
        | E::Simd(_, args)
        | E::HashMap(_, args)
        | E::MemoryPredicate(_, args) => {
            for arg in args {
                substitute_expression(arg, substitute);
            }
        }
        // Contract lowering permits these leaves. Calls and other effects do
        // not occur in stored predicates, even after requirement inference.
        E::Int(_) | E::Bool(_) | E::Char(_) | E::Local(_) | E::None | E::Unit | E::Error => {}
        E::Old { element, .. } => {
            if let Some(element) = element {
                substitute_expression(element, substitute);
            }
        }
        _ => unreachable!("unsupported expression in a lowered contract"),
    }
}
#[cfg(test)]
mod numeric_vector_generics {
    use super::*;
    #[test]
    fn only_numeric_vectors_enter_plain_copy_generic_domain() {
        let numeric=Type::Simd(Box::new(Type::I32),4);
        let mask=Type::SimdMask(Box::new(Type::I32),4);
        let pointer=Type::Simd(Box::new(Type::RawPtr{mutable:true,inner:Box::new(Type::I32)}),4);
        assert!(supported_argument(&numeric)&&supported_argument(&mask));
        assert!(!supported_argument(&pointer));
        assert!(!supported_argument(&Type::Inline(Box::new(pointer),2)));
    }
}
