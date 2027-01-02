use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crate::{
    diag::{Diagnostic, Related, Span},
    syntax::{
        AllocationEffect, BinOp, Block, Expr, ExprKind as E, Function, FunctionKind, ImplDecl,
        StmtKind as S, TraitDecl, Type, TypeKind as T, UnOp,
    },
};

type Models<'a> = BTreeMap<&'a str, (&'a Function, String)>;

fn is_model(function: &Function) -> bool {
    matches!(function.kind, FunctionKind::Predicate | FunctionKind::Spec)
}

fn models(declaration: &TraitDecl, instance: usize) -> Models<'_> {
    declaration
        .methods
        .iter()
        .filter(|method| is_model(&method.function))
        .enumerate()
        .map(|(index, method)| {
            let function = &method.function;
            (
                function.name.as_str(),
                (function, format!("<trait model {instance}:{index}>")),
            )
        })
        .collect()
}

fn model_receiver(function: &Function) -> bool {
    matches!(function.params.as_slice(), [param]
        if param.name == "self" && !param.mutable
            && matches!(&param.ty.kind, T::Pointer { mutable: false, inner }
                if matches!(&inner.kind, T::Named(path) if path.as_slice() == ["Self"])))
}

fn model_body(function: &Function) -> Option<&Expr> {
    function.body.stmts.is_empty().then_some(())?;
    function.body.tail.as_deref()
}

pub(crate) fn has_concrete_model_contracts(declaration: &TraitDecl) -> bool {
    if !declaration
        .methods
        .iter()
        .any(|method| is_model(&method.function))
    {
        return false;
    }
    let models = models(declaration, 0);
    let empty = Models::new();
    declaration.methods.iter().any(|method| {
        let function = &method.function;
        if function.kind != FunctionKind::Runtime {
            return false;
        }
        let parameters = function
            .params
            .iter()
            .map(|param| (param.name.as_str(), param.name.as_str()))
            .chain([("result", "result")])
            .collect();
        function
            .requires
            .iter()
            .chain(&function.ensures)
            .any(|clause| {
                normalize_contract(clause, &parameters, false, &models)
                    != normalize_contract(clause, &parameters, false, &empty)
            })
    })
}

pub(crate) fn trait_reference(ty: &Type) -> Option<(&[String], &[Type])> {
    match &ty.kind {
        T::Named(path) => Some((path, &[])),
        T::Generic(path, args) => Some((path, args)),
        T::AssociatedRef { path, inputs, .. } => Some((path, inputs)),
        _ => None,
    }
}

pub(crate) fn canonical_name(name: &str) -> &str {
    match name {
        "usize" => return "u64",
        "isize" => return "i64",
        _ => {}
    }
    let [prefix @ (b'i' | b'u'), b'0', ..] = name.as_bytes() else {
        return name;
    };
    match (*prefix, name[1..].trim_start_matches('0')) {
        (b'i', "8") => "i8",
        (b'i', "16") => "i16",
        (b'i', "32") => "i32",
        (b'i', "64") => "i64",
        (b'u', "8") => "u8",
        (b'u', "16") => "u16",
        (b'u', "32") => "u32",
        (b'u', "64") => "u64",
        _ => name,
    }
}

pub(crate) fn is_named_concrete(name: &str) -> bool {
    matches!(
        canonical_name(name),
        "bool"
            | "char"
            | "str"
            | "string"
            | "f32"
            | "f64"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
    )
}

pub(crate) fn concrete_type_key(
    ty: &Type,
    record: &impl Fn(&[String]) -> Option<String>,
) -> Option<String> {
    type_key(ty, &BTreeMap::new(), record)
}

fn type_key(
    ty: &Type,
    parameters: &BTreeMap<&str, String>,
    record: &impl Fn(&[String]) -> Option<String>,
) -> Option<String> {
    let key = |inner| type_key(inner, parameters, record);
    Some(match &ty.kind {
        T::Named(path) => match path.as_slice() {
            [name] if is_named_concrete(name) => canonical_name(name).into(),
            [name] if parameters.contains_key(name.as_str()) => parameters[name.as_str()].clone(),
            _ => record(path)?,
        },
        T::Function {
            params,
            ret,
            allocation,
        } => {
            let params = params
                .iter()
                .map(key)
                .collect::<Option<Vec<_>>>()?
                .join(", ");
            let marker = if *allocation == crate::syntax::AllocationEffect::MayAllocate {
                "@"
            } else {
                ""
            };
            format!("{marker}fn({params}) -> {}", key(ret)?)
        }
        T::Unit => "()".into(),
        T::Tuple(fields) => {
            let names = fields.iter().map(key).collect::<Option<Vec<_>>>()?;
            let comma = if names.len() == 1 { "," } else { "" };
            format!("({}{comma})", names.join(", "))
        }
        T::InlineArray(inner, count) => format!("[{}; {count}]", key(inner)?),
        T::HeapArray(inner) => format!("@[{}]", key(inner)?),
        T::Owner(inner) => format!("@{}", key(inner)?),
        T::Slice(inner) => format!("[{}]", key(inner)?),
        T::Option(inner) => format!("Option<{}>", key(inner)?),
        T::Pointer { mutable, inner } => {
            let prefix = if *mutable { "&mut " } else { "&" };
            format!("{prefix}{}", key(inner)?)
        }
        T::Generic(path, arguments) => {
            let name = record(path)?;
            let arguments = arguments.iter().map(key).collect::<Option<Vec<_>>>()?;
            format!("{name}<{}>", arguments.join(", "))
        }
        T::CapacityGeneric(path,payload,capacity) => {
            let mut specialized=path.clone();
            specialized.push(crate::syntax::value_member(&[*capacity]));
            let name=record(&specialized)?;
            format!("{name}<{}>",payload.iter().map(key).collect::<Option<Vec<_>>>()?.join(", "))
        }
        T::RawPointer { mutable:true, inner } if matches!(inner.kind,T::Unit) => "^mut ()".into(),
        T::AssociatedRef { .. }
        | T::Projection(..)
        | T::EnumSubset(..)
        | T::ArrayParam(..)
        | T::ArrayExtent(..)
        | T::CapacityExpression(..)
        | T::RawPointer { .. }
        | T::COpaque { .. }
        | T::Error => {
            return None;
        }
    })
}

/// Return the same canonical key as `concrete_type_key` after type checking.
/// Display formatting can differ for foreign floats and unit-return functions.
pub(crate) fn typed_type_key(ty: &crate::ir::Type) -> Option<String> {
    use crate::ir::Type as I;
    Some(match ty {
        I::Unit | I::Bool | I::Char | I::Str | I::String | I::Int(_) => ty.to_string(),
        I::CFloat(32) => "f32".into(),
        I::CFloat(64) => "f64".into(),
        I::Record(record) if record.enum_subset().is_some() => return None,
        I::Record(record) if record.tuple => {
            let fields = record.fields.iter().map(|field| typed_type_key(&field.ty));
            let fields = fields.collect::<Option<Vec<_>>>()?;
            let comma = if fields.len() == 1 { "," } else { "" };
            format!("({}{comma})", fields.join(", "))
        }
        I::Record(record) if record.type_args.is_empty() => record.name.clone(),
        I::Record(record) => {
            let arguments = record.type_args.iter().map(typed_type_key);
            let arguments = arguments.collect::<Option<Vec<_>>>()?;
            format!("{}<{}>", record.name, arguments.join(", "))
        }
        I::Function {
            params,
            ret,
            allocation,
        } => {
            let params = params
                .iter()
                .map(typed_type_key)
                .collect::<Option<Vec<_>>>()?;
            let marker = if *allocation == AllocationEffect::MayAllocate {
                "@"
            } else {
                ""
            };
            format!(
                "{marker}fn({}) -> {}",
                params.join(", "),
                typed_type_key(ret)?
            )
        }
        I::Inline(inner, count) => format!("[{}; {count}]", typed_type_key(inner)?),
        I::OwnedString => "@String".into(),
        I::HeapArray(inner) => format!("@[{}]", typed_type_key(inner)?),
        I::Owner(inner) => format!("@{}", typed_type_key(inner)?),
        I::Slice(inner) => format!("[{}]", typed_type_key(inner)?),
        I::Option(inner) => format!("Option<{}>", typed_type_key(inner)?),
        I::Ptr { mutable, inner } => {
            let prefix = if *mutable { "&mut " } else { "&" };
            format!("{prefix}{}", typed_type_key(inner)?)
        }
        I::RawPtr { mutable:true, inner } if **inner==I::Unit => "^mut ()".into(),
        _ => return None,
    })
}

/// First static method-bound subset: one interface-bound parameter, one
/// direct by-value input after a by-value receiver, no dependent result type.
/// Two independent value witnesses: first runtime parameter and one unique
/// later runtime parameter. The first may name its selected associated output.
/// No abstract references, owners, aliases, layout-dependent code or implicit
/// forwarding of generic authority into ordinary calls.
pub(crate) fn pair_bound_inputs(f:&Function)->Option<usize> {
    let [first,second]=f.generics.as_slice() else{return None;};
    if f.kind!=FunctionKind::Runtime || f.trait_bound.is_none() || f.second_trait_bound.is_none()
        || !f.copy_generics.is_empty() || !f.value_params.is_empty() || f.async_contract.is_some()
        || f.ffi.is_some() || f.foreign.is_some() || f.permissions.is_some() || f.cost.is_some()
        || f.runtime_requirement.is_some() || first==second
        || [first,second].iter().any(|n|is_named_concrete(n)||matches!(n.as_str(),"Self"|"Option")){return None;}
    let direct=|p:&crate::syntax::Param,n:&String|matches!(&p.ty.kind,T::Named(path) if path.as_slice()==[n.as_str()]);
    let (initial,rest)=f.params.split_first()?;
    if initial.mutable || !direct(initial,first){return None;}
    let mut inputs=rest.iter().enumerate().filter(|(_,p)|direct(p,second));
    let (offset,input)=inputs.next()?;let index=offset+1;
    if input.mutable||inputs.next().is_some(){return None;}
    let generic_path=|ty:&Type|match &ty.kind {
        T::Named(path)|T::Generic(path,..)|T::CapacityGeneric(path,..)|T::CapacityExpression(path,..)=>path.first().is_some_and(|n|n==first||n==second),
        _=>false,
    };
    // For shape validation only, represent bracket projections of either
    // selected parameter as the legacy two-segment type. This avoids
    // treating the projection's visited base as a standalone generic type.
    // The actual body retains typed projection nodes for resolver lowering.
    let projection_shape=|n:Node<'_>|if let Node::Ty(t)=n {
        if let T::Projection(base,member)=&t.kind {
            if let T::Named(path)=&base.kind && let [name]=path.as_slice() && (name==first||name==second){
                t.kind=T::Named(vec![name.clone(),member.clone()]);
            }
        }
    };
    let allowed_projection=|ty:&Type|matches!(&ty.kind,T::Named(path) if path.len()==2&&(path.first()==Some(first)||path.first()==Some(second)));
    let mut invalid=false;
    for mut ty in f.params.iter().enumerate().filter(|(i,_)|*i!=0&&*i!=index).map(|(_,p)|p.ty.clone()) {
        visit_type(&mut ty,&mut |n|match n{Node::Ty(t) if generic_path(t)=>invalid=true,Node::Expr(_)=>invalid=true,_=>{}});
    }
    if let Some(mut ty)=f.ret.clone(){
        visit_type(&mut ty,&mut |n|projection_shape(n));
        visit_type(&mut ty,&mut |n|match n {
            Node::Ty(t) if generic_path(t) && !allowed_projection(t)=>invalid=true,
            Node::Expr(_)=>invalid=true,_=>{},
        });
    }
    let names=[initial.name.as_str(),input.name.as_str()];
    let path_slot=|e:&Expr|match &e.kind{E::Path(path) if path.len()==1=>names.iter().position(|name|*name==path[0]),_=>None};
    for mut clause in f.requires.iter().chain(&f.ensures).cloned(){
        visit_expr(&mut clause,&mut |n|match n{Node::Ty(t) if generic_path(t)=>invalid=true,Node::Expr(e) if path_slot(e).is_some()=>invalid=true,_=>{}});
    }
    let mut use_count=[0usize;2];let mut allowed=[0usize;2];let mut body=f.body.as_ref().clone();
    visit_block(&mut body,&mut |n|projection_shape(n));
    visit_block(&mut body,&mut |n|match n {
        Node::Ty(t) if generic_path(t)&&!allowed_projection(t)=>invalid=true,
        Node::Expr(e)=>{
            if matches!(&e.kind,E::StageInvoke{..}|E::Comptime(_)|E::ComptimeBlock(_)|E::If{staged:true,..}|E::FieldsOf(_)|E::Layout(..)|E::ArrowClosure{..}|E::InlineC(_)|E::Quote(_)|E::RepeatLocal(..)|E::Await(_))
                || matches!(&e.kind,E::MixedValuePath{..}|E::ValuePath{..}) && !independent_type_specialization(e,&[first.as_str(),second.as_str()]){invalid=true;}
            if matches!(&e.kind,E::Path(path)|E::Record(path,_)|E::IsVariant(_,path) if path.first().is_some_and(|n|n==first||n==second)) || matches!(&e.kind,E::TraitMethodPath(_)){invalid=true;}
            if let Some(slot)=path_slot(e){use_count[slot]+=1;}
            if let E::Method(receiver,_,arguments,_)=&e.kind {
                if let Some(slot)=path_slot(receiver){allowed[slot]+=1;}
                // Only the second bound value may be forwarded, and sema
                // must match its original local to the exact selected method slot.
                for arg in arguments {if path_slot(arg)==Some(1){allowed[1]+=1;}}
            }
        },_=>{},
    });
    (!invalid&&use_count==allowed).then_some(index)
}

pub(crate) fn method_bound_input(f: &Function) -> Option<usize> {
    let [parameter] = f.generics.as_slice() else { return None; };
    let (receiver, rest) = f.params.split_first()?;
    let direct = |p: &crate::syntax::Param| matches!(&p.ty.kind, T::Named(path) if path.as_slice() == [parameter.as_str()]);
    let mut inputs = rest.iter().enumerate().filter(|(_, p)| direct(p));
    let (offset, input) = inputs.next()?;
    if inputs.next().is_some() { return None; }
    let index=offset+1;
    if f.kind != FunctionKind::Runtime || f.trait_bound.is_none() || f.second_trait_bound.is_some()
        || !f.copy_generics.is_empty() || !f.value_params.is_empty()
        || f.async_contract.is_some() || f.foreign.is_some() || f.ffi.is_some()
        || receiver.name != "self" || receiver.mutable || input.mutable
        || !matches!(&receiver.ty.kind, T::Named(_) | T::Generic(..) | T::CapacityGeneric(..))
        || !matches!(&input.ty.kind, T::Named(path) if path.as_slice() == [parameter.as_str()])
        || is_named_concrete(parameter) || matches!(parameter.as_str(),"Self"|"Option")
    { return None; }
    let mut dependent = false;
    for mut ty in f.ret.iter().cloned().chain(f.params.iter().enumerate().filter(|(i,_)|*i!=index).map(|(_,p)|p.ty.clone())) {
        visit_type(&mut ty, &mut |node| match node {
            Node::Ty(ty) if matches!(&ty.kind,T::Named(path)|T::Generic(path,..)|T::CapacityGeneric(path,..)|T::CapacityExpression(path,..) if path.first()==Some(parameter))=>dependent=true,
            // Type-level runtime expressions are outside this fixed-layout slice.
            Node::Expr(_)=>dependent=true,
            _=>{},
        });
    }
    // The first slice does not claim an abstract predicate domain for the
    // method-bound value. Receiver/returned scalar contracts still inherit
    // exactly, but a contract mentioning I or its value needs a separate
    // interface proof extension.
    let mut input_contract=false;
    for mut clause in f.requires.iter().chain(&f.ensures).cloned() {
        visit_expr(&mut clause,&mut |node|match node {
            Node::Expr(expr) if matches!(&expr.kind,E::Path(path) if path.as_slice()==[input.name.as_str()])=>input_contract=true,
            Node::Ty(ty) if matches!(&ty.kind,T::Named(path) if path.first()==Some(parameter))=>input_contract=true,
            _=>{}
        });
    }
    (!dependent && !input_contract).then_some(index)
}

// An explicit ordinary type-only function specialization is independent of
// the bound input only if neither its callee path nor any nested type refers
// to a bound parameter. Values, member selectors and type-level expressions
// stay outside the direct static bound-body subset. Sema still resolves the
// concrete types and verifies the actual ordinary generic call.
fn independent_type_specialization(expr:&Expr,parameters:&[&str])->bool {
    // The parser initially represents bare nonprimitive identifiers as an
    // ambiguous ValuePath. Match the existing sema::call reinterpretation
    // exactly; this does not make arbitrary compile-time values permissible.
    let (path,types)=match &expr.kind {
        E::ValuePath{path,arguments}=>{
            let Some(types)=crate::syntax::bare_type_arguments(arguments) else{return false;};
            (path,types)
        }
        E::MixedValuePath{path,types,arguments,member,method_types}
            if arguments.is_empty() && member.is_none() && method_types.is_empty()=> (path,types.clone()),
        _=>return false,
    };
    if types.is_empty() || path.first().is_some_and(|n|parameters.contains(&n.as_str()))
        || path.iter().any(|part|crate::syntax::value_arguments(part).is_some()){return false;}
    let mut independent=true;
    for mut ty in types {
        visit_type(&mut ty,&mut |node|match node {
            Node::Ty(t) if matches!(&t.kind,T::Named(path)|T::Generic(path,..)|T::CapacityGeneric(path,..)|T::CapacityExpression(path,..) if path.first().is_some_and(|n|parameters.contains(&n.as_str())))=>independent=false,
            Node::Expr(_)=>independent=false,_=>{},
        });
    }
    independent
}

pub(crate) fn method_bound_body(f:&Function)->bool {
    let Some(index)=method_bound_input(f) else{return false;};
    let name=&f.params[index].name;
    let parameter=&f.generics[0];
    let path_is_input=|expr:&Expr| matches!(&expr.kind,E::Path(path) if path.as_slice()==[name.as_str()]);
    let mut uses=0usize;
    let mut projections=0usize;
    let mut dependent_type=false;
    let mut body=f.body.as_ref().clone();
    visit_block(&mut body,&mut |node|match node {
        Node::Expr(expr)=>{
            if matches!(&expr.kind,E::StageInvoke{..}|E::Comptime(_)|E::ComptimeBlock(_)
                |E::If{staged:true,..}|E::FieldsOf(_)|E::Layout(..)|E::ArrowClosure{..}
                |E::InlineC(_)|E::Quote(_)|E::RepeatLocal(..)|E::Await(_))
                || matches!(&expr.kind,E::MixedValuePath{..}|E::ValuePath{..}) && !independent_type_specialization(expr,&[parameter.as_str()])
            {dependent_type=true;}
            if path_is_input(expr){uses+=1;}
            if matches!(&expr.kind,E::Method(receiver,_,_,_) if path_is_input(receiver)){projections+=1;}
        }
        Node::Ty(ty)=>{
            if matches!(&ty.kind,T::Named(path)|T::Generic(path,..)|T::CapacityGeneric(path,..)|T::CapacityExpression(path,..) if path.first()==Some(parameter)){dependent_type=true;}
        }
    });
    // The first slice projects through a bound method on the original
    // parameter itself. Do not erase generic provenance into same-typed
    // aliases or locals; those require a separate tracked generic value lane.
    uses==projections && !dependent_type
}

const METHOD_PARAMETER_KEY: &str = "<method-type-0>";

pub(crate) fn empty_trait_memory_clause(f:&Function)->bool {
    f.permissions.as_ref().is_some_and(|clause|clause.entries.is_empty())
}

pub(crate) fn empty_trait_memory_projection_shape(f:&Function)->bool {
    f.kind==FunctionKind::Runtime && f.allocation==AllocationEffect::Free
        && f.async_contract.is_none() && f.foreign.is_none() && f.ffi.is_none()
        && f.generics.is_empty() && f.value_params.is_empty()
        && f.trait_bound.is_none() && f.second_trait_bound.is_none()
        && f.params.len()==1 && f.params[0].name=="self" && !f.params[0].mutable
        && matches!(&f.params[0].ty.kind,T::Named(path) if path.as_slice()==["Self"])
        && f.ret.as_ref().is_none_or(|ty| match &ty.kind {
            T::Named(path)=>!matches!(path.as_slice(),[name] if matches!(name.as_str(),"string"|"str"|"CStr")),
            T::Generic(..)|T::CapacityGeneric(..)=>true,
            _=>false,
        })
}

pub(crate) fn validate_declaration(
    declaration: &TraitDecl,
    span: Span,
    diagnostics: &mut Vec<Diagnostic>,
    record: &impl Fn(&[String]) -> Option<String>,
) {
    let mut generics = BTreeMap::from([("Self", "Self".into())]);
    for name in &declaration.generics {
        if generics.contains_key(name.as_str()) || is_named_concrete(name) {
            diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!(
                    "duplicate or reserved type parameter '{name}' in trait '{}'",
                    declaration.name
                ),
                span,
            ));
        } else {
            generics.insert(name.as_str(), name.clone());
        }
    }
    let mut methods = BTreeSet::new();
    let models = models(declaration, 0);
    for method in &declaration.methods {
        let f = &method.function;
        if empty_trait_memory_clause(f) && (!empty_trait_memory_projection_shape(f)
            || !declaration.generics.is_empty() || declaration.associated_names().next().is_some()
            || method.has_body)
        {
            diagnostics.push(Diagnostic::error("HUE-R009",
                "An empty trait effects list requires a parameter-free interface with an allocation-free by-value self projection and concrete Copy result",method.span));
        }
        if !methods.insert(f.name.as_str()) {
            diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!("duplicate trait method '{}'", f.name),
                method.span,
            ));
        }
        if f.kind == FunctionKind::Lemma {
            diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "trait-associated lemmas require a modular proof interface",
                method.span,
            ));
        } else if is_model(f) {
            let valid = f.allocation == AllocationEffect::Free
                && f.trait_bound.is_none()
                && f.requires.is_empty()
                && f.ensures.is_empty()
                && f.permissions.is_none()
                && f.cost.is_none()
                && f.ret.is_some()
                && model_receiver(f)
                && (!method.has_body || normalize_model_body(f, &models, true).is_some());
            if !valid {
                diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "a trait model takes only &self and uses a pure expression over sibling models or built-in observations",
                    method.span,
                ));
            }
        } else if method.has_body {
            diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "default trait method bodies are outside the supported subset; declare a signature ending in ';'",
                method.span,
            ));
        }
        let mut method_generics = generics.clone();
        if !f.generics.is_empty() {
            if method_bound_input(f).is_some() && !generics.contains_key(f.generics[0].as_str())
                && !declaration.associated_names().any(|name| name == &f.generics[0])
            {
                method_generics.insert(f.generics[0].as_str(), METHOD_PARAMETER_KEY.into());
            } else {
                diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "method-level generic parameters require generic dispatch support; only one directly passed interface-bound value after self is supported, without dependent result types or input-value contracts",
                    method.span,
                ));
            }
        }
        let mut names = BTreeMap::new();
        for (index, parameter) in f.params.iter().enumerate() {
            if parameter.name == "result"
                || names
                    .insert(parameter.name.as_str(), parameter.name.as_str())
                    .is_some()
            {
                diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    format!("duplicate or reserved parameter '{}'", parameter.name),
                    parameter.span,
                ));
            }
            if parameter.name == "self" && index != 0 {
                diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "the trait receiver must be the first parameter",
                    parameter.span,
                ));
            }
        }
        for ty in f.params.iter().map(|p| &p.ty).chain(f.ret.iter()) {
            if type_key(ty, &method_generics, record).is_none() {
                diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "trait method signatures currently require supported types, Self or a declared trait type parameter",
                    ty.span,
                ));
            }
        }
        for (clauses, postcondition) in [(&f.requires, false), (&f.ensures, true)] {
            if postcondition {
                names.insert("result", "result");
            }
            for expression in clauses {
                if !predicate_may_be_boolean(expression, f, postcondition, &models)
                    || normalize_contract(expression, &names, true, &models).is_none()
                {
                    let mut diagnostic = Diagnostic::error(
                        "HUE-R010",
                        "trait contract needs a supported Boolean predicate over declared names",
                        expression.span,
                    );
                    diagnostic.required.push("A predicate over declared parameters, optionally result for a postcondition".into());
                    diagnostic.help.push(
                        "Use comparisons, Boolean logic, lengths or tracked array indexing.".into(),
                    );
                    diagnostics.push(diagnostic);
                }
            }
        }
    }
}

fn predicate_may_be_boolean(
    expr: &Expr,
    function: &Function,
    postcondition: bool,
    models: &Models<'_>,
) -> bool {
    let returns_bool = |name: &str| {
        models.get(name).is_some_and(|(function, _)| {
            matches!(function.ret.as_ref().map(|ty| &ty.kind), Some(T::Named(path)) if path.as_slice() == ["bool"])
        })
    };
    match &expr.kind {
        E::Bool(_) => true,
        E::Path(path) => {
            let [name] = path.as_slice() else {
                return false;
            };
            let ty = if name == "result" && postcondition {
                function.ret.as_ref()
            } else {
                function
                    .params
                    .iter()
                    .find(|param| &param.name == name)
                    .map(|param| &param.ty)
            };
            matches!(ty.map(|ty| &ty.kind), Some(T::Named(path)) if matches!(path.as_slice(), [name] if name == "bool" || !is_named_concrete(name)))
        }
        E::Unary(UnOp::Not, operand) => {
            predicate_may_be_boolean(operand, function, postcondition, models)
        }
        E::Binary(BinOp::And | BinOp::Or, l, r) => {
            predicate_may_be_boolean(l, function, postcondition, models)
                && predicate_may_be_boolean(r, function, postcondition, models)
        }
        E::Binary(BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, ..)
        | E::Index(..)
        | E::Field(..)
        | E::Quantified { .. } => true,
        E::Method(_, name, args, _) => (name == "inner" || returns_bool(name)) && args.is_empty(),
        E::Call(target, arguments, _) => {
            let E::Path(path)=&target.kind else{return false;};
            matches!(path.as_slice(),[name] if returns_bool(name))
                || (path.as_slice()==["Disjoint"] && arguments.len()==4
                    && [0,2].into_iter().all(|i| matches!(&arguments[i].kind,E::Path(p)
                        if matches!(p.as_slice(),[name] if function.params.iter().any(|param|param.name==*name && matches!(&param.ty.kind,T::Pointer{..}))))))
        },
        _ => false,
    }
}

pub(crate) fn instantiate(
    declaration: &TraitDecl,
    implementation: &ImplDecl,
    args: &[Type],
    span: Span,
    instance: usize,
    diagnostics: &mut Vec<Diagnostic>,
    trait_record: &impl Fn(&[String]) -> Option<String>,
    impl_record: &impl Fn(&[String]) -> Option<String>,
) -> Vec<(
    String,
    Function,
    Span,
    Span,
    crate::syntax::AllocationEffect,
)> {
    debug_assert_eq!(declaration.generics.len(), args.len());
    let arguments = declaration
        .generics
        .iter()
        .map(String::as_str)
        .zip(args)
        .chain([("Self", &implementation.target)])
        .map(|(parameter, ty)| concrete_type_key(ty, impl_record).map(|key| (parameter, key)))
        .collect::<Option<BTreeMap<_, _>>>();
    let Some(arguments) = arguments else {
        diagnostics.push(Diagnostic::error(
            "HUE-R009",
            "implementation has an unresolved concrete type",
            span,
        ));
        return Vec::new();
    };
    let models = models(declaration, instance);
    let mut methods = BTreeMap::new();
    for method in &implementation.methods {
        let name = method.function.name.as_str();
        if methods.contains_key(name) {
            diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!("duplicate implementation of trait method '{name}'"),
                method.span,
            ));
        } else {
            methods.insert(name, method);
        }
    }

    let mut functions = Vec::new();
    for required in &declaration.methods {
        let name = required.function.name.as_str();
        let supplied = methods.remove(name);
        let sealed_default = is_model(&required.function) && required.has_body;
        if sealed_default && let Some(method) = supplied {
            let mut diagnostic = Diagnostic::error(
                "HUE-R009",
                format!("definition of derived trait model '{name}' cannot be overridden"),
                method.span,
            );
            diagnostic.related.push(Related {
                span: required.span,
                message: "Derived model defined here".into(),
            });
            diagnostics.push(diagnostic);
            continue;
        }
        let Some(method) = supplied.or(sealed_default.then_some(required)) else {
            let mut diagnostic = Diagnostic::error(
                "HUE-R009",
                format!("implementation is missing required method '{name}'"),
                span,
            );
            diagnostic.related.push(Related {
                span: required.span,
                message: "required method".into(),
            });
            diagnostics.push(diagnostic);
            continue;
        };
        if !method.has_body {
            diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "trait implementation methods need a body",
                method.span,
            ));
            continue;
        }
        let mut function = method.function.clone();
        let contract = &required.function;
        if contract.allocation == crate::syntax::AllocationEffect::Free
            && function.allocation == crate::syntax::AllocationEffect::MayAllocate
        {
            let mut error = Diagnostic::error(
                "HUE-R012",
                "an allocating implementation cannot satisfy an allocation-free trait method",
                function.header,
            );
            error.related.push(Related {
                span: contract.header,
                message: "Allocation-free trait interface declared here".into(),
            });
            error.help.push(
                "Remove allocation from the implementation or change the trait interface to @fn."
                    .into(),
            );
            diagnostics.push(error);
            continue;
        }
        let mut self_type = BTreeMap::from([("Self", &implementation.target)]);
        if sealed_default {
            self_type.extend(declaration.generics.iter().map(String::as_str).zip(args));
        }
        visit_function(&mut function, |node| replace_type(node, &self_type));
        if !same_signature(contract, &function, &arguments, trait_record, impl_record) {
            let mut diagnostic = Diagnostic::error(
                "HUE-R009",
                format!("implementation signature does not match trait method '{name}'"),
                method.span,
            );
            diagnostic.related.push(Related {
                span: required.span,
                message: "required signature, with Self and type arguments substituted".into(),
            });
            diagnostics.push(diagnostic);
            continue;
        }
        if function.trait_bound.is_some() && !method_bound_body(&function) {
            diagnostics.push(Diagnostic::error("HUE-R009",
                "a method-bound input currently supports direct calls on that input; generic copies, escapes, or local type-dependent values require generic provenance",
                method.span));
            continue;
        }
        if is_model(contract) {
            let body = normalize_model_body(&function, &models, sealed_default);
            let Some(body) = body.filter(|_| {
                function.allocation == AllocationEffect::Free
                    && function.requires.is_empty()
                    && function.ensures.is_empty()
                    && function.permissions.is_none()
                    && function.cost.is_none()
            }) else {
                diagnostics.push(Diagnostic::error(
                    "HUE-R009", "a trait model implementation needs one pure expression and no additional contracts", method.span,
                ));
                continue;
            };
            Arc::make_mut(&mut function.body).tail = Some(Box::new(body));
            function.name.clone_from(&models[name].1);
            functions.push((
                name.into(),
                function,
                method.span,
                required.span,
                contract.allocation,
            ));
            continue;
        }
        let mut renamed = contract
            .params
            .iter()
            .zip(&function.params)
            .map(|(from, to)| (from.name.as_str(), to.name.as_str()))
            .collect::<BTreeMap<_, _>>();
        if function.params.iter().any(|arg| arg.name == "result")
            || renamed.values().collect::<BTreeSet<_>>().len() != function.params.len()
        {
            diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "trait implementation parameter names must be distinct and reserve result",
                method.span,
            ));
            continue;
        }
        let mut parameters = function
            .params
            .iter()
            .map(|p| (p.name.as_str(), p.name.as_str()))
            .collect::<BTreeMap<_, _>>();
        let requires = inherit_requirements(
            &contract.requires,
            &function.requires,
            &renamed,
            &parameters,
            &function,
            &models,
        );
        renamed.insert("result", "result");
        parameters.insert("result", "result");
        let ensures = inherit_guarantees(
            &contract.ensures,
            &function.ensures,
            &renamed,
            &parameters,
            &function,
            &models,
        );
        let requires_unproven = requires.is_none();
        let ensures_unproven = ensures.is_none();
        let (Some(requires), Some(ensures)) = (requires, ensures) else {
            let mut diagnostic = Diagnostic::error(
                "HUE-R010",
                format!("cannot verify altered contract for trait method '{name}'"),
                method.span,
            );
            diagnostic.status = Some("UNPROVEN".into());
            if requires_unproven {
                diagnostic.required.push(
                    "The trait requirements must imply every implementation requirement.".into(),
                );
                diagnostic.reason.push("The checker could not establish the implementation requirements using the trait's published preconditions.".into());
                diagnostic
                    .related
                    .extend(contract.requires.iter().map(|clause| Related {
                        span: clause.span,
                        message: "Requirement published by the trait".into(),
                    }));
                diagnostic
                    .related
                    .extend(function.requires.iter().map(|clause| Related {
                        span: clause.span,
                        message: "Requirement proposed by the implementation".into(),
                    }));
            }
            if ensures_unproven {
                diagnostic
                    .required
                    .push("The implementation guarantees must imply every trait guarantee.".into());
                diagnostic.reason.push("The checker could not establish that the supplied postconditions preserve the trait's guarantees.".into());
                diagnostic
                    .related
                    .extend(contract.ensures.iter().map(|clause| Related {
                        span: clause.span,
                        message: "Guarantee published by the trait".into(),
                    }));
                diagnostic
                    .related
                    .extend(function.ensures.iter().map(|clause| Related {
                        span: clause.span,
                        message: "Guarantee proposed by the implementation".into(),
                    }));
            }
            diagnostic.help.push("Omit a method's directives to inherit the trait contract. To refine it, use weaker scalar requirements or keep all inherited guarantees and add narrower ones.".into());
            diagnostic.related.push(Related {
                span: required.span,
                message: "original trait contract".into(),
            });
            diagnostics.push(diagnostic);
            continue;
        };
        function.requires = requires;
        function.ensures = ensures;
        functions.push((
            name.into(),
            function,
            method.span,
            required.span,
            contract.allocation,
        ));
    }
    for (name, method) in methods {
        diagnostics.push(Diagnostic::error(
            "HUE-R009",
            format!(
                "method '{name}' is not declared in trait '{}'",
                declaration.name
            ),
            method.span,
        ));
    }
    functions
}

fn same_signature(
    trait_fn: &Function,
    impl_fn: &Function,
    arguments: &BTreeMap<&str, String>,
    trait_record: &impl Fn(&[String]) -> Option<String>,
    impl_record: &impl Fn(&[String]) -> Option<String>,
) -> bool {
    let mut expected_arguments=arguments.clone();
    let mut actual_arguments=BTreeMap::new();
    if !trait_fn.generics.is_empty() || !impl_fn.generics.is_empty() {
        if method_bound_input(trait_fn).is_none() || method_bound_input(impl_fn).is_none()
            || arguments.contains_key(trait_fn.generics[0].as_str())
        {return false;}
        expected_arguments.insert(trait_fn.generics[0].as_str(), METHOD_PARAMETER_KEY.into());
        actual_arguments.insert(impl_fn.generics[0].as_str(), METHOD_PARAMETER_KEY.into());
    }
    let expected_key = |ty: &Type| type_key(ty, &expected_arguments, trait_record);
    let actual_key = |ty: &Type| type_key(ty, &actual_arguments, impl_record);
    let matching_return = trait_fn
        .ret
        .as_ref()
        .map_or_else(|| Some("()".into()), expected_key)
        .zip(
            impl_fn
                .ret
                .as_ref()
                .map_or_else(|| Some("()".into()), actual_key),
        )
        .is_some_and(|(a, b)| a == b);
    matching_return
        && trait_fn.kind == impl_fn.kind
        && trait_fn.params.len() == impl_fn.params.len()
        && trait_fn.params.iter().zip(&impl_fn.params).all(|(a, b)| {
            (a.name == "self") == (b.name == "self")
                && expected_key(&a.ty)
                    .zip(actual_key(&b.ty))
                    .is_some_and(|(a, b)| a == b)
        })
}

pub(crate) enum Node<'a> {
    Ty(&'a mut Type),
    Expr(&'a mut Expr),
}

pub(crate) fn visit_function(f: &mut Function, mut visit: impl FnMut(Node<'_>)) {
    for t in f
        .params
        .iter_mut()
        .map(|p| &mut p.ty)
        .chain(f.ret.iter_mut())
        .chain(f.trait_bound.iter_mut()).chain(f.second_trait_bound.iter_mut())
    {
        visit_type(t, &mut visit);
    }
    for expr in f.requires.iter_mut().chain(&mut f.ensures) {
        visit_expr(expr, &mut visit);
    }
    if let Some(permissions) = &mut f.permissions {
        for entry in &mut permissions.entries {
            visit_expr(entry, &mut visit);
        }
    }
    if let Some(cost) = &mut f.cost {
        visit_expr(&mut cost.condition, &mut visit);
    }
    if let Some(contract) = &mut f.async_contract {
        for expr in contract.suspend.iter_mut().chain(&mut contract.cancel) {
            visit_expr(expr, &mut visit);
        }
    }
    visit_block(Arc::make_mut(&mut f.body), &mut visit);
}

fn replace_type(node: Node<'_>, arguments: &BTreeMap<&str, &Type>) {
    if let Node::Ty(ty) = node
        && let T::Named(path) = &ty.kind
        && let [name] = path.as_slice()
        && let Some(value) = arguments.get(name.as_str())
    {
        ty.kind = value.kind.clone();
    }
}

pub(crate) fn substitute_inherent_self(function: &mut Function, target: &Type) {
    let arguments = BTreeMap::from([("Self", target)]);
    visit_function(function, |node| replace_type(node, &arguments));
}

pub(crate) fn visit_type(ty: &mut Type, visit: &mut impl FnMut(Node<'_>)) {
    match &mut ty.kind {
        T::Function { params, ret, .. } => {
            for param in params {
                visit_type(param, visit);
            }
            visit_type(ret, visit);
        }
        T::Named(_) => {}
        T::AssociatedRef { inputs, outputs, .. } => {
            for ty in inputs { visit_type(ty,visit); }
            for arg in outputs { visit_type(&mut arg.value,visit); }
        }
        T::Projection(base, _) | T::EnumSubset(base, _) => visit_type(base,visit),
        T::ArrayExtent(inner, extent) => {
            visit_type(inner, visit);
            visit_expr(extent, visit);
        }
        T::CapacityExpression(_, payload, extent) => {
            for ty in payload {visit_type(ty,visit);}
            visit_expr(extent,visit);
        }
        T::CapacityGeneric(_,payload,_)=>{for ty in payload{visit_type(ty,visit);}}
        T::Pointer { inner, .. }
        | T::RawPointer { inner, .. }
        | T::InlineArray(inner, _)
        | T::ArrayParam(inner, _)
        | T::HeapArray(inner)
        | T::Owner(inner)
        | T::Slice(inner)
        | T::Option(inner) => visit_type(inner, visit),
        T::Generic(_, types) | T::Tuple(types) => {
            for inner in types {
                visit_type(inner, visit);
            }
        }
        T::Unit | T::COpaque { .. } | T::Error => {}
    }
    visit(Node::Ty(ty));
}

pub(crate) fn visit_block(block: &mut Block, visit: &mut impl FnMut(Node<'_>)) {
    for statement in &mut block.stmts {
        match &mut statement.kind {
            S::Let { ty, init, .. } => {
                if let Some(ty) = ty {
                    visit_type(ty, visit);
                }
                if let Some(value) = init {
                    visit_expr(value, visit);
                }
            }
            S::LetDestructure { ty, init, .. } => {
                if let Some(ty) = ty {
                    visit_type(ty, visit);
                }
                visit_expr(init, visit);
            }
            S::Expr(expr)
            | S::Assert(expr)
            | S::Check(expr)
            | S::Trust(expr, _)
            | S::Return(Some(expr)) => {
                visit_expr(expr, visit);
            }
            S::UncheckedRead { value, .. } => visit_expr(value, visit),
            S::While {
                condition,
                invariants,
                body,
            } => {
                visit_expr(condition, visit);
                for invariant in invariants {
                    visit_expr(invariant, visit);
                }
                visit_block(body, visit);
            }
            S::Loop { invariants, body } => {
                for invariant in invariants {
                    visit_expr(invariant, visit);
                }
                visit_block(body, visit);
            }
            S::For {
                iterable,
                invariants,
                body,
                ..
            } => {
                visit_expr(iterable, visit);
                for invariant in invariants {
                    visit_expr(invariant, visit);
                }
                visit_block(body, visit);
            }
            S::ForFields { source, body, .. } => {
                visit_expr(source, visit);
                visit_block(body, visit);
            }
            S::ForRange {
                start,
                end,
                invariants,
                body,
                ..
            } => {
                visit_expr(start, visit);
                visit_expr(end, visit);
                for invariant in invariants {
                    visit_expr(invariant, visit);
                }
                visit_block(body, visit);
            }
            S::Allocator(directive) => visit_expr(&mut directive.argument, visit),
            S::RequirementFailed | S::Break | S::Continue | S::Return(None) => {}
        }
    }
    if let Some(tail) = &mut block.tail {
        visit_expr(tail, visit);
    }
}

pub(crate) fn visit_expr(expr: &mut Expr, visit: &mut impl FnMut(Node<'_>)) {
    match &mut expr.kind {
        E::ValuePath { arguments, .. } => {
            for arg in arguments {
                visit_expr(arg, visit);
            }
        }
        E::MixedValuePath { types, arguments, method_types, .. } => {
            for ty in types.iter_mut().chain(method_types) { visit_type(ty,visit); }
            for arg in arguments { visit_expr(arg,visit); }
        }
        E::TraitMethodPath(path) => {
            for arg in path.arguments.iter_mut().chain(&mut path.method_types) {
                visit_type(arg, visit);
            }
        }
        E::Layout(query, ty) => {
            visit_type(ty, visit);
            if let crate::syntax::LayoutQuery::SameType(other) | crate::syntax::LayoutQuery::FieldIs(_, _, other) | crate::syntax::LayoutQuery::ArrayElementIs(other) | crate::syntax::LayoutQuery::SimdLaneIs(other) | crate::syntax::LayoutQuery::Implements(other) = query {
                visit_type(other, visit);
            }
        }
        E::FieldsOf(ty) => visit_type(ty, visit),
        E::ArrowClosure { params, body } => {
            for param in params {
                if let Some(ty) = &mut param.ty { visit_type(ty, visit); }
            }
            visit_expr(body, visit);
        }
        E::Block(block) | E::ComptimeBlock(block) => {
            visit_block(block, visit);
        }
        E::Match(value, arms) => {
            visit_expr(value, visit);
            for arm in arms {
                visit_expr(&mut arm.value, visit);
            }
        }
        E::If {
            condition,
            then_block,
            else_expr,
            ..
        } => {
            visit_expr(condition, visit);
            visit_block(then_block, visit);
            if let Some(otherwise) = else_expr {
                visit_expr(otherwise, visit);
            }
        }
        E::Call(receiver, args, _) | E::Method(receiver, _, args, _) => {
            visit_expr(receiver, visit);
            for argument in args {
                visit_expr(argument, visit);
            }
        }
        E::InlineC(block) => {
            if let Some(ret) = &mut block.ret {
                visit_type(ret, visit);
            }
            for clause in block.requires.iter_mut().chain(&mut block.ensures) {
                visit_expr(clause, visit);
            }
            if let Some(permissions) = &mut block.permissions {
                for entry in &mut permissions.entries {
                    visit_expr(entry, visit);
                }
            }
        }
        E::Tuple(elements) | E::Array(elements) | E::HeapArray(elements) => {
            for element in elements {
                visit_expr(element, visit);
            }
        }
        E::Binary(_, left, right) | E::Assign(_, left, right) | E::Index(left, right) => {
            visit_expr(left, visit);
            visit_expr(right, visit);
        }
        E::Subslice { base, start, end } => {
            visit_expr(base, visit);
            visit_expr(start, visit);
            visit_expr(end, visit);
        }
        E::Unary(_, inner)
        | E::Await(inner)
        | E::Comptime(inner)
        | E::Field(inner, ..)
        | E::IsVariant(inner, _) => visit_expr(inner, visit),
        E::Record(_, fields) => {
            for field in fields {
                visit_expr(&mut field.value, visit);
            }
        }
        E::Quantified {
            start,
            end,
            predicate,
            ..
        } => {
            visit_expr(start, visit);
            visit_expr(end, visit);
            visit_expr(predicate, visit);
        }
        _ => {}
    }
    visit(Node::Expr(expr));
}

fn normalize_clauses(
    clauses: &[Expr],
    parameters: &BTreeMap<&str, &str>,
    keep_span: bool,
    models: &Models<'_>,
) -> Option<Vec<Expr>> {
    clauses
        .iter()
        .map(|clause| normalize_contract(clause, parameters, keep_span, models))
        .collect()
}

/// Provider contracts use the same bounded predicate canonicalizer as
/// statically dispatched trait interfaces, without a nominal receiver or
/// model functions. A declaration cannot resolve arbitrary names in the
/// implementation's module: all normalized bindings are formal parameters
/// or result, and supported compiler observations.
pub(crate) fn validate_provider_contract(function: &Function) -> Result<(), Diagnostic> {
    let mut names = BTreeMap::new();
    for param in &function.params {
        if param.name == "result" || names.insert(param.name.as_str(), param.name.as_str()).is_some() {
            return Err(Diagnostic::error("HUE-R017","provider function parameters must be distinct and reserve result",param.span));
        }
    }
    let models=Models::new();
    for (clauses,postcondition) in [(&function.requires,false),(&function.ensures,true)] {
        if postcondition {names.insert("result","result");}
        for expression in clauses {
            if !predicate_may_be_boolean(expression,function,postcondition,&models)
                || normalize_contract(expression,&names,true,&models).is_none()
            {
                return Err(Diagnostic::error("HUE-R018","provider contract must be a supported Boolean predicate over declared parameters and result",expression.span));
            }
        }
    }
    Ok(())
}

pub(crate) fn inherit_provider_contract(contract:&Function,implementation:&mut Function,span:Span)->Result<(), Diagnostic> {
    if implementation.params.len()!=contract.params.len() {
        return Err(Diagnostic::error("HUE-R017","provider implementation does not match its typed signature",span));
    }
    validate_provider_contract(implementation)?;
    let mut renamed=contract.params.iter().zip(&implementation.params)
        .map(|(a,b)|(a.name.as_str(),b.name.as_str())).collect::<BTreeMap<_,_>>();
    let mut parameters=implementation.params.iter().map(|p|(p.name.as_str(),p.name.as_str())).collect::<BTreeMap<_,_>>();
    let models=Models::new();
    let requires=inherit_requirements(&contract.requires,&implementation.requires,&renamed,&parameters,implementation,&models);
    renamed.insert("result","result");parameters.insert("result","result");
    let ensures=inherit_guarantees(&contract.ensures,&implementation.ensures,&renamed,&parameters,implementation,&models);
    let (Some(requires),Some(ensures))=(requires,ensures) else {
        let mut error=Diagnostic::error("HUE-R018",format!("cannot verify altered contract for provider function '{}'",contract.name),span);
        error.status=Some("UNPROVEN".into());
        error.required.push("Implementation requirements must follow from the provider requirements; implementation guarantees must imply the provider guarantees.".into());
        error.related.push(Related{span:contract.header,message:"provider contract declared here".into()});
        error.help.push("Omit implementation req/ens to inherit and prove the interface contract.".into());
        return Err(error);
    };
    implementation.requires=requires;implementation.ensures=ensures;
    Ok(())
}

/// Direct native bindings retain the existing foreign signature. Do not
/// rewrite its premises or guarantees to satisfy an abstract provider.
pub(crate) fn match_provider_native_contract(contract:&Function,actual:&Function,span:Span)->Result<(),Diagnostic> {
    validate_provider_contract(actual)?;
    let names=actual.params.iter().map(|p|(p.name.as_str(),p.name.as_str())).chain([("result","result")]).collect::<BTreeMap<_,_>>();
    let renamed=contract.params.iter().zip(&actual.params).map(|(a,b)|(a.name.as_str(),b.name.as_str())).chain([("result","result")]).collect::<BTreeMap<_,_>>();
    let models=Models::new();
    let equal=|expected:&[Expr],supplied:&[Expr]|matches!(
        (normalize_clauses(expected,&renamed,false,&models),normalize_clauses(supplied,&names,false,&models)),
        (Some(a),Some(b)) if a==b);
    if contract.params.len()!=actual.params.len()
        || !equal(&contract.requires,&actual.requires)
        || !equal(&contract.ensures,&actual.ensures)
    {
        let mut error=Diagnostic::error("HUE-R018","native provider binding must exactly match its declared requirements and guarantees",span);
        error.related.push(Related{span:contract.header,message:"provider contract declared here".into()});
        return Err(error);
    }
    Ok(())
}

fn inherit_requirements(
    original: &[Expr],
    supplied: &[Expr],
    rename: &BTreeMap<&str, &str>,
    parameters: &BTreeMap<&str, &str>,
    function: &Function,
    models: &Models<'_>,
) -> Option<Vec<Expr>> {
    let inherited = normalize_clauses(original, rename, true, models)?;
    if supplied.is_empty() {
        return Some(inherited);
    }
    let origin = normalize_clauses(original, rename, false, models)?;
    let refinement = normalize_clauses(supplied, parameters, false, models)?;
    let scope = ContractScope::new(function, false);
    // Keep partial predicates in their established evaluation order. A
    // weakened requirement is erased after checking this implication, so
    // all its new or reordered predicates need independently known types
    // and total semantics. For example, an indexed read still needs its
    // preceding bounds guard.
    if origin.starts_with(&refinement)
        || (refinement.iter().all(|expr| total_boolean(expr, &scope))
            && implies(&origin, &refinement, &scope))
    {
        return Some(inherited);
    }
    None
}

fn inherit_guarantees(
    original: &[Expr],
    supplied: &[Expr],
    rename: &BTreeMap<&str, &str>,
    parameters: &BTreeMap<&str, &str>,
    function: &Function,
    models: &Models<'_>,
) -> Option<Vec<Expr>> {
    let mut inherited = normalize_clauses(original, rename, true, models)?;
    if supplied.is_empty() {
        return Some(inherited);
    }
    let origin = normalize_clauses(original, rename, false, models)?;
    let refinement = normalize_clauses(supplied, parameters, false, models)?;
    if !implies(&refinement, &origin, &ContractScope::new(function, true)) {
        return None;
    }
    // Publish the inherited guarantees first, in their original order.
    // Semantic analysis and the verifier also check each extra guarantee at
    // every normal return, with no extra assumptions about the implementation.
    let spanned = normalize_clauses(supplied, parameters, true, models)?;
    for (spanned, normalized) in spanned.into_iter().zip(refinement) {
        if !origin.contains(&normalized) {
            inherited.push(spanned);
        }
    }
    Some(inherited)
}

struct ContractScope<'a> {
    types: BTreeMap<&'a str, &'a Type>,
}

impl<'a> ContractScope<'a> {
    fn new(function: &'a Function, postcondition: bool) -> Self {
        let mut types = function
            .params
            .iter()
            .map(|p| (p.name.as_str(), &p.ty))
            .collect::<BTreeMap<_, _>>();
        if postcondition && let Some(result) = &function.ret {
            types.insert("result", result);
        }
        Self { types }
    }

    fn named_type(&self, name: &str) -> Option<&str> {
        let T::Named(path) = &self.types.get(name)?.kind else {
            return None;
        };
        let [name] = path.as_slice() else { return None };
        Some(canonical_name(name))
    }

    fn integer_domain(&self, name: &str) -> Option<Interval> {
        let (sign, bits) = self.named_type(name)?.split_at_checked(1)?;
        let bits = bits.parse::<u32>().ok()?;
        if !matches!(bits, 8 | 16 | 32 | 64) {
            return None;
        }
        match sign {
            "i" => {
                let bound = 1_i128 << (bits - 1);
                Some(Interval {
                    min: -bound,
                    max: bound - 1,
                })
            }
            "u" => Some(Interval {
                min: 0,
                max: (1_i128 << bits) - 1,
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct Interval {
    min: i128,
    max: i128,
}

impl Interval {
    fn intersect(&mut self, other: Self) {
        self.min = self.min.max(other.min);
        self.max = self.max.min(other.max);
    }

    fn implies(self, target: Self) -> bool {
        self.min > self.max || (self.min >= target.min && self.max <= target.max)
    }
}

fn implies(source: &[Expr], target: &[Expr], scope: &ContractScope<'_>) -> bool {
    if source.starts_with(target) {
        return true;
    }
    let mut assumptions = Vec::new();
    let mut goals = Vec::new();
    for expr in source {
        conjuncts(expr, &mut assumptions);
    }
    for expr in target {
        conjuncts(expr, &mut goals);
    }

    let mut bounds: BTreeMap<&str, Interval> = BTreeMap::new();
    for assumption in &assumptions {
        if let Some((name, interval)) = integer_atom(assumption, scope) {
            bounds
                .entry(name)
                .and_modify(|previous| previous.intersect(interval))
                .or_insert(interval);
        }
    }
    goals.iter().all(|goal| {
        matches!(goal.kind, E::Bool(true))
            || assumptions.contains(goal)
            || integer_atom(goal, scope).is_some_and(|(name, interval)| {
                bounds
                    .get(name)
                    .copied()
                    .or_else(|| scope.integer_domain(name))
                    .is_some_and(|known| known.implies(interval))
            })
    })
}

fn conjuncts<'a>(expr: &'a Expr, into: &mut Vec<&'a Expr>) {
    if let E::Binary(BinOp::And, left, right) = &expr.kind {
        conjuncts(left, into);
        conjuncts(right, into);
    } else {
        into.push(expr);
    }
}

fn total_boolean(expr: &Expr, scope: &ContractScope<'_>) -> bool {
    match &expr.kind {
        E::Bool(_) => true,
        E::Path(_) => path_name(expr).and_then(|name| scope.named_type(name)) == Some("bool"),
        E::Unary(UnOp::Not, operand) => total_boolean(operand, scope),
        E::Binary(BinOp::And | BinOp::Or | BinOp::Eq | BinOp::Ne, left, right)
            if total_boolean(left, scope) && total_boolean(right, scope) =>
        {
            true
        }
        _ => integer_atom(expr, scope).is_some(),
    }
}

fn integer_atom<'a>(expr: &'a Expr, scope: &ContractScope<'_>) -> Option<(&'a str, Interval)> {
    let E::Binary(op, left, right) = &expr.kind else {
        return None;
    };
    let (name, literal, op) =
        if let (Some(name), Some(literal)) = (path_name(left), integer_literal(right)) {
            (name, literal, *op)
        } else {
            let reverse = match op {
                BinOp::Eq => BinOp::Eq,
                BinOp::Lt => BinOp::Gt,
                BinOp::Le => BinOp::Ge,
                BinOp::Gt => BinOp::Lt,
                BinOp::Ge => BinOp::Le,
                _ => return None,
            };
            (path_name(right)?, integer_literal(left)?, reverse)
        };
    let mut domain = scope.integer_domain(name)?;
    // Reject out-of-domain literals here even if their mathematical
    // comparison would be implied. Typed Hue would reject such a literal.
    if !(domain.min..=domain.max).contains(&literal) {
        return None;
    }
    let limit = match op {
        BinOp::Eq => Interval {
            min: literal,
            max: literal,
        },
        BinOp::Lt => Interval {
            min: domain.min,
            max: literal - 1,
        },
        BinOp::Le => Interval {
            min: domain.min,
            max: literal,
        },
        BinOp::Gt => Interval {
            min: literal + 1,
            max: domain.max,
        },
        BinOp::Ge => Interval {
            min: literal,
            max: domain.max,
        },
        _ => return None,
    };
    domain.intersect(limit);
    Some((name, domain))
}

fn path_name(expr: &Expr) -> Option<&str> {
    let E::Path(path) = &expr.kind else {
        return None;
    };
    let [name] = path.as_slice() else { return None };
    Some(name)
}

fn integer_literal(expr: &Expr) -> Option<i128> {
    match &expr.kind {
        E::Int(value) => i128::try_from(*value).ok(),
        E::Unary(UnOp::Neg, magnitude) => {
            let E::Int(value) = magnitude.kind else {
                return None;
            };
            // A negative zero literal still requires a signed context. The
            // canonical scalar overlap accepted by this tactic uses positive
            // magnitude for negated literals.
            (value != 0)
                .then(|| i128::try_from(value).ok()?.checked_neg())
                .flatten()
        }
        _ => None,
    }
}

fn normalize_contract(
    expression: &Expr,
    parameters: &BTreeMap<&str, &str>,
    keep_span: bool,
    models: &Models<'_>,
) -> Option<Expr> {
    normalize_scoped(
        expression,
        parameters,
        keep_span,
        &[],
        models,
        Scope::Contract,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Contract,
    ModelDefault,
    ModelImplementation,
}

fn normalize_model_body(function: &Function, models: &Models<'_>, default: bool) -> Option<Expr> {
    let parameters = BTreeMap::from([("self", "self")]);
    let scope = if default {
        Scope::ModelDefault
    } else {
        Scope::ModelImplementation
    };
    normalize_scoped(model_body(function)?, &parameters, true, &[], models, scope)
}

fn normalize_scoped(
    expression: &Expr,
    parameters: &BTreeMap<&str, &str>,
    keep_span: bool,
    binders: &[(&str, String)],
    models: &Models<'_>,
    scope: Scope,
) -> Option<Expr> {
    let recurse =
        |expr| normalize_scoped(expr, parameters, keep_span, binders, models, scope).map(Box::new);
    let bound = |name: &str| binders.iter().rev().any(|(binder, _)| *binder == name);
    let at = |span| if keep_span { span } else { Span::default() };
    let call = |path, arguments| {
        E::Call(
            Box::new(Expr {
                kind: E::Path(path),
                span: at(expression.span),
            }),
            arguments,
            AllocationEffect::Free,
        )
    };
    let kind = match &expression.kind {
        E::Path(path) => {
            let [name] = path.as_slice() else { return None };
            let renamed = binders
                .iter()
                .rev()
                .find(|(original, _)| *original == name)
                .map(|(_, normalized)| normalized.as_str())
                .or_else(|| parameters.get(name.as_str()).copied())?;
            E::Path(vec![renamed.into()])
        }
        E::Int(_) | E::Bool(_) | E::None | E::Char(_) => expression.kind.clone(),
        E::Unary(op @ (UnOp::Not | UnOp::Neg | UnOp::Deref), value) => {
            E::Unary(*op, recurse(value)?)
        }
        E::Unary(UnOp::Addr, value) if matches!(value.kind, E::Unary(UnOp::Deref, _)) => {
            // A model may observe the shared reborrow of a writable receiver.
            E::Unary(UnOp::Addr, recurse(value)?)
        }
        E::IsVariant(value, path) if scope == Scope::ModelImplementation => {
            E::IsVariant(recurse(value)?, path.clone())
        }
        E::Field(base, name, span) if scope != Scope::ModelDefault => E::Field(
            recurse(base)?,
            name.clone(),
            if keep_span { *span } else { Span::default() },
        ),
        E::Binary(
            op @ (BinOp::Eq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::And
            | BinOp::Or
            | BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Rem),
            a,
            b,
        ) => E::Binary(*op, recurse(a)?, recurse(b)?),
        E::Call(target, arguments, AllocationEffect::Free) => {
            let E::Path(path) = &target.kind else {
                return None;
            };
            if matches!(path.as_slice(), [name] if parameters.contains_key(name.as_str()) || bound(name))
            {
                return None;
            }
            if scope==Scope::Contract && path.as_slice()==["Disjoint"] && arguments.len()==4 {
                let arguments=arguments.iter().map(|argument|recurse(argument).map(|value|*value)).collect::<Option<Vec<_>>>()?;
                call(path.clone(),arguments)
            } else if let [name] = path.as_slice()
                && let Some((_, symbol)) = models.get(name.as_str())
            {
                let [receiver] = arguments.as_slice() else {
                    return None;
                };
                call(vec![symbol.clone()], vec![*recurse(receiver)?])
            } else if scope == Scope::ModelImplementation {
                let arguments = arguments
                    .iter()
                    .map(|argument| recurse(argument).map(|expr| *expr))
                    .collect::<Option<Vec<_>>>()?;
                call(path.clone(), arguments)
            } else {
                return None;
            }
        }
        E::Method(receiver, name, arguments, AllocationEffect::Free) if arguments.is_empty() => {
            if matches!(&receiver.kind, E::Path(path)
                if path.as_slice() == ["self"] && !bound("self") && parameters.contains_key("self"))
                && let Some((_, symbol)) = models.get(name.as_str())
            {
                call(vec![symbol.clone()], vec![*recurse(receiver)?])
            } else if matches!(name.as_str(), "len" | "inner") {
                E::Method(
                    recurse(receiver)?,
                    name.clone(),
                    Vec::new(),
                    AllocationEffect::Free,
                )
            } else {
                return None;
            }
        }
        E::Index(receiver, index) => E::Index(recurse(receiver)?, recurse(index)?),
        E::Quantified {
            binder,
            start,
            end,
            predicate,
        } => {
            let mut nested = binders.to_vec();
            // A non-source name prevents accidental capture when a trait
            // parameter is renamed to the spelling of a quantified binder.
            let fresh = format!("<proof binder {}>", nested.len());
            nested.push((binder, fresh.clone()));
            E::Quantified {
                binder: fresh,
                start: recurse(start)?,
                end: recurse(end)?,
                predicate: Box::new(normalize_scoped(
                    predicate, parameters, keep_span, &nested, models, scope,
                )?),
            }
        }
        _ => return None,
    };
    Some(Expr {
        kind,
        span: if keep_span {
            expression.span
        } else {
            Span::default()
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::{self, ItemKind};

    fn refine(source: &str) -> (Vec<Function>, Vec<Diagnostic>) {
        let (module, mut diagnostics) = syntax::parse(0, source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let mut items = module.items.into_iter();
        let declaration = items.next().unwrap();
        let implementation = items.next().unwrap();
        let ItemKind::Trait(trait_decl) = declaration.kind else {
            panic!("expected trait declaration");
        };
        let ItemKind::Impl(implementation_decl) = implementation.kind else {
            panic!("expected trait implementation");
        };
        validate_declaration(&trait_decl, declaration.span, &mut diagnostics, &|_| None);
        let methods = instantiate(
            &trait_decl,
            &implementation_decl,
            &[],
            implementation.span,
            0,
            &mut diagnostics,
            &|_| None,
            &|_| None,
        );
        (
            methods
                .into_iter()
                .map(|(_, method, _, _, _)| method)
                .collect(),
            diagnostics,
        )
    }

    #[test]
    fn inherited_checks_survive_variance_and_all_narrower_guarantees_are_kept() {
        let (methods, diagnostics) = refine(
            r"
            trait Positive {
                #[requires(n > 5 && n < 20)]
                #[ensures(result >= 0)]
                fn get(n: i32) -> i32;
            }
            impl Positive for i32 {
                #[requires(0 <= value)]
                #[ensures(result > 4 && result < 20)]
                fn get(value: i32) -> i32 { value }
            }
        ",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let method = &methods[0];
        let E::Binary(BinOp::And, left, _) = &method.requires[0].kind else {
            panic!("expected inherited requirement");
        };
        let E::Binary(BinOp::Gt, operand, _) = &left.kind else {
            panic!("expected inherited bound");
        };
        assert_eq!(path_name(operand), Some("value"));
        assert_eq!(method.ensures.len(), 2);
        assert!(matches!(method.ensures[0].kind, E::Binary(BinOp::Ge, ..)));
        assert!(matches!(method.ensures[1].kind, E::Binary(BinOp::And, ..)));
    }

    #[test]
    fn stronger_requirements_and_weaker_guarantees_are_rejected_separately() {
        for (requires, ensures, missing) in [
            ("n > 5", "result > 0", "requirements"),
            ("n >= 5", "result >= 0", "guarantees"),
        ] {
            let source = format!(
                r"
                trait Positive {{
                    #[requires(n >= 5)]
                    #[ensures(result > 0)]
                    fn get(n: i32) -> i32;
                }}
                impl Positive for i32 {{
                    #[requires({requires})]
                    #[ensures({ensures})]
                    fn get(n: i32) -> i32 {{ n }}
                }}
            "
            );
            let (methods, diagnostics) = refine(&source);
            assert!(methods.is_empty());
            assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
            assert_eq!(diagnostics[0].status.as_deref(), Some("UNPROVEN"));
            assert_eq!(diagnostics[0].required.len(), 1);
            assert!(diagnostics[0].required[0].contains(missing));
        }
    }

    #[test]
    fn erased_refinements_require_defined_and_well_typed_predicates() {
        for (signature, inherited, requirement) in [
            ("i: u8", "#[requires(i > 0)]", "i >= -0"),
            ("i: u8", "#[requires(i > 0)]", "i < 256"),
            (
                "items: &[i32], i: usize",
                "#[requires(i < items.len())] #[requires(items[i] > 0)]",
                "items[i] > 0",
            ),
        ] {
            let source = format!(
                r"
                trait Positive {{
                    {inherited}
                    fn get({signature}) -> i32;
                }}
                impl Positive for i32 {{
                    #[requires({requirement})]
                    fn get({signature}) -> i32 {{ 1 }}
                }}
            "
            );
            let (methods, diagnostics) = refine(&source);
            assert!(methods.is_empty(), "{requirement}");
            assert_eq!(diagnostics[0].code, "HUE-R010");
            assert!(diagnostics[0].related.len() >= 3);
        }
    }

    #[test]
    fn inherited_quantifiers_rename_binders_without_capturing_parameters() {
        let (methods, diagnostics) = refine(
            r"
            trait Predicate {
                #[ensures(for j in 0..limit { j < limit })]
                fn check(limit: usize);
            }
            impl Predicate for i32 {
                #[ensures(for index in 0..j { index < j })]
                fn check(j: usize) {}
            }
        ",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(methods[0].ensures.len(), 1);
        let E::Quantified {
            binder,
            end,
            predicate,
            ..
        } = &methods[0].ensures[0].kind
        else {
            panic!("expected inherited quantifier");
        };
        let E::Binary(BinOp::Lt, left, right) = &predicate.kind else {
            panic!("expected quantified predicate");
        };
        assert_eq!(path_name(end), Some("j"));
        assert_eq!(path_name(right), Some("j"));
        assert_ne!(binder, "j");
        assert_eq!(path_name(left), Some(binder.as_str()));
    }
}
