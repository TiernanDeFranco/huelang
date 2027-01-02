use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::diag::{Diagnostic, Related, Span};
use crate::syntax::{FunctionKind, InherentImplDecl, Type, TypeKind, Visibility};
use crate::traits;

use super::{BoundFunction, FunctionEntry, Loader, Project, ValueRequest};

/// The ordinary function signatures retain full receiver types. The registry
/// indexes their nominal identities and checks overlap of receiver arguments.
#[derive(Debug, Default)]
pub(super) struct Methods {
    by_receiver: BTreeMap<String, BTreeMap<String, Vec<Method>>>,
    capacity_instances: HashSet<(usize,Span,Span,String,usize)>,
    pending_capacity: BTreeMap<(String,String), Vec<PendingMethod>>,
    capacity_generated_methods: usize,
    capacity_repeated: usize,
    bound: BTreeMap<(String,String), Vec<BoundMethod>>,
}

#[derive(Debug)]
struct PendingMethod{
    request:ValueRequest,
    associated:bool,
    head:Head,
    module:usize,
    visibility:Visibility,
    span:Span,
}

#[derive(Debug)]
struct BoundMethod {
    head:Head, template:usize, module:usize, visibility:Visibility, declared:Visibility, span:Span, associated:bool,
}

#[derive(Debug)]
struct Method {
    head: Head,
    function: usize,
    associated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Head {
    record: usize,
    args: Vec<Argument>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Argument {
    Parameter(usize),
    Concrete(String),
}

impl Head {
    fn overlaps(&self, other: &Self) -> bool {
        self.record == other.record
            && self
                .args
                .iter()
                .zip(&other.args)
                .all(|(left, right)| match (left, right) {
                    (Argument::Concrete(left), Argument::Concrete(right)) => left == right,
                    _ => true,
                })
    }

    fn display(&self, name: &str, generics: &[String]) -> String {
        if self.args.is_empty() {
            return name.to_owned();
        }
        let args = self
            .args
            .iter()
            .map(|arg| match arg {
                Argument::Parameter(index) => generics[*index].as_str(),
                Argument::Concrete(name) => name.as_str(),
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("{name}<{args}>")
    }
}

fn resolve_head(
    project: &Project,
    module: usize,
    target: &Type,
    generics: &[String],
) -> Result<Head, Diagnostic> {
    let error = |message| Diagnostic::error("HUE-R009", message, target.span);
    let specialized;
    let (path, args) = if let TypeKind::CapacityGeneric(path, payload, capacity) = &target.kind {
        specialized = {
            let mut path=path.clone();
            path.push(crate::syntax::value_member(&[*capacity]));
            path
        };
        (specialized.as_slice(),payload.as_slice())
    } else {
        traits::trait_reference(target)
            .ok_or_else(|| error("an inherent implementation needs a concrete nominal receiver type".into()))?
    };
    let record = project.lookup_record(module, path).map_err(error)?;
    let declaration = &project.records[record].declaration;
    if declaration.capacity_param.is_some() {
        return Err(error("an inherent implementation requires a concrete capacity".into()));
    }
    let arity = declaration.generics.len();
    if args.len() != arity {
        return Err(error(format!(
            "inherent receiver '{}' expects {arity} type argument(s), found {}",
            declaration.name,
            args.len(),
        )));
    }
    let mut seen = BTreeSet::new();
    let mut head = Vec::with_capacity(args.len());
    for argument in args {
        if let TypeKind::Named(path) = &argument.kind
            && let [name] = path.as_slice()
            && let Some(index) = generics.iter().position(|parameter| parameter == name)
        {
            if !seen.insert(index) {
                return Err(Diagnostic::error(
                    "HUE-R009",
                    format!("inherent receiver parameter '{name}' must appear exactly once"),
                    argument.span,
                ));
            }
            head.push(Argument::Parameter(index));
        } else {
            let key = traits::concrete_type_key(argument, &|path| project.record_key(module, path))
                .ok_or_else(|| {
                    Diagnostic::error(
                        "HUE-R009",
                        "receiver arguments need a concrete type or a direct implementation parameter",
                        argument.span,
                    )
                })?;
            head.push(Argument::Concrete(key));
        }
    }
    if let Some((_, name)) = generics
        .iter()
        .enumerate()
        .find(|(index, _)| !seen.contains(index))
    {
        return Err(error(format!(
            "implementation parameter '{name}' must occur directly in the receiver type",
        )));
    }
    Ok(Head { record, args: head })
}

impl Project {
    // Discover the one bound parameter of an explicitly selected nominal
    // method. This is only a demand hint; ordinary semantic dispatch and
    // coherence still validate the actual method selection.
    pub(super) fn inherent_trait_demands(
        &self, module:usize, receiver:&Type, method:&str, associated:bool
    )->Vec<(usize,Type)> {
        let Ok(actual)=resolve_head(self,module,receiver,&[]) else{return Vec::new();};
        let payload=match &receiver.kind {
            TypeKind::Generic(_,types)|TypeKind::CapacityGeneric(_,types,_)=>types,
            _=>return Vec::new(),
        };
        let record=&self.records[actual.record];
        let name=format!("{}::{}",self.qualified_module(record.module),record.declaration.name);
        self.inherent_methods.bound.get(&(name,method.to_owned())).into_iter().flatten()
            .filter_map(|entry|{
                if entry.associated!=associated || !entry.head.overlaps(&actual) || !self.visible(module,entry.module,entry.visibility){return None;}
                let bound=&self.bound_functions[entry.template];
                let (path,args)=bound.function.trait_bound.as_ref().and_then(traits::trait_reference)?;
                if !args.is_empty(){return None;}
                let (super::Target::Trait(id),_)=self.lookup(bound.module,path).ok()? else{return None;};
                let index=entry.head.args.iter().position(|arg|matches!(arg,Argument::Parameter(0)))?;
                Some((id,payload.get(index)?.clone()))
            }).collect()
    }

    pub(crate) fn request_capacity_method(&self,caller:usize,owner:&str,actual:&[crate::ir::Type],method:&str,associated:bool){
        if self.inherent_methods.pending_capacity.is_empty(){return;}
        if let Some(requests)=self.inherent_methods.pending_capacity.get(&(owner.to_owned(),method.to_owned())){
            let keys=actual.iter().map(traits::typed_type_key).collect::<Vec<_>>();
            let selected=requests.iter().filter(|p|p.associated==associated&&self.visible(caller,p.module,p.visibility)&&p.head.args.len()==keys.len()&&p.head.args.iter().zip(&keys).all(|(arg,key)|match arg{Argument::Parameter(_)=>true,Argument::Concrete(expected)=>key.as_ref()==Some(expected)}));
            self.value_requests.lock().expect("value worklist").extend(selected.map(|p|p.request.clone()));
        }
    }
    /// Candidate functions for an exact receiver template, in declaration order.
    /// Callers check the candidate's receiver arguments and visibility.
    pub(crate) fn inherent_methods<'a>(
        &'a self,
        receiver_template_name: &str,
        method: &str,
    ) -> impl Iterator<Item = usize> + use<'a> {
        self.inherent_methods
            .by_receiver
            .get(receiver_template_name)
            .and_then(|methods| methods.get(method))
            .into_iter()
            .flatten()
            .filter(|method| !method.associated)
            .map(|method| method.function)
    }
    pub(crate) fn has_bound_inherent(&self, receiver: &str, arguments: &[crate::ir::Type], method: &str) -> bool {
        if self.inherent_methods.bound.is_empty(){return false;}
        let Some(entries)=self.inherent_methods.bound.get(&(receiver.to_owned(),method.to_owned())) else {return false;};
        let keys=arguments.iter().map(traits::typed_type_key).collect::<Vec<_>>();
        entries.iter().any(|entry| {
            !entry.associated && entry.head.args.len()==keys.len() && entry.head.args.iter().zip(&keys).all(|(a,k)|match a {
                Argument::Parameter(_)=>true,Argument::Concrete(t)=>k.as_ref()==Some(t),
            })
        })
    }
    /// Resolve an explicit type-qualified associated call. The same selector
    /// is replayed when checking cached bodies; the permutation preserves
    /// implementation parameter order rather than source receiver order.
    pub(crate) fn inherent_generic_associated(
        &self, module:usize, caller:usize, path:&crate::syntax::TraitMethodPath, actual:&[crate::ir::Type],
    )->Result<(usize,Vec<usize>),String>{
        if path.target.is_some(){return Err("unexpected nested associated selector".into());}
        let record=self.lookup_record(module,&path.trait_path)?;
        let entry=&self.records[record];
        if entry.declaration.generics.is_empty() || path.arguments.len()!=entry.declaration.generics.len() || actual.len()!=path.arguments.len()
            || entry.declaration.capacity_param.is_some() || self.enums.contains_key(&record)
        {return Err("associated call requires the record's exact explicit type arguments".into());}
        let owner=format!("{}::{}",self.qualified_module(entry.module),entry.declaration.name);
        self.request_capacity_method(module,&owner,actual,&path.method,true);
        let methods=self.inherent_methods.by_receiver.get(&owner).and_then(|ms|ms.get(&path.method))
            .ok_or_else(||format!("record has no associated function '{}'",path.method))?;
        let keys=actual.iter().map(traits::typed_type_key).collect::<Vec<_>>();
        let candidates=methods.iter().filter(|m|m.associated && m.head.record==record
            && m.head.args.len()==actual.len()
            && m.head.args.iter().zip(&keys).all(|(arg,key)|match arg {
                Argument::Parameter(_)=>true,
                Argument::Concrete(expected)=>key.as_ref()==Some(expected),
            })).collect::<Vec<_>>();
        let mut visible=candidates.iter().copied().filter(|m|self.method_denial(module,m.function).is_none()).collect::<Vec<_>>();
        if visible.is_empty(){
            if let Some(reason)=candidates.iter().find_map(|m|self.method_denial(module,m.function)){return Err(reason.into());}
            return Err(format!("record has no matching associated function or visible trait witness '{}'",path.method));
        }
        let method=if visible.iter().all(|m|self.functions[m.function].bound_instance.is_some()) {
            let forward=self.functions[caller].bound_instance.as_ref().filter(|i|i.secondary.is_none()).map(|i|i.implementation);
            let selected=self.choose_bound_instance(module,visible.iter().map(|m|m.function),forward)
                .map_err(|_|format!("ambiguous associated trait witness '{}'",path.method))?
                .ok_or_else(||format!("no visible trait witness for associated function '{}'",path.method))?;
            visible.into_iter().find(|m|m.function==selected).expect("selected associated witness")
        }else{
            if visible.len()!=1{return Err(format!("ambiguous associated function '{}'",path.method));}
            visible.pop().expect("associated candidate")
        };
        let mut permutation=vec![0;method.head.args.iter().filter(|arg|matches!(arg,Argument::Parameter(_))).count()];
        for (index,arg) in method.head.args.iter().enumerate(){
            if let Argument::Parameter(parameter)=arg {permutation[*parameter]=index;}
        }
        Ok((method.function,permutation))
    }

    pub(super) fn inherent_associated_function(&self, caller:usize, record: usize, name: &str) -> Option<usize> {
        let entry = &self.records[record];
        let owner = format!("{}::{}", self.qualified_module(entry.module), entry.declaration.name);
        self.request_capacity_method(caller,&owner,&[],name,true);
        self.inherent_methods.by_receiver.get(&owner)?.get(name)?
            .iter().find(|method| method.associated && method.head.record == record && method.head.args.is_empty())
            .map(|method| method.function)
    }
}

impl Loader<'_> {
    /// Register only verified concrete witness specializations; the original
    /// bounded declaration stays in the registry for overlap and refusal.
    pub(super) fn publish_bound_inherent_methods(&mut self) {
        for ((name,method),entries) in &self.project.inherent_methods.bound {
            for entry in entries {
                for (key,ids) in &self.project.bound_functions[entry.template].instances {
                    for &id in ids {
                        self.project.declared_method_visibility.insert(id,entry.declared);
                        self.project.method_visibility.insert(id,(entry.module,entry.visibility));
                        let mut head=entry.head.clone();
                        // The first interface-bound parameter has already been
                        // specialized by the witness. Keep the remaining selector
                        // arguments in their declaration order (even if reordered in the receiver).
                        if entry.associated { for arg in &mut head.args {
                            if let Argument::Parameter(n)=arg {
                                if *n==0 {*arg=Argument::Concrete(key.clone());}else{*n-=1;}
                            }
                        }}
                        self.project.inherent_methods.by_receiver.entry(name.clone()).or_default().entry(method.clone()).or_default().push(Method{head,function:id,associated:entry.associated});
                    }
                }
            }
        }
    }
    pub(super) fn resolve_inherent_impls(&mut self,requests:Option<&BTreeSet<ValueRequest>>) {
        // Materializing a selected dependent method may introduce another receiver
        // type. Register its ordinary methods without eagerly expanding its grow
        // methods. All newly generated record instances already obey the global
        // capacity-instance budget.
        loop {
            let previous=self.project.capacity_records.len();
            for (module, block_visibility, implementation) in std::mem::take(&mut self.inherent_impls) {
                // Provider resolution already consumed every selected
                // provider impl. Reject this member before capacity
                // specialization can silently skip an uninstantiated impl.
                if let Some(binding)=implementation.native_bindings.first() {
                    self.diagnostics.push(Diagnostic::error("HUE-R017","use ... as ... inside an implementation binds a native method only for a target provider",binding.span));
                    continue;
                }
                if let Some(method)=implementation.unavailable_methods.first() {
                    self.diagnostics.push(Diagnostic::error("HUE-R017","unavailable members are allowed only in selected provider implementations",method.span));
                    continue;
                }
                if implementation.capacity.is_some() {
                    self.resolve_capacity_impl(module,block_visibility,&implementation,requests);
                    self.inherent_impls.push((module,block_visibility,implementation));
                } else {
                    self.resolve_inherent_impl(module, block_visibility, implementation);
                }
            }
            if !self.diagnostics.is_empty()||self.project.capacity_records.len()==previous{break;}
        }
    }

    fn resolve_capacity_impl(&mut self, module:usize, visibility:Visibility, template:&InherentImplDecl, requests:Option<&BTreeSet<ValueRequest>>) {
        use crate::syntax::ExprKind as E;
        let param=template.capacity.as_ref().expect("capacity template");
        let fail=|message:&str| Diagnostic::error("HUE-R009",message,template.target.span);
        let TypeKind::CapacityExpression(path,payload,extent)=&template.target.kind else {
            self.diagnostics.push(fail("capacity impl receiver needs its direct capacity parameter"));
            return;
        };
        if !matches!(&extent.kind,E::Path(p) if p.as_slice()==[param.as_str()])
            || template.generics.contains(param)
            || traits::is_named_concrete(param)
            || matches!(param.as_str(),"Self"|"Option")
        {
            self.diagnostics.push(fail("capacity impl requires one distinct direct compile-time capacity parameter"));
            return;
        }
        let Ok(base)=self.project.lookup_record(module,path) else {
            self.diagnostics.push(fail("capacity impl receiver must name a visible user record"));
            return;
        };
        let receiver=&self.project.records[base];
        if receiver.declaration.capacity_param.is_none() {
            self.diagnostics.push(fail("capacity impl receiver must name a user capacity record"));
            return;
        }
        if !self.project.visible(module,receiver.module,Visibility::Package)
            || receiver.declaration.generics.len()!=payload.len()
            || template.generics.len()>payload.len()
            || template.generics.iter().any(|param|payload.iter().filter(|ty|matches!(&ty.kind,TypeKind::Named(p) if p.as_slice()==[param.as_str()])).count()!=1)
        {
            self.diagnostics.push(fail("capacity impl must use the declaring package and exact receiver type parameters"));
            return;
        }
        let capacities=self.project.capacity_records.range((base,0)..=(base,usize::MAX))
            .map(|(&(_,capacity),_)|capacity).collect::<Vec<_>>();
        let base_name=format!("{}::{}",self.project.qualified_module(receiver.module),receiver.declaration.name);
        for capacity in capacities {
            let instance=self.project.capacity_records[&(base,capacity)];
            let entry=&self.project.records[instance];
            let owner=format!("{}::{}",self.project.qualified_module(entry.module),entry.declaration.name);
            let mut target=template.target.clone();target.kind=super::value_generics::capacity_type(path.clone(),payload.clone(),capacity);
            let head=match resolve_head(&self.project,module,&target,&template.generics){Ok(head)=>head,Err(error)=>{self.diagnostics.push(error);continue;}};
            let receiver_name=format!("{base_name}::{:?}",head.args);
            let cap=entry.visibility;
            for method in &template.methods {
                let key=(module,template.target.span,method.span,method.function.name.clone(),capacity);
                if self.project.inherent_methods.capacity_instances.contains(&key){continue;}
                let request=ValueRequest::capacity_method(self.project.modules[module].path.clone(),self.project.qualified_module(module),&receiver_name,&method.function.name,capacity);
                let requested=requests.is_some_and(|set|set.contains(&request));
                let mut candidate=method.clone();
                let dependencies=match method_capacity_dependencies(&self.project,module,&mut candidate.function,param,capacity){
                    Ok(d)=>Some(d),
                    // Extent arithmetic can be valid for one receiver and exceed
                    // the budget for another. Diagnose at selection, not merely
                    // because a larger receiver type exists in the program.
                    Err(message) if !requested&&(message.contains("specialization budget")||message.contains("overflow, underflow or division by zero"))=>None,
                    Err(message)=>{self.diagnostics.push(Diagnostic::error("HUE-R009",message,method.span));continue;}
                };
                let pending_key=(owner.clone(),candidate.function.name.clone());
                let prior_pending=self.project.inherent_methods.pending_capacity.get(&pending_key).and_then(|ms|ms.iter().find(|p|p.span!=method.span&&p.head.overlaps(&head))).map(|p|p.span);
                if let Some(prior)=prior_pending{
                    let mut diagnostic=Diagnostic::error("HUE-R009",format!("overlapping inherent method '{}' for {owner}",candidate.function.name),method.span);
                    diagnostic.related.push(Related{span:prior,message:"first overlapping method declared here".into()});self.diagnostics.push(diagnostic);continue;
                }
                if dependencies.as_ref().is_none_or(|d|!d.is_empty())&&!requested{
                    let prior=self.project.inherent_methods.by_receiver.get(&owner).and_then(|ms|ms.get(&candidate.function.name)).and_then(|ms|ms.iter().find(|p|p.head.overlaps(&head))).map(|p|self.project.functions[p.function].span).or_else(|| self.project.inherent_methods.bound.get(&pending_key).and_then(|ms|ms.iter().find(|p|p.head.overlaps(&head))).map(|p|p.span));
                    if let Some(prior)=prior{
                        let mut diagnostic=Diagnostic::error("HUE-R009",format!("overlapping inherent method '{}' for {owner}",candidate.function.name),method.span);
                        diagnostic.related.push(Related{span:prior,message:"first overlapping method declared here".into()});self.diagnostics.push(diagnostic);continue;
                    }
                    let associated=candidate.function.params.first().is_none_or(|p|p.name!="self");
                    let mut allowed=candidate.visibility.unwrap_or(visibility).min(cap);if visibility==Visibility::Package{allowed=allowed.min(visibility);}
                    let pending=self.project.inherent_methods.pending_capacity.entry(pending_key).or_default();
                    if !pending.iter().any(|p|p.request==request&&p.span==method.span){pending.push(PendingMethod{request,associated,head:head.clone(),module,visibility:allowed,span:method.span});}
                    continue;
                }
                let dependencies=dependencies.expect("selected dependency arithmetic resolved");
                if !dependencies.is_empty(){
                    self.capacity_uses.extend(dependencies.into_iter().map(|site|(module,site)));
                    super::capacity_records::specialize(self);
                    if !self.diagnostics.is_empty(){return;}
                }
                if self.project.inherent_methods.capacity_generated_methods>=2048{
                    self.diagnostics.push(fail("capacity impl exceeds generated-method budget"));return;
                }
                let mut repeated=self.project.inherent_methods.capacity_repeated;
                if let Err(message)=specialize_method_capacity(&self.project,module,&mut candidate.function,param,capacity,&mut repeated){
                    self.diagnostics.push(Diagnostic::error("HUE-R009",message,method.span));continue;
                }
                self.project.inherent_methods.capacity_instances.insert(key);
                self.project.inherent_methods.capacity_generated_methods+=1;
                self.project.inherent_methods.capacity_repeated=repeated;
                if let Some(pending)=self.project.inherent_methods.pending_capacity.get_mut(&(owner.clone(),method.function.name.clone())){pending.retain(|p|p.request!=request);}
                let mut implementation=template.clone();implementation.capacity=None;
                implementation.target.kind=super::value_generics::capacity_type(path.clone(),payload.clone(),capacity);
                implementation.methods=vec![candidate];
                self.resolve_inherent_impl(module,visibility,implementation);
            }
        }
    }

    fn resolve_inherent_impl(
        &mut self,
        module: usize,
        block_visibility: Visibility,
        implementation: InherentImplDecl,
    ) {
        let InherentImplDecl {
            target_selected: _,
            generics,
            trait_bound,
            capacity: _,
            target,
            methods,
            native_bindings,
            unavailable_methods,
        } = implementation;
        if let Some(binding)=native_bindings.first() {
            self.diagnostics.push(Diagnostic::error("HUE-R017","use ... as ... inside an implementation binds a native method only for a target provider",binding.span));
            return;
        }
        if let Some(method)=unavailable_methods.first() {
            self.diagnostics.push(Diagnostic::error("HUE-R017","unavailable members are allowed only in selected provider implementations",method.span));
            return;
        }
        let head = match resolve_head(&self.project, module, &target, &generics) {
            Ok(head) => head,
            Err(error) => {
                self.diagnostics.push(error);
                return;
            }
        };
        let receiver = &self.project.records[head.record];
        let owner = receiver.module;
        if !self.project.visible(module, owner, Visibility::Package) {
            self.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "define the inherent implementation in the receiver type's package",
                target.span,
            ));
            return;
        }
        let cap = receiver.visibility;
        let name = format!(
            "{}::{}",
            self.project.qualified_module(owner),
            receiver.declaration.name,
        );
        let label = head.display(&name, &generics);
        for method in methods {
            let mut function = method.function;
            if !method.has_body || function.kind != FunctionKind::Runtime {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "an inherent method needs a runtime function body",
                    method.span,
                ));
                continue;
            }
            let associated = !function.params.first().is_some_and(|first| first.name == "self");
            if associated {
                if self.project.enums.contains_key(&head.record)
                    || function.ffi.is_some() || function.foreign.is_some()
                    || function.params.iter().any(|parameter| parameter.name == "self")
                {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R009",
                        "associated functions require a nominal record receiver and native Hue body",
                        function.header,
                    ));
                    continue;
                }
            } else {
                let receiver = &function.params[0].ty;
                let receiver = match &receiver.kind {
                    TypeKind::Pointer { inner, .. } => inner,
                    _ => receiver,
                };
                if !matches!(&receiver.kind, TypeKind::Named(path) if path == &["Self"])
                    && !resolve_head(&self.project, module, receiver, &generics)
                        .is_ok_and(|receiver| receiver == head)
                {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R009",
                        "an inherent method receiver must match the implementing type",
                        receiver.span,
                    ));
                    continue;
                }
            }
            if let Some(name) = function
                .generics
                .iter()
                .find(|name| generics.contains(name))
            {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    format!("method type parameter '{name}' repeats an implementation parameter"),
                    function.header,
                ));
                continue;
            }
            let key=(name.clone(),function.name.clone());
            if self.project.bound_methods.iter().any(|template|matches!(template.outer,super::BoundMethodOwner::Inherent{record,..} if record==head.record) && template.name==function.name) {
                self.diagnostics.push(Diagnostic::error("HUE-R009",format!("overlapping inherent method '{}' for {label}",function.name),method.span));
                continue;
            }
            if let Some(previous)=self.project.inherent_methods.bound.get(&key).and_then(|entries|entries.iter().find(|entry|entry.head.overlaps(&head))) {
                let mut diagnostic=Diagnostic::error("HUE-R009",format!("overlapping inherent method '{}' for {label}",function.name),method.span);
                diagnostic.related.push(Related{span:previous.span,message:"first overlapping bounded method declared here".into()});
                self.diagnostics.push(diagnostic);continue;
            }
            if let Some(previous) = self.project.inherent_methods.by_receiver.get(&name)
                .and_then(|methods|methods.get(&function.name)).into_iter().flatten().find(|method| method.head.overlaps(&head)) {
                let mut diagnostic = Diagnostic::error(
                    "HUE-R009",
                    format!(
                        "overlapping inherent method '{}' for {label}",
                        function.name
                    ),
                    method.span,
                );
                diagnostic.related.push(Related {
                    span: self.project.functions[previous.function].span,
                    message: "first overlapping method declared here".into(),
                });
                self.diagnostics.push(diagnostic);
                continue;
            }
            let declared = method.visibility.unwrap_or(block_visibility);
            let mut visibility = declared.min(cap);
            if block_visibility == Visibility::Package {
                visibility = visibility.min(block_visibility);
            }
            traits::substitute_inherent_self(&mut function, &target);
            if let Some(bound)=function.trait_bound.as_ref() {
                let valid=(!associated && generics.is_empty() && trait_bound.is_none() && head.args.is_empty() && matches!(&target.kind,TypeKind::Named(_)))
                    .then(|| traits::method_bound_input(&function)).flatten()
                    .filter(|_|traits::method_bound_body(&function));
                let bound=self.project.method_bound_trait(module,bound);
                let (Some(input_index),Some(bound))=(valid,bound) else {
                    self.diagnostics.push(Diagnostic::error("HUE-R009","bounded inherent method needs a concrete by-value receiver, a single direct input and parameter-free interface bound",method.span));
                    continue;
                };
                let template=self.project.bound_methods.len();
                self.project.bound_methods.push(super::BoundMethodTemplate{
                    outer:super::BoundMethodOwner::Inherent{record:head.record,module},receiver_key:name.clone(),name:key.1.clone(),
                    input_index,bound,arity:function.params.len(),owner:module,visibility,instances:BTreeMap::new(),
                });
                function.name=format!("impl({label})::{}",function.name);
                self.pending_inherent_method_bounds.push(super::PendingBoundMethod{
                    template,module,function,span:method.span,trait_contract:None,trait_allocation:None,trait_ensures:None,declared:Some(declared),bound,
                });
                continue;
            }
            function.generics.splice(0..0, generics.iter().cloned());
            function.copy_generics.splice(0..0,generics.iter().skip(usize::from(trait_bound.is_some())).cloned());
            function.name = format!("impl({label})::{}", function.name);
            if let Some(bound)=&trait_bound {
                self.project.inherent_methods.by_receiver.entry(name.clone()).or_default().entry(key.1.clone()).or_default();
                function.trait_bound=Some(bound.clone());
                let template=self.project.bound_functions.len();
                self.project.bound_functions.push(BoundFunction{module,function,span:method.span,instances:BTreeMap::new(),rejected_associated_witnesses:BTreeMap::new(),explicit_receiver:associated,pair_instances:BTreeMap::new(),pair_input:None,pair_traits:None,pair_witnesses:Default::default(),pair_demands:Default::default(),pair_unknown_demand:false});
                self.project.inherent_methods.bound.entry(key).or_default().push(BoundMethod{head:head.clone(),template,module,visibility,declared,span:method.span,associated});
                continue;
            }
            let id = self.project.functions.len();
            self.project.declared_method_visibility.insert(id, declared);
            self.project.inherent_methods.by_receiver.entry(name.clone()).or_default().entry(key.1).or_default().push(Method {
                head: head.clone(),
                function: id,
                associated,
            });
            self.project
                .method_visibility
                .insert(id, (module, visibility));
            self.project.functions.push(FunctionEntry {
                module,
                function,
                span: method.span,
                visibility,
                trait_contract: None,
                trait_allocation: None,
                trait_ensures: None,
                bound_instance: None,
            });
        }
    }
}

// Discover dependent record requests without expanding unused methods. Paths
// must resolve to visible capacity templates; computed extents use the same
// bounded evaluator as ordinary value specializations.
fn method_capacity_dependencies(project:&Project,module:usize,function:&mut crate::syntax::Function,param:&str,capacity:usize)->Result<Vec<crate::syntax::CapacityUse>,String>{
    use crate::syntax::{self,ExprKind as E,TypeKind as T,CapacityUse};use crate::traits::Node;
    let mut pending=Vec::new();let mut error=None;let bindings=[(param,capacity)];
    traits::visit_function(function,|node|{
        let (path,values,span)=match node{
            Node::Ty(t)=>match &t.kind{T::CapacityExpression(path,_,extent)=>(path,vec![extent.as_ref()],t.span),_=>return},
            Node::Expr(e)=>match &e.kind{E::MixedValuePath{path,arguments,member:Some(_),..} if !arguments.is_empty()=>(path,arguments.iter().collect(),e.span),_=>return},
        };
        let values=match values.into_iter().map(|expr|syntax::computed_extent_with(expr,&bindings)).collect::<Result<Vec<_>,_>>(){Ok(values)=>values,Err(message)=>{error=Some(message.to_owned());return;}};
        if values.len()!=1{error=Some("dependent capacity selector requires one checked extent".into());return;}
        let mut selected=path.clone();selected.push(syntax::value_member(&values));
        if project.lookup_record(module,&selected).is_ok(){return;}
        if !project.lookup_record(module,path).is_ok_and(|id|project.records[id].declaration.capacity_param.is_some()) {error=Some("dependent capacity must name a visible capacity record".into());return;}
        pending.push(CapacityUse{path:path.clone(),values,span});
    });
    error.map_or(Ok(pending),Err)
}

/// Compile-time substitution for capacity-generic method bodies. New dependent
/// receiver capacities must already be requested by ordinary types; do not
/// eagerly expand a grow-type method into an unbounded chain of impls.
fn specialize_method_capacity(project:&Project,module:usize,function:&mut crate::syntax::Function,param:&str,capacity:usize,repeated:&mut usize)->Result<(),String> {
    use crate::syntax::{self,Expr,ExprKind as E,TypeKind as T};
    use crate::traits::Node;
    if function.params.iter().any(|p|p.name==param) || function.generics.iter().any(|p|p==param)
        || function.value_params.iter().any(|p|p==param)
        || super::value_generics::shadows(&function.body,param) {
        return Err("a method binding cannot shadow the capacity parameter".into());
    }
    let mut error=None;
    let bindings=[(param,capacity)];
    traits::visit_function(function,|node| {
        match node {
            Node::Ty(t)=>{
                let result=match &t.kind {
                    T::ArrayParam(inner,name) if name==param=>Some(Ok(T::InlineArray(inner.clone(),capacity))),
                    T::ArrayExtent(inner,extent)=>Some(syntax::computed_extent_with(extent,&bindings).map(|n|T::InlineArray(inner.clone(),n))),
                    T::CapacityExpression(path,payload,extent)=>Some(syntax::computed_extent_with(extent,&bindings).and_then(|n|{
                        let mut selected=path.clone();selected.push(syntax::value_member(&[n]));
                        if project.lookup_record(module,&selected).is_err() {
                            return Err("dependent capacity in a generic method must have an already requested concrete record type");
                        }
                        Ok(super::value_generics::capacity_type(path.clone(),payload.clone(),n))
                    })),
                    _=>None,
                };
                if let Some(result)=result {match result {Ok(kind)=>t.kind=kind,Err(message)=>{error=Some(message);t.kind=T::Error;}}}
            }
            Node::Expr(e)=>{
                if super::value_generics::expr_shadows(e,param) {error=Some("a method binding cannot shadow the capacity parameter");}
                if matches!(&e.kind,E::Path(path) if path.as_slice()==[param]) {
                    e.kind=E::Int(capacity as u128);
                }
                if let E::MixedValuePath{path,types,arguments,member:Some(method),method_types}=&e.kind
                    && !arguments.is_empty()
                {
                    let resolved=arguments.iter().map(|arg|syntax::computed_extent_with(arg,&bindings)).collect::<Result<Vec<_>,_>>();
                    match resolved {
                        Ok(values) if values.len()==1=>{
                            let mut selected=path.clone();selected.push(syntax::value_member(&values));
                            if project.lookup_record(module,&selected).is_err(){
                                error=Some("dependent associated capacity in a generic method must have an already requested concrete record type");
                                e.kind=E::Error;
                            }else{
                                e.kind=E::TraitMethodPath(syntax::TraitMethodPath{
                                    trait_path:selected,arguments:types.clone(),target:None,method:method.clone(),method_types:method_types.clone(),
                                });
                            }
                        }
                        _=>{error=Some("associated capacity selector requires one checked extent");e.kind=E::Error;}
                    }
                }
                if let E::RepeatLocal(local,extent)=&e.kind {
                    match syntax::computed_extent_with(extent,&bindings) {
                        Ok(n) if repeated.saturating_add(n)<=65536=>{
                            *repeated+=n;
                            e.kind=E::Array(vec![Expr{kind:E::Path(vec![local.clone()]),span:e.span};n]);
                        }
                        _=>{error=Some("capacity method repetition exceeds checked extent or generation budget"); e.kind=E::Error;}
                    }
                }
            }
        }
    });
    error.map_or(Ok(()),|message|Err(message.into()))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::diag::Sources;

    use super::super::{LoadOptions, load_cached_with_externs};
    use super::*;

    fn resolve(source: &str) -> (Project, Vec<Diagnostic>) {
        let anchor =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/valid/checked_lookup.hue");
        load_cached_with_externs(
            &anchor,
            &mut Sources::default(),
            None,
            &BTreeMap::new(),
            None,
            Some(source.into()),
            LoadOptions::default(),
        )
    }

    #[test]
    fn registers_methods_for_all_variant_shapes_and_their_parent() {
        let (project, diagnostics) = resolve(
            "
            pub enum Event<T> { Quit, pkg Data(T), Move { x: f32, y: f32 } }
            impl<T> Event<T>::Quit {
                pub fn inspect(&self) -> bool { true }
            }
            impl<T> Event<T>::Data {
                pub fn inspect(self) -> T { self.0 }
            }
            impl<T> Event<T>::Move {
                pub fn inspect(&self) -> f32 { self.x }
            }
            impl<T> Event<T> {
                fn inspect(self) -> Self { self }
            }
            ",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
        let module = project.qualified_module(0);
        for (receiver, visibility) in [
            ("Event::Quit", Visibility::Export),
            ("Event::Data", Visibility::Package),
            ("Event::Move", Visibility::Export),
            ("Event", Visibility::Private),
        ] {
            let [method] = project
                .inherent_methods(&format!("{module}::{receiver}"), "inspect")
                .collect::<Vec<_>>()[..]
            else {
                panic!("expected one method for {receiver}")
            };
            let entry = &project.functions[method];
            assert_eq!(entry.visibility, visibility);
            assert_eq!(entry.function.generics, ["T"]);
            assert_eq!(entry.function.copy_generics, ["T"]);
            let ty = &entry.function.params[0].ty;
            let ty = match &ty.kind {
                TypeKind::Pointer { inner, .. } => inner,
                _ => ty,
            };
            let TypeKind::Generic(path, args) = &ty.kind else {
                panic!("expected substituted receiver type, got {ty:?}");
            };
            assert_eq!(path.join("::"), receiver);
            assert!(matches!(&args[0].kind, TypeKind::Named(path) if path == &["T"]));
        }
    }

    #[test]
    fn keeps_concrete_instantiations_distinct_and_diagnoses_overlap() {
        let (project, diagnostics) = resolve(
            "
            enum Event<T> { Quit }
            type Word = usize;
            impl Event<bool>::Quit { fn size(self) -> i32 { 1 } }
            impl Event<Word>::Quit { fn size(self) -> i32 { 8 } }
            impl Event<u64>::Quit { fn size(self) -> i32 { 8 } }
            impl<T> Event<T>::Quit { fn size(self) -> i32 { 0 } }
            ",
        );
        let methods: Vec<_> = project
            .inherent_methods(
                &format!("{}::Event::Quit", project.qualified_module(0)),
                "size",
            )
            .collect();
        assert_eq!(methods.len(), 2);
        assert_eq!(diagnostics.len(), 2, "{diagnostics:#?}");
        for error in diagnostics {
            assert_eq!(error.code, "HUE-R009");
            assert!(error.message.contains("overlapping inherent method"));
            assert_eq!(error.related.len(), 1);
        }
    }
}
