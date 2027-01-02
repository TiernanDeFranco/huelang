use super::*;
use crate::syntax::Visibility;

pub(super) fn structural_equality(ty: &Type) -> bool {
    match ty {
        Type::Unit | Type::Bool | Type::Char | Type::Int(_) | Type::CFloat(_) => true,
        Type::Record(record) => record
            .fields
            .iter()
            .all(|field| structural_equality(&field.ty)),
        _ => false,
    }
}

pub(super) fn uninhabited_product(ty: &Type) -> bool {
    match ty {
        Type::Record(record) => match &record.enum_payloads {
            Some(variants) => variants.is_empty(),
            None => record
                .fields
                .iter()
                .any(|field| uninhabited_product(&field.ty)),
        },
        Type::Inline(element, length) => *length != 0 && uninhabited_product(element),
        _ => false,
    }
}

pub(super) fn tuple_type(types: Vec<Type>, span: Span, errors: &mut Vec<Diagnostic>) -> Type {
    if types.is_empty() {
        return Type::Unit;
    }
    if types.contains(&Type::Error) {
        return Type::Error;
    }
    let cost = types.iter().map(record_cost).sum();
    if cost > 256 || !types.iter().all(enum_copy_payload) {
        errors.push(Diagnostic::error(
            "HUE-T016",
            "tuple values need self-contained Copy fields within the layout budget",
            span,
        ));
        return Type::Error;
    }
    let fields: Vec<_> = types
        .into_iter()
        .enumerate()
        .map(|(index, ty)| ir::RecordField {
            forward: false,
            name: index.to_string(),
            ty,
            visibility: Visibility::Export,
        })
        .collect();
    Type::Record(Arc::new(ir::Record::new(ir::RecordDefinition {
        module: usize::MAX,
        name: "<tuple>".into(),
        invariants: Vec::new(),
        prefix: None,
        private_layout: crate::layout::record(&fields, 1),
        c_layout: None,
        fields,
        unit_enum: false,
        enum_payloads: None,
        enum_variant: None,
        type_args: Vec::new(),
        tuple: true,
        scheduled_task: false,
        minimum_align: None,
        cost,
    })))
}

pub(super) fn tag_type(record: &ir::Record) -> Type {
    record.fields[0].ty.clone()
}

fn tag_access(value: Expr, span: Span) -> Expr {
    let Type::Record(record) = &value.ty else {
        unreachable!("tag selects from a nominal enum")
    };
    let ty = tag_type(record);
    ex(K::Field(Box::new(value), 0), ty, span)
}

pub(super) fn tag_test(value: Expr, tag: usize, span: Span) -> Expr {
    let read = tag_access(value, span);
    let literal = ex(K::Int(tag as u128), read.ty.clone(), span);
    ex(
        K::Binary(BinOp::Eq, Box::new(read), Box::new(literal)),
        Type::Bool,
        span,
    )
}

impl Lower<'_> {
    pub(super) fn explicit_variant(
        &mut self,
        path: &ast::TraitMethodPath,
        span: Span,
    ) -> Option<(Vec<String>, usize, usize, Type)> {
        if path.target.is_some() || !path.method_types.is_empty() {
            return None;
        }
        let module = self.proof_scope_module();
        let parent = self.project.lookup_record(module, &path.trait_path).ok()?;
        if !self.project.enums.contains_key(&parent) {
            return None;
        }
        let mut variant = path.trait_path.clone();
        variant.push(path.method.clone());
        let Some((_, tag)) = self.project.lookup_variant(module, &variant) else {
            self.error(
                "HUE-T016",
                self.project
                    .path_denial(module, &variant)
                    .unwrap_or_else(|| format!("unknown enum variant '{}'", variant.join("::"))),
                span,
            );
            return Some((variant, parent, 0, Type::Error));
        };
        let ty = self.type_in_body(
            &ast::Type {
                kind: ast::TypeKind::Generic(path.trait_path.clone(), path.arguments.clone()),
                span,
            },
            module,
        );
        Some((variant, parent, tag, ty))
    }

    pub(super) fn variant_parent(&self, ty: &Type) -> Option<Type> {
        let Type::Record(record) = ty else {
            return None;
        };
        let name=if let Some((name,_))=&record.enum_variant{name}else if record.enum_subset().is_some(){&record.name}else{return None};
        let parent = self.project.enums.keys().copied().find(|id| {
            matches!(&self.record_types[*id], Type::Record(candidate)
                if candidate.name == *name && candidate.module == record.module)
        })?;
        Some(self.nominal_type(parent, &record.type_args))
    }

    pub(super) fn tuple_value(
        &mut self,
        items: &[ast::Expr],
        expected: Option<&Type>,
        span: Span,
    ) -> Expr {
        let context = match expected {
            Some(Type::Record(record)) if record.tuple && record.fields.len() == items.len() => {
                Some(record)
            }
            _ => None,
        };
        let values: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                (
                    index,
                    self.expression(item, context.map(|record| &record.fields[index].ty)),
                )
            })
            .collect();
        let ty = tuple_type(
            values.iter().map(|(_, value)| value.ty.clone()).collect(),
            span,
            self.errors,
        );
        if ty == Type::Error {
            return error_expr(span);
        }
        ex(K::Record(values), ty, span)
    }

    pub(super) fn let_product(&mut self, pattern: &ast::ProductPattern, value: Expr, span: Span) {
        use ast::{PayloadPattern as P, ProductPattern as Pattern};
        if value.ty == Type::Error {
            return;
        }
        if value.ty == Type::Unit && matches!(pattern, Pattern::Tuple(fields) if fields.is_empty())
        {
            self.emit(I::Eval(value), span);
            return;
        }
        let Type::Record(record) = &value.ty else {
            self.error(
                "HUE-T017",
                "destructuring requires a tuple or record value",
                span,
            );
            return;
        };
        // Use ordinary whole-product consumption for the sole owning field,
        // after projecting every Copy sibling. Multiple independent owning
        // fields still require an atomic split/partial-move implementation.
        let owner_count=record.fields.iter().filter(|f| f.ty.needs_drop()).count();
        let single_owner=owner_count==1 && record.fields.iter().all(|f| f.ty.is_copy()||f.ty.needs_drop())
            && record.invariants.is_empty() && record.prefix.is_none() && !record.scheduled_task;
        if record.enum_payloads.is_some() || !(value.ty.is_copy()||single_owner) {
            self.error("HUE-T017", "let destructuring requires an irrefutable Copy product or a plain product with one owning field; match an enum to select its variant", span);
            return;
        }
        let module = self.proof_scope_module();
        let mut resolved: Vec<_> = match pattern {
            Pattern::Tuple(fields) if record.tuple && fields.len() == record.fields.len() => {
                fields.iter().enumerate().collect()
            }
            Pattern::Record(path, fields) if !record.tuple => {
                let Ok(id) = self.project.lookup_record(module, path) else {
                    self.error(
                        "HUE-T017",
                        "record pattern must name a visible record",
                        span,
                    );
                    return;
                };
                let named = self.record_types[id].clone();
                self.type_refs
                    .insert(path.clone(), TypeDependency::Record(named.clone()));
                if !matches!(named, Type::Record(ref named) if named.name == record.name)
                    || fields.len() != record.fields.len()
                {
                    self.error(
                        "HUE-T017",
                        "record pattern must name the value's type and list each field",
                        span,
                    );
                    return;
                }
                let mut resolved = Vec::with_capacity(fields.len());
                let mut used = BTreeSet::new();
                for field in fields {
                    let Some(index) = record
                        .fields
                        .iter()
                        .position(|decl| decl.name == field.name)
                    else {
                        self.error(
                            "HUE-T017",
                            format!("unknown destructuring field '{}'", field.name),
                            field.span,
                        );
                        return;
                    };
                    if !used.insert(index) {
                        self.error(
                            "HUE-T017",
                            format!("field '{}' is matched twice", field.name),
                            field.span,
                        );
                        return;
                    }
                    resolved.push((index, &field.pattern));
                }
                resolved
            }
            _ => {
                self.error(
                    "HUE-T017",
                    format!(
                        "pattern does not cover the {} fields of {}",
                        record.fields.len(),
                        value.ty
                    ),
                    span,
                );
                return;
            }
        };
        let record = record.clone();
        let mut names = BTreeSet::new();
        for (index, pattern) in &resolved {
            if !self.variant_field_visible(module, &record, &record.fields[*index], span) {
                return;
            }
            if let P::Bind(name) = pattern
                && !names.insert(name)
            {
                self.error(
                    "HUE-T017",
                    format!("pattern binds '{name}' more than once"),
                    span,
                );
                return;
            }
        }
        let input = self.reserve("<destructure input>", value.ty.clone(), false, span, true);
        self.emit(I::Live(input, Some(value)), span);
        if single_owner {
            // Field expressions are side-effect-free projections of the
            // already evaluated input. Read Copy values before the one move,
            // independent of pattern field order.
            resolved.sort_by_key(|(index,_)| record.fields[*index].ty.needs_drop());
        }
        for (index, pattern) in resolved {
            let ty = record.fields[index].ty.clone();
            if let P::Bind(name) = pattern {
                let value = ex(K::Field(Box::new(self.local(input, span)), index),ty.clone(),span);
                self.bind(name, ty, false, Some(value), span);
            } else if single_owner && ty.needs_drop() {
                // A discarded owner is consumed and destroyed at the
                // destructuring point, not leaked or consumed a second time.
                let value=ex(K::Field(Box::new(self.local(input,span)),index),ty,span);
                self.emit(I::Eval(value),span);
            }
        }
    }

    pub(super) fn remember_variant(&mut self, path: &[String], parent: usize, tag: usize) {
        self.variants.insert(
            (self.proof_scope_module(), path.to_vec()),
            (parent, tag, self.record_types[parent].clone()),
        );
    }

    pub(super) fn enum_unit(
        &mut self,
        path: &[String],
        parent: usize,
        tag: usize,
        expected: Option<&Type>,
        span: Span,
    ) -> Expr {
        self.remember_variant(path, parent, tag);
        let variant = &self.project.enums[&parent][tag];
        if variant.form != ast::VariantForm::Unit {
            self.error(
                "HUE-T016",
                format!(
                    "variant '{}' requires a payload constructor",
                    path.join("::")
                ),
                span,
            );
            return error_expr(span);
        }
        let Some(args) = self.enum_arguments(parent, tag, expected, &[], span) else {
            return error_expr(span);
        };
        self.enum_pack(parent, tag, &args, None, span)
    }

    pub(super) fn enum_tuple(
        &mut self,
        path: &[String],
        parent: usize,
        tag: usize,
        args: &[ast::Expr],
        expected: Option<&Type>,
        span: Span,
    ) -> Expr {
        self.remember_variant(path, parent, tag);
        let declaration = &self.project.enums[&parent][tag];
        if declaration.form != ast::VariantForm::Tuple
            && !(declaration.form == ast::VariantForm::Named && declaration.fields.is_empty())
        {
            self.error(
                "HUE-T016",
                "this variant doesn't use a tuple constructor",
                span,
            );
            return error_expr(span);
        }
        if args.len() != declaration.fields.len() {
            self.error(
                "HUE-T008",
                format!(
                    "variant '{}' takes {} value(s), found {}",
                    path.join("::"),
                    declaration.fields.len(),
                    args.len()
                ),
                span,
            );
            return error_expr(span);
        }
        let hints = args.iter().enumerate().collect::<Vec<_>>();
        let Some(types) = self.enum_arguments(parent, tag, expected, &hints, span) else {
            return error_expr(span);
        };
        if args.is_empty() {
            return self.enum_pack(parent, tag, &types, None, span);
        }
        let ty = self.nominal_type(self.project.enum_records[&parent][tag], &types);
        let Type::Record(record) = &ty else {
            return error_expr(span);
        };
        let module = self.proof_scope_module();
        let mut fields = Vec::with_capacity(args.len());
        for (index, (argument, field)) in args.iter().zip(&record.fields).enumerate() {
            if !self.variant_field_visible(module, record, field, argument.span) {
                return error_expr(span);
            }
            fields.push((index, self.expression(argument, Some(&field.ty))));
        }
        self.enum_pack(
            parent,
            tag,
            &types,
            Some(ex(K::Record(fields), ty, span)),
            span,
        )
    }

    pub(super) fn enum_arguments(
        &mut self,
        parent: usize,
        tag: usize,
        expected: Option<&Type>,
        payload: &[(usize, &ast::Expr)],
        span: Span,
    ) -> Option<Vec<Type>> {
        let Type::Record(template) = &self.record_types[parent] else {
            return None;
        };
        if template.type_args.is_empty() {
            return Some(Vec::new());
        }
        if let Some(Type::Record(record)) = expected
            && (record.name == template.name
                || record
                    .enum_variant
                    .as_ref()
                    .is_some_and(|(name, _)| *name == template.name))
        {
            return Some(record.type_args.clone());
        }
        let Type::Record(variant) = &self.record_types[self.project.enum_records[&parent][tag]]
        else {
            return None;
        };
        let mut arguments = vec![None; template.type_args.len()];
        let inferred = payload.iter().all(|&(field, value)| {
            let Some(actual) = self.hint(value).or_else(|| match value.kind {
                E::Int(_) => Some(Type::I32),
                E::Float { .. } => Some(Type::CFloat(64)),
                E::Bool(_) => Some(Type::Bool),
                E::Char(_) => Some(Type::Char),
                E::Unit => Some(Type::Unit),
                _ => None,
            }) else {
                return true;
            };
            generics::infer_parameter(&variant.fields[field].ty, &actual, &mut arguments)
        });
        if inferred && let Some(types) = arguments.into_iter().collect() {
            return Some(types);
        }
        self.error(
            "HUE-T015",
            format!(
                "cannot infer every argument of {} from this payload; add a concrete enum or variant type annotation",
                template.name
            ),
            span,
        );
        None
    }

    pub(super) fn nominal_type(&self, id: usize, args: &[Type]) -> Type {
        let template = &self.record_types[id];
        if args.is_empty() {
            return template.clone();
        }
        generics::substitute(template, &|index| args.get(index).cloned())
            .expect("checked type arguments")
    }

    pub(super) fn enum_pack(
        &mut self,
        parent: usize,
        tag: usize,
        args: &[Type],
        payload: Option<Expr>,
        span: Span,
    ) -> Expr {
        let ty = self.nominal_type(parent, args);
        let Type::Record(record) = &ty else {
            return error_expr(span);
        };
        let fields = record.enum_payloads.as_ref().expect("enum metadata");
        let mut values = vec![(0, ex(K::Int(tag as u128), tag_type(record), span))];
        if let Some(field) = fields[tag] {
            values.push((field, payload.expect("data constructor supplied payload")));
        }
        ex(K::Record(values), ty, span)
    }

    pub(super) fn is_variant(&mut self, value: &ast::Expr, path: &[String], span: Span) -> Expr {
        let module = self.proof_scope_module();
        let Some((parent, tag)) = self.project.lookup_variant(module, path) else {
            self.error(
                "HUE-T016",
                self.project.path_denial(module, path).unwrap_or_else(|| {
                    format!("'{}' does not name a visible enum variant", path.join("::"))
                }),
                span,
            );
            return error_expr(span);
        };
        self.remember_variant(path, parent, tag);
        let value = self.expression(value, None);
        if value.ty == Type::Error {
            return value;
        }
        let args = match &value.ty {
            Type::Record(record) => record.type_args.clone(),
            _ => Vec::new(),
        };
        let Type::Record(template) = &self.record_types[parent] else {
            return error_expr(span);
        };
        if args.len() != template.type_args.len() {
            self.error(
                "HUE-T016",
                "variant test must name a variant of the operand enum",
                span,
            );
            return error_expr(span);
        }
        let expected = self.nominal_type(parent, &args);
        if let (Type::Record(actual),Type::Record(parent))=(&value.ty,&expected)
            && actual.enum_subset().is_some()&&actual.same_enum_representation(parent){
            if !actual.allows_enum_tag(tag){
                self.error("HUE-T016","Variant test names an excluded enum subset member",span);return error_expr(span);
            }
            return tag_test(value,tag,span);
        }
        let value = self.coerce(value, &expected);
        if value.ty == Type::Error {
            return value;
        }
        tag_test(value, tag, span)
    }

    pub(super) fn coerce_enum(&mut self, value: &Expr, expected: &Type) -> Option<Expr> {
        // A shared parent reference narrows to the address of the selected
        // union payload, not a temporary copy. The verifier establishes and
        // retains the tag guard for the resulting storage projection.
        if let (Type::Ptr { mutable: false, inner }, Type::Ptr { mutable: false, inner: target }) = (&value.ty, expected)
            && let (Type::Record(actual), Type::Record(variant)) = (inner.as_ref(), target.as_ref())
            && inner.needs_drop()
            && let Some((name, tag)) = &variant.enum_variant
            && actual.name == *name && actual.module == variant.module && actual.type_args == variant.type_args
            && let Some(field) = actual.enum_payloads.as_ref()?.get(*tag).copied().flatten()
        {
            let span = value.span;
            let base = ex(K::Deref(Box::new(value.clone())), inner.as_ref().clone(), span);
            let place = ex(K::Field(Box::new(base), field), target.as_ref().clone(), span);
            return Some(ex(K::Borrow { mutable: false, raw: false, place: Box::new(place) }, expected.clone(), span));
        }
        let (Type::Record(actual), Type::Record(target)) = (&value.ty, expected) else {
            return None;
        };
        let span = value.span;
        if (actual.enum_subset().is_some()||target.enum_subset().is_some())&&actual.same_enum_representation(target){
            return Some(ex(K::EnumRetype(Box::new(value.clone())),expected.clone(),span));
        }
        if let Some((name, tag)) = &actual.enum_variant
            && target.name == *name
            && target.module == actual.module
            && actual.type_args == target.type_args
            && let Some(payloads) = &target.enum_payloads
        {
            if !target.allows_enum_tag(*tag){
                self.error("HUE-T016","Variant is excluded by the destination enum subset",span);
                return Some(error_expr(span));
            }
            let slots = if let Some(field) = payloads[*tag] {
                vec![
                    (0, ex(K::Int(*tag as u128), tag_type(target), span)),
                    (field, value.clone()),
                ]
            } else {
                vec![(0, tag_access(value.clone(), span))]
            };
            return Some(ex(K::Record(slots), expected.clone(), span));
        }
        if let Some((name, tag)) = &target.enum_variant
            && actual.name == *name
            && actual.module == target.module
            && actual.type_args == target.type_args
            && let Some(payloads) = &actual.enum_payloads
        {
            if !actual.allows_enum_tag(*tag){
                self.error("HUE-T016","Variant is excluded by the source enum subset",span);
                return Some(error_expr(span));
            }
            return Some(if let Some(field) = payloads[*tag] {
                ex(
                    K::Field(Box::new(value.clone()), field),
                    expected.clone(),
                    span,
                )
            } else {
                ex(
                    K::Record(vec![(0, tag_access(value.clone(), span))]),
                    expected.clone(),
                    span,
                )
            });
        }
        None
    }

    fn variant_field_visible(
        &mut self,
        module: usize,
        record: &ir::Record,
        field: &ir::RecordField,
        span: Span,
    ) -> bool {
        if !field.visibility.is_exported() {
            self.restricted_fields
                .insert((module, record.module, field.visibility, true));
        }
        if !self
            .project
            .visible(module, record.module, field.visibility)
        {
            self.error(
                "HUE-T016",
                format!("field '{}' {}", field.name, field.visibility.denial()),
                span,
            );
            return false;
        }
        true
    }

    pub(super) fn enum_match(
        &mut self,
        subject: &ast::Expr,
        value: Expr,
        arms: &[ast::MatchArm],
        expected: Option<&Type>,
        span: Span,
        discard: bool,
    ) -> Expr {
        let ty = value.ty.clone();
        let Type::Record(record) = &ty else {
            unreachable!()
        };
        let name = record
            .enum_variant
            .as_ref()
            .map_or(record.name.as_str(), |(name, _)| name);
        let Some((&parent, variants)) = self.project.enums.iter().find(|(id, _)| {
            matches!(&self.record_types[**id], Type::Record(candidate) if candidate.name == name&&candidate.module==record.module)
        }) else {
            return error_expr(span);
        };
        let module = self.proof_scope_module();
        let type_args = record.type_args.clone();
        let refined = record.enum_variant.as_ref().map(|(_, tag)| *tag);
        let mut slots = vec![None; variants.len()];
        let mut tests = Vec::new();
        let mut fallback = None;
        let mut bindings = Vec::with_capacity(arms.len());
        for (index, arm) in arms.iter().enumerate() {
            match &arm.pattern {
                ast::MatchPattern::Variant { path, payload } => {
                    let Some((owner, tag)) = self.project.lookup_variant(module, path) else {
                        self.error(
                            "HUE-T017",
                            self.project.path_denial(module, path).unwrap_or_else(|| {
                                format!(
                                    "'{}' does not name a visible enum variant",
                                    path.join("::")
                                )
                            }),
                            arm.span,
                        );
                        return error_expr(span);
                    };
                    if owner != parent || refined.is_some_and(|only| tag != only) || !record.allows_enum_tag(tag) {
                        self.error(
                            "HUE-T017",
                            "variant pattern does not belong to the subject type",
                            arm.span,
                        );
                        return error_expr(span);
                    }
                    self.remember_variant(path, parent, tag);
                    if slots[tag].replace(index).is_some() {
                        self.error(
                            "HUE-T017",
                            "variant is already covered by a preceding arm",
                            arm.span,
                        );
                        return error_expr(span);
                    }
                    let record_id = self.project.enum_records[&parent][tag];
                    let Some(bind) =
                        self.enum_bindings(&variants[tag], payload, record_id, arm.span)
                    else {
                        return error_expr(span);
                    };
                    tests.push((index, tag));
                    bindings.push(Some((tag, bind)));
                }
                ast::MatchPattern::Wildcard => {
                    let mut useful = false;
                    for (tag, slot) in slots.iter_mut().enumerate() {
                        if refined.is_none_or(|only| only == tag) && record.allows_enum_tag(tag) && slot.is_none() {
                            *slot = Some(index);
                            useful = true;
                        }
                    }
                    if !useful {
                        self.error(
                            "HUE-T017",
                            "pattern is already covered by a preceding arm",
                            arm.span,
                        );
                        return error_expr(span);
                    }
                    fallback = Some(index);
                    bindings.push(None);
                }
                _ => {
                    self.error(
                        "HUE-T017",
                        "expected a qualified enum variant or '_' pattern",
                        arm.span,
                    );
                    return error_expr(span);
                }
            }
        }
        let missing: Vec<_> = slots
            .iter()
            .enumerate()
            .filter(|(tag, slot)| refined.is_none_or(|only| only == *tag) && record.allows_enum_tag(*tag) && slot.is_none())
            .map(|(tag, _)| {
                let variant = &variants[tag];
                if self.project.visible(
                    module,
                    record.module,
                    variant.visibility.unwrap_or(Visibility::Export),
                ) {
                    variant.name.as_str()
                } else {
                    "_"
                }
            })
            .collect();
        if !missing.is_empty() {
            self.error(
                "HUE-T017",
                format!("match is not exhaustive; missing {}", missing.join(", ")),
                span,
            );
            return error_expr(span);
        }

        let subject_reaches = self.current.is_some();
        if variants.is_empty() {
            self.emit(I::Eval(value), subject.span);
            self.end(T::Unreachable);
            return ex(K::Unit, expected.cloned().unwrap_or(Type::Unit), span);
        }
        let output =
            (!discard).then(|| self.reserve("<match result>", Type::Error, false, span, true));
        self.enter();
        let input = self.reserve("<enum match subject>", ty, false, subject.span, true);
        self.emit(I::Live(input, Some(value)), subject.span);
        let join = self.block();
        let arm_blocks: Vec<_> = arms.iter().map(|_| self.block()).collect();
        if let Some(tag) = refined {
            self.end(T::Goto(
                arm_blocks[slots[tag].expect("covered refined variant")],
            ));
        } else {
            // Partition by tag, testing in discriminant order to preserve exact
            // remaining intervals even on the default edge.
            tests.sort_unstable_by_key(|&(_, tag)| tag);
            for (index, tag) in tests {
                let condition = tag_test(self.local(input, subject.span), tag, subject.span);
                let no = self.block();
                self.end(T::Branch {
                    condition,
                    yes: arm_blocks[index],
                    no,
                });
                self.current = Some(no);
            }
            self.end(fallback.map_or(T::Unreachable, |index| T::Goto(arm_blocks[index])));
        }

        let mut result_type = expected.cloned();
        let mut reaches = false;
        for ((arm, block), bind) in arms.iter().zip(arm_blocks).zip(bindings) {
            self.current = Some(block);
            self.enter();
            if let Some((tag, fields)) = bind
                && !fields.is_empty()
            {
                let target = self.nominal_type(self.project.enum_records[&parent][tag], &type_args);
                let subject = self.local(input, arm.span);
                let projected = self.coerce(subject, &target);
                let payload =
                    self.reserve("<variant payload>", target.clone(), false, arm.span, true);
                self.emit(I::Live(payload, Some(projected)), arm.span);
                let Type::Record(record) = target else {
                    unreachable!()
                };
                for (field, name) in fields {
                    let ty = record.fields[field].ty.clone();
                    let value = ex(
                        K::Field(Box::new(self.local(payload, arm.span)), field),
                        ty.clone(),
                        arm.span,
                    );
                    self.bind(&name, ty, false, Some(value), arm.span);
                }
            }
            if let Some(output) = output {
                let value = self.value(&arm.value, result_type.as_ref());
                if self.current.is_some() {
                    result_type.get_or_insert_with(|| value.ty.clone());
                    self.emit(I::Live(output, Some(value)), arm.value.span);
                }
            } else {
                self.effect(&arm.value);
            }
            self.leave(arm.value.span);
            reaches |= self.current.is_some();
            self.end(T::Goto(join));
        }
        self.current = (subject_reaches && reaches).then_some(join);
        self.leave(span);
        if let Some(output) = output {
            self.locals[output].ty = result_type.unwrap_or(Type::Error);
            self.local(output, span)
        } else {
            ex(K::Unit, Type::Unit, span)
        }
    }

    fn enum_bindings(
        &mut self,
        variant: &ast::EnumVariant,
        payload: &ast::VariantPattern,
        record_id: usize,
        span: Span,
    ) -> Option<Vec<(usize, String)>> {
        use ast::{PayloadPattern as P, VariantForm as F, VariantPattern as V};
        let Type::Record(record) = self.record_types[record_id].clone() else {
            return None;
        };
        let mut resolved = Vec::new();
        match (variant.form, payload) {
            (F::Unit, V::Unit) => {}
            (F::Tuple, V::Tuple(patterns)) if patterns.len() == variant.fields.len() => {
                resolved.extend(patterns.iter().enumerate());
            }
            (F::Named, V::Named(patterns)) if patterns.len() == variant.fields.len() => {
                let mut used = BTreeSet::new();
                for field in patterns {
                    let Some(index) = variant
                        .fields
                        .iter()
                        .position(|decl| decl.name == field.name)
                    else {
                        self.error(
                            "HUE-T017",
                            format!("variant '{}' has no field '{}'", variant.name, field.name),
                            field.span,
                        );
                        return None;
                    };
                    if !used.insert(index) {
                        self.error(
                            "HUE-T017",
                            format!("field '{}' is matched twice", field.name),
                            field.span,
                        );
                        return None;
                    }
                    resolved.push((index, &field.pattern));
                }
            }
            _ => {
                self.error(
                    "HUE-T017",
                    format!(
                        "pattern must match the form and {} payload field(s) of '{}'",
                        variant.fields.len(),
                        variant.name
                    ),
                    span,
                );
                return None;
            }
        }
        let module = self.proof_scope_module();
        let mut names = BTreeSet::new();
        let mut slots = Vec::new();
        for (index, pattern) in resolved {
            let field = &record.fields[index];
            if !self.variant_field_visible(module, &record, field, span) {
                return None;
            }
            if let P::Bind(name) = pattern {
                if !names.insert(name.clone()) {
                    self.error(
                        "HUE-T017",
                        format!("pattern binds '{name}' more than once"),
                        span,
                    );
                    return None;
                }
                slots.push((index, name.clone()));
            }
        }
        Some(slots)
    }
}
