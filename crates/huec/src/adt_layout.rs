use std::{
    borrow::Borrow,
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

use serde::Serialize;

use crate::{
    generics,
    ir::{Function, Record, Type},
    layout,
    resolve::Project,
    sema,
    syntax::EnumVariant,
};

#[derive(Debug, Serialize)]
pub struct EnumLayout {
    pub name: String,
    pub stride: Option<u64>,
    pub align: Option<u64>,
    pub tag_bytes: Option<u64>,
    pub variants: Vec<VariantLayout>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advisory: Option<StrideAdvisory>,
}

#[derive(Debug, Serialize)]
pub struct VariantLayout {
    pub name: String,
    pub tag: usize,
    pub payload_size: Option<u64>,
    pub payload_align: Option<u64>,
    /// Stride of a tag followed by just this variant's naturally aligned payload.
    pub standalone_stride: Option<u64>,
    pub wasted_bytes: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct StrideAdvisory {
    pub variants: Vec<String>,
    pub maximum_wasted_bytes: u64,
    pub help: &'static str,
}

/// Describe declared concrete enums and concrete instantiations in typed functions.
/// Unknown sizes are emitted as null. Generic templates have no storage stride.
pub fn enum_layouts(project: &Project, functions: &[impl Borrow<Function>]) -> Vec<EnumLayout> {
    let declarations = sema::record_types(project, &mut Vec::new());
    let mut known = BTreeMap::new();
    let mut unavailable = BTreeMap::new();
    for (&id, variants) in &project.enums {
        if let Type::Record(record) = &declarations[id] {
            known.insert(
                record.name.as_str(),
                (&declarations[id], variants.as_slice()),
            );
        } else if project.records[id].declaration.generics.is_empty() {
            let entry = &project.records[id];
            let name = format!(
                "{}::{}",
                project.qualified_module(entry.module),
                entry.declaration.name
            );
            unavailable.insert(name, variants.as_slice());
        }
    }
    let mut layouts = Layouts {
        known,
        inspected: HashSet::new(),
        reports: BTreeMap::new(),
    };
    for ty in &declarations {
        layouts.visit(ty);
    }
    for function in functions {
        let function = function.borrow();
        layouts.visit(&function.signature.ret);
        for local in function.signature.params.iter().chain(&function.locals) {
            layouts.visit(&local.ty);
        }
    }
    for (name, variants) in unavailable {
        layouts
            .reports
            .insert(name.clone(), report(name, variants, None));
    }
    layouts.reports.into_values().collect()
}

struct Layouts<'a> {
    known: BTreeMap<&'a str, (&'a Type, &'a [EnumVariant])>,
    inspected: HashSet<Arc<Record>>,
    reports: BTreeMap<String, EnumLayout>,
}

impl Layouts<'_> {
    fn visit(&mut self, ty: &Type) {
        if let Type::Record(record) = ty {
            if !self.inspected.insert(record.clone()) {
                return;
            }
            if record.enum_payloads.is_some() && record.enum_args.iter().all(concrete) {
                if let Some(&(_, variants)) = self.known.get(record.name.as_str()) {
                    let name = ty.to_string();
                    self.reports
                        .entry(name.clone())
                        .or_insert_with(|| report(name, variants, Some(record)));
                }
            } else if let Some((parent, _)) = &record.enum_variant
                && !record.enum_args.is_empty()
                && record.enum_args.iter().all(concrete)
                && let Some(&(parent, _)) = self.known.get(parent.as_str())
                && let Some(ty) =
                    generics::substitute(parent, &|index| record.enum_args.get(index).cloned())
            {
                self.visit(&ty);
            }
        }
        children(ty, &mut |inner| self.visit(inner));
    }
}

fn concrete(ty: &Type) -> bool {
    let mut concrete_type = !matches!(ty, Type::TypeParam(_) | Type::Error);
    children(ty, &mut |inner| concrete_type &= concrete(inner));
    concrete_type
}

fn children(ty: &Type, visit: &mut impl FnMut(&Type)) {
    match ty {
        Type::Record(record) => {
            record.enum_args.iter().for_each(&mut *visit);
            for field in &record.fields {
                visit(&field.ty);
            }
        }
        Type::Function { params, ret, .. } => {
            params.iter().for_each(&mut *visit);
            visit(ret);
        }
        Type::TraitRef(interface) | Type::TraitOwner(interface) | Type::TraitInline(interface) => {
            for method in &interface.methods {
                method.params.iter().for_each(&mut *visit);
                visit(&method.ret);
            }
        }
        Type::Inline(inner, _)
        | Type::SlotMap(inner, _)
        | Type::Shared(inner, _)
        | Type::Watch(inner, _)
        | Type::HeapArray(inner)
        | Type::DataArray(inner, _)
        | Type::Slice(inner)
        | Type::Owner(inner)
        | Type::Ptr { inner, .. }
        | Type::RawPtr { inner, .. }
        | Type::Option(inner) => visit(inner),
        _ => {}
    }
}

fn report(name: String, variants: &[EnumVariant], record: Option<&Record>) -> EnumLayout {
    let native = record.and_then(Record::native_layout);
    let stride = native.map(|layout| layout.size);
    let tag = record.and_then(|record| record.fields.first());
    let variants: Vec<_> = variants
        .iter()
        .enumerate()
        .map(|(index, variant)| {
            let fields = record.and_then(|record| {
                let tag = tag?;
                let slot = *record.enum_payloads.as_ref()?.get(index)?;
                let payload = match slot {
                    Some(field) => Some(record.fields.get(field)?),
                    None => None,
                };
                Some((tag, payload))
            });
            let payload = fields.and_then(|(_, payload)| match payload {
                Some(field) => layout::value(&field.ty),
                None => Some(layout::Layout { size: 0, align: 1 }),
            });
            let standalone_stride = fields
                .and_then(|(tag, payload)| match payload {
                    Some(payload) => layout::sum(&[tag.clone(), payload.clone()]),
                    None => layout::sum(std::slice::from_ref(tag)),
                })
                .map(|layout| layout.size);
            VariantLayout {
                name: variant.name.clone(),
                tag: index,
                payload_size: payload.map(|layout| layout.size),
                payload_align: payload.map(|layout| layout.align),
                standalone_stride,
                wasted_bytes: stride
                    .zip(standalone_stride)
                    .and_then(|(stride, compact)| stride.checked_sub(compact)),
            }
        })
        .collect();
    let advisory = stride.and_then(|stride| {
        let mut names = Vec::new();
        let mut maximum_wasted_bytes = 0;
        for variant in &variants {
            if let Some(wasted) = variant.wasted_bytes
                && wasted >= 32
                && wasted >= stride.div_ceil(2)
            {
                names.push(variant.name.clone());
                maximum_wasted_bytes = maximum_wasted_bytes.max(wasted);
            }
        }
        (!names.is_empty()).then_some(StrideAdvisory {
            variants: names,
            maximum_wasted_bytes,
            help: "Keep large payloads in separate storage and carry an arena index in the enum.",
        })
    });
    EnumLayout {
        name,
        stride,
        align: native.map(|layout| layout.align),
        tag_bytes: tag
            .and_then(|tag| layout::value(&tag.ty))
            .map(|layout| layout.size),
        variants,
        advisory,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Session, Settings};
    use std::{env, fs, time::UNIX_EPOCH};

    #[test]
    fn reports_stride_inflation_and_layout_of_a_generic_variant_parent() {
        let nonce = UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = env::temp_dir().join(format!("hue-layout-{}-{nonce}.hue", std::process::id()));
        fs::write(
            &path,
            r#"
            enum Command { Nop, Upload([u8; 128]) }
            enum Event<T> { Empty, Present(T) }
            fn read(value: Event::Present<u32>) -> u32 { value.0 }
            "#,
        )
        .unwrap();
        let checked = Session::default().check(&path, Settings::default());
        fs::remove_file(path).unwrap();
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);

        let reports = enum_layouts(&checked.project, &checked.functions);
        let [command, event] = reports.as_slice() else {
            panic!("expected two concrete layouts: {reports:#?}");
        };
        assert!(command.name.ends_with("::Command"));
        assert_eq!(
            (command.stride, command.align, command.tag_bytes),
            (Some(129), Some(1), Some(1))
        );
        assert_eq!(command.variants[0].wasted_bytes, Some(128));
        let advisory = command.advisory.as_ref().unwrap();
        assert_eq!(advisory.variants, ["Nop"]);
        assert_eq!(advisory.maximum_wasted_bytes, 128);

        assert!(event.name.ends_with("::Event<u32>"));
        assert_eq!((event.stride, event.align), (Some(8), Some(4)));
        assert_eq!(event.variants[1].payload_size, Some(4));
        assert!(event.advisory.is_none());
    }
}
