//! Explicit value parameters are lowered before type checking. Every instance
//! uses the same normal generic inference, contracts and verifier as a function.
use super::*;
use crate::syntax::{
    Block, Expr, ExprKind as E, ForBinding, MatchPattern, Stmt, StmtKind as S, Type, TypeKind as T,
};
use crate::traits::{self, Node};

/// Identity survives a resolver replay, independent of transient module IDs.
#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct Request {
    module: PathBuf,
    qualified: String,
    name: String,
    values: Vec<usize>,
    pub(super) bound:Option<associated::Demand>,
}

impl Request {
    pub(crate) fn is_bound_demand(&self)->bool{self.bound.is_some()}
    pub(super) fn bound(demand:associated::Demand)->Self {
        Self{module:PathBuf::new(),qualified:String::new(),name:String::new(),values:Vec::new(),bound:Some(demand)}
    }
    pub(super) fn capacity_method(module:PathBuf,qualified:String,receiver:&str,method:&str,capacity:usize)->Self{
        Self{module,qualified,name:format!("@capacity_method:{receiver}::{method}"),values:vec![capacity],bound:None}
    }
}

impl Project {
    pub(crate) fn is_value_function(&self, module: usize, path: &[String]) -> bool {
        matches!(self.lookup(module, path), Ok((Target::ValueFunction(_), _)))
    }

    pub(crate) fn infer_value_extent(
        &self,
        module: usize,
        path: &[String],
        actual: &[Option<crate::ir::Type>],
    ) -> Result<Vec<usize>, String> {
        let (Target::ValueFunction(id), _) = self.lookup(module, path)? else {
            return Err("not a value function".into());
        };
        let entry=&self.value_functions[id].entry;
        let f = &entry.function;
        let capacity_of=|path:&[String], actual:&crate::ir::Record| -> Option<usize> {
            let base=self.lookup_record(entry.module,path).ok()?;
            self.capacity_records.range((base,0)..=(base,usize::MAX)).find_map(|(&(_,capacity),&instance)| {
                let instance=&self.records[instance];
                (instance.module==actual.module
                    && format!("{}::{}",self.qualified_module(instance.module),instance.declaration.name)==actual.name)
                    .then_some(capacity)
            })
        };
        let same_record=|path:&[String], actual:&crate::ir::Record| -> bool {
            let Ok(id)=self.lookup_record(entry.module,path) else {return false;};
            let record=&self.records[id];
            record.module==actual.module
                && format!("{}::{}",self.qualified_module(record.module),record.declaration.name)==actual.name
        };
        fn bind(names:&[String], values:&mut [Option<usize>], param:&str, n:usize) -> Result<(),String> {
            let Some(index)=names.iter().position(|name| name==param) else { return Ok(()); };
            if let Some(old)=values[index] && old!=n {
                return Err(format!("conflicting inferred extents {old} and {n} for '{param}'"));
            }
            values[index]=Some(n);
            Ok(())
        }
        fn infer<'a>(
            ty: &'a Type,
            actual: &crate::ir::Type,
            names: &[String],
            values: &mut [Option<usize>],
            equations: &mut Vec<(&'a Expr, usize)>,
            capacity_of: &impl Fn(&[String],&crate::ir::Record)->Option<usize>,
            same_record: &impl Fn(&[String],&crate::ir::Record)->bool,
        ) -> Result<(), String> {
            use crate::ir::Type as I;
            match (&ty.kind, actual) {
                (T::ArrayParam(inner, p), I::Inline(a, n)) => {
                    bind(names,values,p,*n)?;
                    infer(inner, a, names, values, equations, capacity_of, same_record)
                }
                (T::ArrayExtent(inner, extent), I::Inline(a, n)) => {
                    equations.push((extent, *n));
                    infer(inner, a, names, values, equations, capacity_of, same_record)
                }
                (T::InlineArray(inner, _), I::Inline(a, _))
                | (T::Pointer { inner, .. }, I::Ptr { inner: a, .. }) => {
                    infer(inner, a, names, values, equations, capacity_of, same_record)
                }
                (T::CapacityExpression(path,payload,extent), I::Record(record)) => {
                    let Some(capacity)=capacity_of(path,record) else { return Ok(()); };
                    if let E::Path(p)=&extent.kind
                        && let [param]=p.as_slice()
                        && names.contains(param) {
                        bind(names,values,param,capacity)?;
                    } else {
                        equations.push((extent,capacity));
                    }
                    if payload.len()==record.type_args.len(){
                        for (ty,actual) in payload.iter().zip(&record.type_args){infer(ty,actual,names,values,equations,capacity_of,same_record)?;}
                    }
                    Ok(())
                }
                (T::CapacityGeneric(path,payload,expected), I::Record(record)) => {
                    if capacity_of(path,record)==Some(*expected) && payload.len()==record.type_args.len() {
                        for (ty,actual) in payload.iter().zip(&record.type_args){infer(ty,actual,names,values,equations,capacity_of,same_record)?;}
                    }
                    Ok(())
                }
                (T::Generic(path,args),I::Record(record)) if same_record(path,record)
                    && args.len()==record.type_args.len() => {
                    for (arg,actual_arg) in args.iter().zip(&record.type_args) {
                        infer(arg,actual_arg,names,values,equations,capacity_of,same_record)?;
                    }
                    Ok(())
                }
                (T::Option(inner),I::Option(actual))=>infer(inner,actual,names,values,equations,capacity_of,same_record),
                _ => Ok(()),
            }
        }
        if f.value_params.len() > 8 {
            return Err("too many compile-time value parameters".into());
        }
        let mut values = vec![None; f.value_params.len()];
        let mut equations = Vec::new();
        for (parameter, actual) in f.params.iter().zip(actual) {
            if let Some(actual) = actual {
                infer(
                    &parameter.ty,
                    actual,
                    &f.value_params,
                    &mut values,
                    &mut equations,
                    &capacity_of,
                    &same_record,
                )?;
            }
        }
        // Infer only uniquely determined values. Decompose independent equations
        // after direct shape inference, then intersect their finite legal domains.
        // Never guess a solution to a coupled multi-variable equation.
        fn dependencies(
            expr: &Expr,
            names: &[String],
            mask: &mut u8,
            nodes: &mut usize,
        ) -> Result<(), String> {
            *nodes += 1;
            if *nodes > 64 {
                return Err("computed extent inference expression exceeds budget; specify value arguments explicitly".into());
            }
            match &expr.kind {
                E::Int(_) => Ok(()),
                E::Path(p) if p.len() == 1 => {
                    let index = names
                        .iter()
                        .position(|name| name == &p[0])
                        .ok_or_else(|| format!("unbound computed extent '{}'", p[0]))?;
                    *mask |= 1 << index;
                    Ok(())
                }
                E::Binary(_, a, b) => {
                    dependencies(a, names, mask, nodes)?;
                    dependencies(b, names, mask, nodes)
                }
                _ => Err("unsupported computed extent expression".into()),
            }
        }
        if equations.len() > 32 {
            return Err("computed extent inference exceeds equation budget; specify value arguments explicitly".into());
        }
        let constraints = equations
            .into_iter()
            .map(|(expr, size)| {
                let mut mask = 0;
                dependencies(expr, &f.value_params, &mut mask, &mut 0)?;
                Ok((expr, size, mask))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut work = 0usize;
        loop {
            let known = values.iter().enumerate().fold(0u8, |mask, (index, value)| {
                if value.is_some() {
                    mask | (1 << index)
                } else {
                    mask
                }
            });
            let mut bindings = f
                .value_params
                .iter()
                .zip(&values)
                .filter_map(|(name, value)| value.map(|n| (name.as_str(), n)))
                .collect::<Vec<_>>();
            for (expr, size, deps) in &constraints {
                if deps & !known == 0 && syntax::computed_extent_with(expr, &bindings) != Ok(*size)
                {
                    return Err(format!(
                        "computed extent does not match inferred argument shape {size}"
                    ));
                }
            }
            let mut progress = false;
            for index in 0..values.len() {
                if known & (1 << index) != 0 {
                    continue;
                }
                let relevant = constraints
                    .iter()
                    .filter(|(_, _, deps)| deps & !known == 1 << index)
                    .collect::<Vec<_>>();
                if relevant.is_empty() {
                    continue;
                }
                work += relevant.len() * 4096;
                if work > 262144 {
                    return Err("computed extent inference exceeds search budget; specify value arguments explicitly".into());
                }
                let mut unique = None;
                let name = f.value_params[index].as_str();
                bindings.push((name, 0));
                for n in 1..=4096 {
                    bindings.last_mut().unwrap().1 = n;
                    if relevant.iter().all(|(expr, size, _)| {
                        syntax::computed_extent_with(expr, &bindings) == Ok(*size)
                    }) {
                        if unique.is_some() {
                            unique = None;
                            break;
                        }
                        unique = Some(n);
                    }
                }
                bindings.pop();
                if let Some(n) = unique {
                    values[index] = Some(n);
                    progress = true;
                }
            }
            if !progress {
                break;
            }
        }
        f.value_params.iter().zip(values).map(|(name,value)| {
            let n=value.ok_or_else(||format!("cannot infer compile-time value '{name}' from argument shapes; specify value arguments explicitly"))?;
            if !(1..=4096).contains(&n) {
                return Err("inferred value exceeds the 1..4096 extent budget".into());
            }
            Ok(n)
        }).collect()
    }

    pub(crate) fn request_value_instance(
        &self,
        module: usize,
        path: &[String],
        values: Vec<usize>,
    ) {
        let Ok((Target::ValueFunction(id), _)) = self.lookup(module, path) else {
            return;
        };
        let entry = &self.value_functions[id].entry;
        let request = Request {
            module: self.modules[entry.module].path.clone(),
            qualified: self.qualified_module(entry.module),
            name: entry.function.name.clone(),
            values,
            bound:None,
        };
        self.value_requests
            .lock()
            .expect("value worklist")
            .insert(request);
    }
    pub(crate) fn take_value_requests(&self) -> std::collections::BTreeSet<Request> {
        std::mem::take(&mut *self.value_requests.lock().expect("value worklist"))
    }
}

pub(super) fn capacity_type(mut path: Vec<String>, payload: Vec<Type>, capacity:usize) -> T {
    if !payload.is_empty() { T::CapacityGeneric(path,payload,capacity) } else {
        path.push(syntax::value_member(&[capacity]));
        T::Named(path)
    }
}

pub(super) fn seed_requests(
    loader: &mut Loader<'_>,
    requests: Option<&std::collections::BTreeSet<Request>>,
) {
    let Some(requests) = requests else {
        return;
    };
    for template in &loader.project.value_functions {
        let entry = &template.entry;
        for request in requests {
            if request.bound.is_none() && request.module == loader.project.modules[entry.module].path
                && request.qualified == loader.project.qualified_module(entry.module)
                && request.name == entry.function.name
                && !template.instances.contains_key(&request.values)
            {
                loader.capacity_uses.push((
                    entry.module,
                    syntax::CapacityUse {
                        path: vec!["self".into(), request.name.clone()],
                        values: request.values.clone(),
                        span: entry.span,
                    },
                ));
            }
        }
    }
}

#[derive(Debug)]
pub(super) struct Template {
    pub(super) entry: FunctionEntry,
    pub(super) instances: BTreeMap<Vec<usize>, usize>,
}

pub(super) fn shadows(block: &Block, name: &str) -> bool {
    block.stmts.iter().any(|stmt| match &stmt.kind {
        S::Let { name: n, .. } | S::UncheckedRead { name: n, .. } => n == name,
        S::LetDestructure { pattern, .. } => pattern.bindings().any(|n| n == name),
        S::For { binding, body, .. } => {
            (match binding {
                ForBinding::Name(n) => n == name,
                ForBinding::Product(p) => p.bindings().any(|n| n == name),
            }) || shadows(body, name)
        }
        S::ForRange { name: n, body, .. } | S::ForFields { name: n, body, .. } => {
            n == name || shadows(body, name)
        }
        S::While { body, .. } | S::Loop { body, .. } => shadows(body, name),
        _ => false,
    })
}

pub(super) fn expr_shadows(expr: &Expr, name: &str) -> bool {
    match &expr.kind {
        E::Block(b) | E::ComptimeBlock(b) => shadows(b, name),
        E::If { then_block, .. } => shadows(then_block, name),
        E::Quantified { binder, .. } => binder == name,
        E::ArrowClosure { params, .. } => params.iter().any(|param| param.name==name),
        E::Match(_, arms) => arms.iter().any(|arm| match &arm.pattern {
            MatchPattern::Some(n) => n == name,
            MatchPattern::Variant { payload, .. } => payload.bindings().any(|n| n == name),
            _ => false,
        }),
        _ => false,
    }
}

pub(super) fn specialize(loader: &mut Loader<'_>) {
    if loader.capacity_uses.is_empty() || !loader.diagnostics.is_empty() {
        return;
    }
    let mut repeated = 0usize;
    let mut count = loader
        .project
        .value_functions
        .iter()
        .map(|t| t.instances.len())
        .sum::<usize>();
    loop {
        let mut pending = BTreeMap::new();
        for (caller, site) in std::mem::take(&mut loader.capacity_uses) {
            if let Ok((Target::ValueFunction(id), _)) = loader.project.lookup(caller, &site.path) {
                pending.entry((id, site.values)).or_insert(site.span);
            } else {
                loader.capacity_uses.push((caller, site));
            }
        }
        if pending.is_empty() || !loader.diagnostics.is_empty() {
            break;
        }
        for ((id, values), site) in pending {
            if loader.project.value_functions[id]
                .instances
                .contains_key(&values)
            {
                continue;
            }
            count += 1;
            if count > 256 || values.iter().any(|n| !(1..=4096).contains(n)) {
                loader.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "value specialization exceeds the 256 instance or 1..4096 extent budget",
                    site,
                ));
                continue;
            }
            let mut entry = loader.project.value_functions[id].entry.clone();
            let names = std::mem::take(&mut entry.function.value_params);
            if names.len() != values.len() {
                loader.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    format!(
                        "expected {} compile-time value arguments, found {}",
                        names.len(),
                        values.len()
                    ),
                    site,
                ));
                continue;
            }
            let bindings = names
                .iter()
                .map(String::as_str)
                .zip(values.iter().copied())
                .collect::<Vec<_>>();
            let errors = loader.diagnostics.len();
            if names.iter().any(|name| shadows(&entry.function.body, name)) {
                loader.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "a local cannot shadow a compile-time value parameter",
                    entry.function.header,
                ));
            }
            // Contract expressions cannot use a body local. Lower the parameter to
            // an integer constant in clauses before processing the body separately.
            let body = std::mem::replace(
                &mut entry.function.body,
                Arc::new(Block {
                    stmts: vec![],
                    tail: None,
                    span: entry.function.header,
                }),
            );
            let contract = std::cell::Cell::new(true);
            let mut rewrite = |node: Node<'_>| match node {
                Node::Ty(t) => {
                    if let T::CapacityExpression(path,payload,extent)=&t.kind {
                        match syntax::computed_extent_with(extent,&bindings) {
                            Ok(capacity)=>{
                                loader.capacity_uses.push((entry.module,syntax::CapacityUse{path:path.clone(),values:vec![capacity],span:t.span}));
                                t.kind=capacity_type(path.clone(),payload.clone(),capacity);
                            }
                            Err(message)=>{
                                loader.diagnostics.push(Diagnostic::error("HUE-R009",message,t.span));
                                t.kind=T::Error;
                            }
                        }
                        return;
                    }
                    let result = match &t.kind {
                        T::ArrayParam(inner, param) => bindings
                            .iter()
                            .find(|(name, _)| *name == param)
                            .map(|(_, n)| Ok((inner.clone(), *n))),
                        T::ArrayExtent(inner, extent) => Some(
                            syntax::computed_extent_with(extent, &bindings)
                                .map(|len| (inner.clone(), len)),
                        ),
                        _ => None,
                    };
                    if let Some(result) = result {
                        match result {
                            Ok((inner, len)) => t.kind = T::InlineArray(inner, len),
                            Err(message) => {
                                loader
                                    .diagnostics
                                    .push(Diagnostic::error("HUE-R009", message, t.span));
                                t.kind = T::Error;
                            }
                        }
                    }
                }
                Node::Expr(e) => {
                    if names.iter().any(|name| expr_shadows(e, name)) {
                        loader.diagnostics.push(Diagnostic::error(
                            "HUE-R009",
                            "a binding cannot shadow a compile-time value parameter",
                            e.span,
                        ));
                    }
                    if contract.get()
                        && let E::Path(p) = &e.kind
                        && let [param] = p.as_slice()
                        && let Some((_, n)) = bindings.iter().find(|(name, _)| *name == param)
                    {
                        e.kind = E::Int(*n as u128);
                    }
                    if let E::ValuePath { path, arguments } = &e.kind {
                        if loader.project.lookup_function(entry.module,path).is_ok()
                            && let Some(types)=syntax::bare_type_arguments(arguments)
                        {
                            e.kind=E::MixedValuePath{path:path.clone(),types,arguments:Vec::new(),member:None,method_types:Vec::new()};
                            return;
                        }
                        let resolved = arguments
                            .iter()
                            .map(|arg| syntax::computed_extent_with(arg, &bindings))
                            .collect::<Result<Vec<_>, _>>();
                        match resolved {
                            Ok(values) => {
                                let mut selected = path.clone();
                                selected.push(syntax::value_member(&values));
                                loader.capacity_uses.push((
                                    entry.module,
                                    syntax::CapacityUse {
                                        path: path.clone(),
                                        values,
                                        span: e.span,
                                    },
                                ));
                                e.kind = E::Path(selected);
                            }
                            Err(message) => {
                                loader
                                    .diagnostics
                                    .push(Diagnostic::error("HUE-R009", message, e.span));
                                e.kind = E::Error;
                            }
                        }
                    }
                    if let E::MixedValuePath { path, types, arguments, member, method_types } = &e.kind
                        && !arguments.is_empty() {
                        let resolved=arguments.iter().map(|arg|syntax::computed_extent_with(arg,&bindings)).collect::<Result<Vec<_>,_>>();
                        match resolved {
                            Ok(values)=>{
                                let mut selected=path.clone(); selected.push(syntax::value_member(&values));
                                loader.capacity_uses.push((entry.module,syntax::CapacityUse{path:path.clone(),values,span:e.span}));
                                e.kind=if let Some(method)=member{
                                    E::TraitMethodPath(syntax::TraitMethodPath{
                                        trait_path:selected,arguments:types.clone(),target:None,method:method.clone(),method_types:method_types.clone(),
                                    })
                                }else{
                                    E::MixedValuePath{path:selected,types:types.clone(),arguments:Vec::new(),member:None,method_types:Vec::new()}
                                };
                            }
                            Err(message)=>{loader.diagnostics.push(Diagnostic::error("HUE-R009",message,e.span));e.kind=E::Error;}
                        }
                    }
                    if let E::RepeatLocal(local, expr) = &e.kind {
                        match syntax::computed_extent_with(expr, &bindings) {
                            Ok(len) if repeated.saturating_add(len) <= 65536 => {
                                repeated += len;
                                e.kind = E::Array(vec![
                                    Expr {
                                        kind: E::Path(vec![local.clone()]),
                                        span: e.span
                                    };
                                    len
                                ]);
                            }
                            Ok(_) => {
                                loader.diagnostics.push(Diagnostic::error(
                                    "HUE-R009",
                                    "value specialization exceeds repeated-local budget",
                                    e.span,
                                ));
                                e.kind = E::Error;
                            }
                            Err(message) => {
                                loader
                                    .diagnostics
                                    .push(Diagnostic::error("HUE-R009", message, expr.span));
                                e.kind = E::Error;
                            }
                        }
                    }
                }
            };
            traits::visit_function(&mut entry.function, &mut rewrite);
            // Reuse ordinary lexical binding and proof semantics inside the body.
            contract.set(false);
            entry.function.body = body;
            let header = entry.function.header;
            traits::visit_block(Arc::make_mut(&mut entry.function.body), &mut rewrite);
            drop(rewrite);
            if loader.diagnostics.len() != errors {
                continue;
            }
            Arc::make_mut(&mut entry.function.body).stmts.splice(
                0..0,
                names
                    .into_iter()
                    .zip(values.iter().copied())
                    .map(|(name, n)| Stmt {
                        span: header,
                        kind: S::Let {
                            name,
                            mutable: false,
                            ty: Some(Type {
                                span: header,
                                kind: T::Named(vec!["usize".into()]),
                            }),
                            init: Some(Expr {
                                span: header,
                                kind: E::Int(n as u128),
                            }),
                        },
                    }),
            );
            entry.function.name =
                format!("{}::{}", entry.function.name, syntax::value_member(&values));
            let index = loader.project.functions.len();
            loader.project.functions.push(entry);
            loader.project.value_functions[id]
                .instances
                .insert(values, index);
        }
    }
}
