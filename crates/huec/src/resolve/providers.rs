//! Target-independent provider capabilities. No nominal record, receiver,
//! trait object or dynamic lookup survives native lowering.
use super::{FunctionEntry, Loader, Symbol, Target};
use crate::{diag::{Diagnostic,Related,Span}, syntax::{AllocationEffect,ExprKind,FfiAbi,FunctionKind,FunctionOrigin,Method,ProviderDecl,TypeKind,Visibility}};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Debug)]
pub(crate) struct ProviderEntry {
    pub module: usize,
    pub declaration: ProviderDecl,
    pub span: Span,
    pub(crate) implementation: Option<Span>,
    pub(crate) implementation_module: Option<usize>,
    pub(crate) implementations: BTreeMap<usize,usize>,
    pub(crate) unavailable: BTreeMap<usize,usize>,
    /// Selected impl explicitly declines this method. Values record provenance.
    pub(crate) explicit_unavailable: BTreeMap<usize,Span>,
    /// Explicit direct bindings, never generated or trusted wrappers.
    pub(crate) native_bindings: BTreeMap<usize,Span>,
}

fn unsupported(method: &Method, declaration: bool) -> Option<&'static str> {
    let f = &method.function;
    if f.kind != FunctionKind::Runtime || !f.generics.is_empty() || !f.value_params.is_empty()
        || f.trait_bound.is_some() || f.ffi.is_some() || f.foreign.is_some()
        || f.async_contract.is_some() || f.params.iter().any(|p| p.name=="self")
        || method.visibility.is_some() {
        return Some("provider functions are synchronous concrete functions with no receiver or individual visibility modifier");
    }
    if (!declaration && f.permissions.is_some()) || f.cost.is_some() || f.runtime_requirement.is_some() {
        return Some("provider Hue bodies cannot declare ownership effects; use an explicit native method binding for declared effects");
    }
    if method.has_body == declaration {
        return Some(if declaration { "provider declarations contain signatures ending in semicolons, not bodies" } else { "provider implementations require function bodies" });
    }
    None
}

/// Ownership effects are abstract provider slots, never arbitrary native
/// symbols or another capability's closer. The concrete type/frame check
/// follows resolution; this structural gate also runs without an impl.
fn validate_effect_slots(declaration:&ProviderDecl) -> Result<(),Diagnostic> {
    for method in &declaration.methods {
        let Some(clause)=&method.function.permissions else{continue};
        let dispatch_name=|e:&crate::syntax::Expr|matches!(&e.kind,ExprKind::Call(c,_,AllocationEffect::Free)
            if matches!(&c.kind,ExprKind::Path(n) if n.as_slice()==["Dispatch"]));
        if clause.entries.iter().any(dispatch_name) {
            let fail=||Diagnostic::error("HUE-R017","provider scalar Dispatch requires exactly fn Dispatch(callback) with one named immutable callback parameter and no additional effects",clause.span);
            let [action]=clause.entries.as_slice() else{return Err(fail())};
            let ExprKind::Call(_,args,AllocationEffect::Free)=&action.kind else{return Err(fail())};
            let [value]=args.as_slice() else{return Err(fail())};
            let ExprKind::Path(path)=&value.kind else{return Err(fail())};
            let [callback]=path.as_slice() else{return Err(fail())};
            if method.function.allocation!=AllocationEffect::Free ||
                !method.function.params.iter().any(|p|p.name==*callback&&!p.mutable) {return Err(fail())}
            continue;
        }
        let drain_name=|e:&crate::syntax::Expr|matches!(&e.kind,ExprKind::Call(c,_,AllocationEffect::Free)
            if matches!(&c.kind,ExprKind::Path(n) if n.as_slice()==["QueueDrain"]));
        if clause.entries.iter().any(drain_name) {
            let fail=||Diagnostic::error("HUE-R017","provider QueueDrain requires exactly fn QueueDrain(Provider::dispatch), naming a scalar Dispatch slot in this provider",clause.span);
            let [action]=clause.entries.as_slice() else{return Err(fail())};
            let ExprKind::Call(_,args,AllocationEffect::Free)=&action.kind else{return Err(fail())};
            let [value]=args.as_slice() else{return Err(fail())};
            let ExprKind::Path(path)=&value.kind else{return Err(fail())};
            let [owner,member]=path.as_slice() else{return Err(fail())};
            if method.function.allocation!=AllocationEffect::Free || owner!=&declaration.name
                || !declaration.methods.iter().any(|m|m.function.name==*member
                    && m.function.permissions.as_ref().is_some_and(|f|f.entries.len()==1&&f.entries.iter().any(dispatch_name))) {
                return Err(fail());
            }
            continue;
        }
        let registry_name=|e:&crate::syntax::Expr|match &e.kind {
            ExprKind::Call(c,_,AllocationEffect::Free) if matches!(&c.kind,ExprKind::Path(n) if n.as_slice()==["RegistryCreate"]||n.as_slice()==["RegistryStop"])=>true,
            _=>false,
        };
        if clause.entries.iter().any(registry_name) {
            let fail=||Diagnostic::error("HUE-R017","provider registry lifecycle requires exactly @fn Read(input), RegistryCreate(Provider::stop) or fn RegistryStop(key), paired in this provider",clause.span);
            let actions:Vec<_>=clause.entries.iter().filter(|e|registry_name(e)).collect();
            let [action]=actions.as_slice() else{return Err(fail())};
            let ExprKind::Call(c,args,AllocationEffect::Free)=&action.kind else{return Err(fail())};
            let ExprKind::Path(name)=&c.kind else{return Err(fail())};
            let [value]=args.as_slice() else{return Err(fail())};
            let ExprKind::Path(path)=&value.kind else{return Err(fail())};
            if name.as_slice()==["RegistryCreate"] {
                let [owner,member]=path.as_slice() else{return Err(fail())};
                let stop=declaration.methods.iter().any(|m|m.function.name==*member
                    && m.function.permissions.as_ref().is_some_and(|f|f.entries.iter().any(|e|
                        matches!(&e.kind,ExprKind::Call(c,_,AllocationEffect::Free) if matches!(&c.kind,ExprKind::Path(n) if n.as_slice()==["RegistryStop"])))));
                let read=clause.entries.iter().filter(|e|matches!(&e.kind,ExprKind::Call(c,a,AllocationEffect::Free) if a.len()==1&&matches!(&c.kind,ExprKind::Path(n) if n.as_slice()==["Read"]))).count();
                if owner!=&declaration.name || !stop || read!=1 || clause.entries.len()!=2 || method.function.allocation!=AllocationEffect::MayAllocate{return Err(fail())}
            } else {
                if path.len()!=1 || !method.function.params.iter().any(|p|p.name==path[0]&&!p.mutable)
                    || clause.entries.len()!=1 || method.function.allocation!=AllocationEffect::Free{return Err(fail())}
            }
            continue;
        }
        let (mut starts,mut deallocs,mut acquisitions,mut borrows,mut reads,mut writes)=(0,0,0,0,0,0);
        for entry in &clause.entries {
            let fail=|message|Diagnostic::error("HUE-R017",message,entry.span);
            // Allocation permission still comes solely from @fn. Explicit
            // Dealloc is limited to the existing thread shapes or scoped
            // cleanup-on-acquire below, never a standalone arbitrary effect.
            if matches!(&entry.kind,ExprKind::Path(path) if path.as_slice()==["Dealloc"]) {
                deallocs+=1;continue;
            }
            let ExprKind::Call(callee,args,AllocationEffect::Free)=&entry.kind else {
                return Err(fail("provider effects support Read, Write, Acquire, BorrowHandle, Release, and restricted thread Start/Dealloc only"));
            };
            let ExprKind::Path(name)=&callee.kind else{return Err(fail("name a built-in provider effect"))};
            let closer=match (name.as_slice(),args.as_slice()) {
                ([name],[_]) if name=="Read"=>{reads+=1;None},
                ([name],[_]) if name=="Write"=>{writes+=1;None},
                ([name],[_]) if name=="Release"=>None,
                ([name],[value]) if name=="Acquire"=>{acquisitions+=1;Some(value)},
                ([name],[_,value]) if name=="BorrowHandle"=>{borrows+=1;Some(value)},
                ([name],[value]) if name=="Start"=>{
                    let ExprKind::Path(path)=&value.kind else{return Err(fail("Start requires one named provider callback parameter"))};
                    let [callback]=path.as_slice() else{return Err(fail("Start requires one named provider callback parameter"))};
                    if !method.function.params.iter().any(|p|p.name==*callback&&!p.mutable) {
                        return Err(fail("Start requires one immutable provider callback parameter"));
                    }
                    starts+=1;None
                },
                _=>return Err(fail("provider effects support Read, Write, Acquire, BorrowHandle, Release, and restricted thread Start/Dealloc only")),
            };
            if let Some(closer)=closer {
                let ExprKind::Path(path)=&closer.kind else{return Err(fail("name the provider's declared closing method"))};
                let [owner,member]=path.as_slice() else{return Err(fail("use Provider::close as the abstract closing slot"))};
                if owner!=&declaration.name || !declaration.methods.iter().any(|m|
                    m.function.name==*member && m.function.permissions.as_ref().is_some_and(|f|f.entries.iter().any(|e|
                        matches!(&e.kind,ExprKind::Call(c,_,AllocationEffect::Free) if matches!(&c.kind,ExprKind::Path(n) if n.as_slice()==["Release"])))))
                {
                    return Err(fail("ownership effects must name a Release slot declared by the same provider"));
                }
            }
        }
        if starts!=0 || deallocs!=0 {
            let start=starts==1&&deallocs==1&&acquisitions==1&&borrows==0
                && clause.entries.len()==3&&method.function.allocation==AllocationEffect::MayAllocate;
            let wait=starts==0&&deallocs==1&&acquisitions==0&&borrows==1
                && clause.entries.len()==2&&method.function.allocation==AllocationEffect::Free;
            let cleanup=starts==0&&deallocs==1&&acquisitions==1&&borrows==0
                && reads==1&&writes==1&&clause.entries.len()==4
                && method.function.allocation==AllocationEffect::MayAllocate;
            if !start&&!wait&&!cleanup {
                return Err(Diagnostic::error("HUE-R017",
                    "provider Dealloc requires exactly @fn Start(callback), Dealloc, Acquire(close), fn BorrowHandle(handle,close), Dealloc, or @fn Read(input), Write(output), Dealloc, Acquire(close)",
                    clause.span));
            }
        }
    }
    Ok(())
}

impl Loader<'_> {
    pub(super) fn register_provider(&mut self,module:usize,visibility:Visibility,declaration:ProviderDecl,span:Span) {
        if declaration.methods.is_empty() {
            self.diagnostics.push(Diagnostic::error("HUE-R017","provider requires at least one function signature",span));return;
        }
        if let Err(error)=validate_effect_slots(&declaration) {self.diagnostics.push(error);return;}
        let mut names=BTreeSet::new();
        for method in &declaration.methods {
            if let Some(message)=unsupported(method,true) {
                self.diagnostics.push(Diagnostic::error("HUE-R017",message,method.span));return;
            }
            if let Err(error)=crate::traits::validate_provider_contract(&method.function) {
                self.diagnostics.push(error);return;
            }
            if !names.insert(method.function.name.clone()) {
                self.diagnostics.push(Diagnostic::error("HUE-R017","duplicate provider function",method.span));return;
            }
        }
        let id=self.project.providers.len();
        if self.insert_name(module,&declaration.name,span,Symbol::Definition(Target::Provider(id)),visibility) {
            self.project.providers.push(ProviderEntry{module,declaration,span,implementation:None,implementation_module:None,implementations:BTreeMap::new(),unavailable:BTreeMap::new(),explicit_unavailable:BTreeMap::new(),native_bindings:BTreeMap::new()});
        }
    }

    /// Target/feature projection already removed inactive implementations.
    /// Collect only actual provider handles, leaving genuine inherent impls
    /// untouched. Registration precedes staged/function lowering.
    pub(super) fn resolve_providers(&mut self) {
        let mut selected_native=BTreeSet::new();
        for (module,visibility,implementation) in std::mem::take(&mut self.inherent_impls) {
            let TypeKind::Named(path)=&implementation.target.kind else {
                self.inherent_impls.push((module,visibility,implementation));continue;
            };
            let Ok((Target::Provider(id),_))=self.project.lookup(module,path) else {
                self.inherent_impls.push((module,visibility,implementation));continue;
            };
            let span=implementation.target.span;
            let provider=&self.project.providers[id];
            let root=self.project.modules[module].root;
            let provider_root=self.project.modules[provider.module].root;
            // A random transitive dependency cannot override a target slot.
            if root!=provider_root && root!=0 && !self.project.custom_roots.values().any(|r| *r==root) {
                self.diagnostics.push(Diagnostic::error("HUE-R017","provider implementation must belong to the declaring package, entry project, or explicitly selected target module",span));continue;
            }
            if !implementation.target_selected {
                let mut error=Diagnostic::error("HUE-R017",format!("provider '{}' implementation requires an explicit #[target(Windows)], #[target(Linux)], #[target(MacOS)], #[target(Freestanding)], #[target(Hosted)], #[target(X86_64Qemu)] or named custom target selector",provider.declaration.name),span);
                error.related.push(Related{span:provider.span,message:"provider declared here".into()});self.diagnostics.push(error);continue;
            }
            if let Some(previous)=provider.implementation {
                let mut error=Diagnostic::error("HUE-R017",format!("duplicate selected implementation of provider '{}'",provider.declaration.name),span);
                error.related.push(Related{span:previous,message:"first selected implementation here".into()});
                self.diagnostics.push(error);continue;
            }
            if !implementation.generics.is_empty() || implementation.capacity.is_some() || implementation.trait_bound.is_some() || !visibility.is_private() {
                self.diagnostics.push(Diagnostic::error("HUE-R017","provider implementations have no generic parameters or visibility modifier",span));continue;
            }
            let mut methods=BTreeMap::new();
            let mut bindings=BTreeMap::new();
            let mut unavailable=BTreeMap::new();
            let mut binding_ids=BTreeSet::new();
            let mut valid=true;
            for mut method in implementation.methods {
                if let Some(message)=unsupported(&method,false) {
                    self.diagnostics.push(Diagnostic::error("HUE-R017",message,method.span));valid=false;continue;
                }
                let Some(index)=provider.declaration.methods.iter().position(|decl| decl.function.name==method.function.name) else {
                    self.diagnostics.push(Diagnostic::error("HUE-R017",format!("'{}' is not declared by provider '{}'",method.function.name,provider.declaration.name),method.span));valid=false;continue;
                };
                if provider.declaration.methods[index].function.permissions.is_some() {
                    self.diagnostics.push(Diagnostic::error("HUE-R017","provider ownership effects require an explicit native method binding, not a Hue wrapper",method.span));valid=false;continue;
                }
                if provider.declaration.methods[index].function.allocation==AllocationEffect::Free
                    && method.function.allocation==AllocationEffect::MayAllocate {
                    self.diagnostics.push(Diagnostic::error("HUE-R017",
                        "provider allocation marker fn cannot be implemented by an allocation-capable @fn",method.span));
                    valid=false;continue;
                }
                if let Err(error)=crate::traits::inherit_provider_contract(&provider.declaration.methods[index].function,&mut method.function,method.span) {
                    self.diagnostics.push(error);valid=false;continue;
                }
                if methods.insert(index,method).is_some() {
                    self.diagnostics.push(Diagnostic::error("HUE-R017","duplicate provider function implementation",span));valid=false;
                }
            }
            for binding in implementation.native_bindings {
                let Some(index)=provider.declaration.methods.iter().position(|decl|decl.function.name==binding.name) else {
                    self.diagnostics.push(Diagnostic::error("HUE-R017",format!("'{}' is not declared by provider '{}'",binding.name,provider.declaration.name),binding.span));valid=false;continue;
                };
                let declaration=&provider.declaration.methods[index].function;
                if declaration.permissions.is_none() || methods.contains_key(&index) || bindings.contains_key(&index) {
                    self.diagnostics.push(Diagnostic::error("HUE-R017","native provider binding requires one declared effects contract and no duplicate implementation",binding.span));valid=false;continue;
                }
                let Ok((Target::Function(function_id),_))=self.project.lookup(module,&binding.path) else {
                    self.diagnostics.push(Diagnostic::error("HUE-R017","provider native binding must name an existing trusted C function declaration, not a provider or function value",binding.span));valid=false;continue;
                };
                let entry=&self.project.functions[function_id];
                let f=&entry.function;
                if self.project.modules[entry.module].root!=root
                    || f.kind!=FunctionKind::Runtime || f.origin!=FunctionOrigin::Authored
                    || !f.generics.is_empty() || !f.value_params.is_empty() || f.trait_bound.is_some()
                    || f.cost.is_some() || f.async_contract.is_some() || f.runtime_requirement.is_some()
                    || !f.foreign.as_ref().is_some_and(|foreign|foreign.contract)
                    || !f.ffi.as_ref().is_some_and(|ffi|ffi.abi==FfiAbi::C && !ffi.export && !ffi.trusted_caller && ffi.library.is_none())
                    || f.permissions.is_none() || f.allocation!=declaration.allocation
                    || selected_native.contains(&function_id) || !binding_ids.insert(function_id)
                {
                    self.diagnostics.push(Diagnostic::error("HUE-R017","provider binding requires one distinct explicitly trusted C import in its own adapter package, with matching allocation marker and effects",binding.span));valid=false;continue;
                }
                if let Err(error)=crate::traits::match_provider_native_contract(declaration,f,binding.span) {
                    self.diagnostics.push(error);valid=false;continue;
                }
                bindings.insert(index,(function_id,binding.span));
            }
            for method in implementation.unavailable_methods {
                let Some(index)=provider.declaration.methods.iter().position(|decl|decl.function.name==method.name) else {
                    self.diagnostics.push(Diagnostic::error("HUE-R017",format!("'{}' is not declared by provider '{}'",method.name,provider.declaration.name),method.span));valid=false;continue;
                };
                if methods.contains_key(&index)||bindings.contains_key(&index)||unavailable.insert(index,method.span).is_some() {
                    self.diagnostics.push(Diagnostic::error("HUE-R017",format!("provider method '{}' must have exactly one implementation or explicit unavailable member",method.name),method.span));valid=false;
                }
            }
            if methods.len()+bindings.len()+unavailable.len()!=provider.declaration.methods.len() {
                let missing=provider.declaration.methods.iter().enumerate().filter(|(index,_)|!methods.contains_key(index)&&!bindings.contains_key(index)&&!unavailable.contains_key(index)).map(|(_,m)|m.function.name.as_str()).collect::<Vec<_>>().join(", ");
                self.diagnostics.push(Diagnostic::error("HUE-R017",format!("provider '{}' implementation is missing: {missing}",provider.declaration.name),span));valid=false;
            }
            if !valid {continue;}
            let provider=&mut self.project.providers[id];
            provider.implementation=Some(span);
            provider.implementation_module=Some(module);
            provider.explicit_unavailable=unavailable;
            selected_native.extend(binding_ids);
            for (index,(id,span)) in bindings {
                provider.implementations.insert(index,id);
                provider.native_bindings.insert(index,span);
            }
            for (index,method) in methods {
                let mut function=method.function;
                // Unique code symbol even with equal method names on different providers.
                function.name=format!("provider({})::{}",id,function.name);
                let function_id=self.project.functions.len();
                let declared_ensures=provider.declaration.methods[index].function.ensures.len();
                let visible_contract=(!function.ensures.is_empty()).then_some(declared_ensures);
                // Like trait calls, provider calls retain the declared
                // upper allocation marker. The body retains its own marker.
                let interface_allocation=provider.declaration.methods[index].function.allocation;
                self.project.functions.push(FunctionEntry { module,function,span:method.span,visibility:Visibility::Private,trait_contract:None,trait_allocation:Some(interface_allocation),trait_ensures:visible_contract,bound_instance:None });
                provider.implementations.insert(index,function_id);
            }
        }
        // Entirely absent providers and explicit unavailable members get
        // typed slots. A selected impl with an implicit omission remains a
        // hard error, never silently turned into an unavailable method.
        for (id, provider) in self.project.providers.iter_mut().enumerate() {
            for (index, method) in provider.declaration.methods.iter().enumerate() {
                if provider.implementation.is_some() && !provider.explicit_unavailable.contains_key(&index) {continue;}
                let mut function=method.function.clone();
                // Abstract ownership effects must never confer foreign authority
                // on a missing target slot. Validate the declaration separately.
                function.permissions=None;
                function.name=format!("unavailable provider({})::{}",id,function.name);
                let function_id=self.project.functions.len();
                self.project.functions.push(FunctionEntry {module:provider.module,function,span:method.span,visibility:Visibility::Private,trait_contract:None,trait_allocation:None,trait_ensures:Some(method.function.ensures.len()),bound_instance:None});
                provider.unavailable.insert(index,function_id);
                self.project.unavailable_provider_slots.insert(function_id,(id,index));
            }
        }
    }
}

// A root explicitly mounted for a target and containing a selected provider
// is a dedicated native adapter root. Ordinary user/dependency modules keep
// their existing eager C import semantics.
impl Loader<'_> {
    pub(super) fn resolve_thread_copy(&mut self) {
        let selected=self.project.thread_copy_dispatch();
        let mut reserved=BTreeSet::from(["hue_std_thread_dispatch_copy".to_owned()]);
        for (id,entry) in self.project.functions.iter().enumerate() {
            let Some(interface)=&entry.function.ffi else{continue};
            let Some(symbol)=&interface.thread_copy else{continue};
            reserved.insert(symbol.clone());
            if !self.project.valid_thread_copy_metadata(id) {
                self.diagnostics.push(Diagnostic::error("HUE-R017",
                    "thread_copy metadata belongs only to the selected canonical ThreadRegistry scalar Dispatch native source adapter",entry.span));
            }
        }
        for (id,entry) in self.project.functions.iter_mut().enumerate() {
            if let FunctionOrigin::ThreadCopyBridge(_)=entry.function.origin {
                if selected.is_none() {
                    self.project.unavailable_thread_copy.insert(id);
                    entry.function.ffi=None;
                    entry.function.foreign=None;
                    entry.function.permissions=None;
                }
            } else if entry.function.ffi.as_ref().is_some_and(|f|
                reserved.contains(f.symbol.as_deref().unwrap_or(&entry.function.name))) {
                self.diagnostics.push(Diagnostic::error("HUE-F019","Reserved thread payload bridge",entry.span));
            }
        }
    }
}

impl super::Project {
    /// The compiler hook belongs to the canonical std capability, not a
    /// similarly named user provider. Only its exact selected binding counts.
    pub(crate) fn thread_copy_dispatch(&self)->Option<usize> {
        let provider=self.providers.iter().find(|p|self.is_std_module(p.module)
            && self.qualified_module(p.module)=="std::thread::channel"
            && p.declaration.name=="ThreadRegistry")?;
        let method=provider.declaration.methods.iter().position(|m|m.function.name=="dispatch")?;
        if !provider.native_bindings.contains_key(&method){return None}
        let id=*provider.implementations.get(&method)?;
        let entry=self.functions.get(id)?;
        let ffi=entry.function.ffi.as_ref()?;
        ffi.thread_copy.as_ref()?;
        if self.host_thread_adapter_unavailable(entry.module,false){return None}
        Some(id)
    }

    /// Validate written metadata, including inactive canonical stock on
    /// named targets, before granting any generated private bridge authority.
    /// Native validation repeats this check using the complete project.
    pub(crate) fn valid_thread_copy_metadata(&self,id:usize)->bool {
        let Some(entry)=self.functions.get(id) else{return false};
        let Some(interface)=&entry.function.ffi else{return false};
        let Some(symbol)=&interface.thread_copy else{return false};
        let native=interface.symbol.as_deref().unwrap_or(&entry.function.name);
        // The exact canonical hosted declaration still exists on custom
        // profiles. It cannot be selected or used as fallback there.
        let canonical_stock=self.is_std_module(entry.module)
            && self.qualified_module(entry.module)=="std::thread::channel"
            && entry.function.name=="hue_std_thread_dispatch"
            && native=="hue_std_thread_dispatch"
            && symbol=="hue_std_thread_dispatch_copy";
        let valid_symbol=!symbol.is_empty()&&symbol.bytes().enumerate().all(|(i,b)|
            b.is_ascii_alphabetic()||b==b'_'||(i!=0&&b.is_ascii_digit()));
        (self.thread_copy_dispatch()==Some(id)||canonical_stock)
            && valid_symbol&&!crate::native::reserved_thread_copy_symbol(symbol)
            && interface.abi==FfiAbi::C&&!interface.export&&!interface.trusted_caller
            && interface.library.is_none()&&entry.function.origin==FunctionOrigin::Authored
            && entry.function.foreign.as_ref().is_some_and(|f|f.contract&&f.trust.is_none())
            && self.c_modules.get(&entry.module).is_some_and(|m|!m.sources.is_empty())
            && native!=symbol
    }

    pub(crate) fn thread_copy_adapter(&self)->Option<(usize,usize,&str)> {
        let id=self.thread_copy_dispatch()?;
        let entry=self.functions.get(id)?;
        Some((id,entry.module,entry.function.ffi.as_ref()?.thread_copy.as_deref()?))
    }

    pub(crate) fn thread_copy_worker(&self,id:usize)->Option<usize> {
        let bridge=self.functions.get(id)?;
        let FunctionOrigin::ThreadCopyBridge(artifact)=bridge.function.origin else{return None};
        if !bridge.visibility.is_private(){return None}
        let mut matches=self.functions.iter().enumerate().filter(|(_,worker)|
            worker.module==bridge.module&&worker.visibility.is_private()
            && worker.function.origin==FunctionOrigin::ThreadWorker(artifact)
            && worker.function.foreign.is_none()&&worker.function.ffi.is_none());
        let (worker,_)=matches.next()?;
        if matches.next().is_some(){return None}
        Some(worker)
    }

    pub(crate) fn unavailable_slots(&self)->impl Iterator<Item=usize>+'_ {
        self.unavailable_provider_slots.keys().chain(self.unavailable_thread_copy.iter()).copied()
    }

    pub(crate) fn is_unavailable_slot(&self,id:usize)->bool {
        self.unavailable_provider_slots.contains_key(&id)||self.unavailable_thread_copy.contains(&id)
    }

    pub(crate) fn unavailable_provider_message(&self,id:usize)->Option<String> {
        if self.unavailable_thread_copy.contains(&id) {
            return Some(format!("ThreadRegistry typed copy dispatch is unavailable on selected target '{}'; supply thread_copy metadata on the selected scalar Dispatch adapter",self.provider_target_label()));
        }
        let &(provider,method)=self.unavailable_provider_slots.get(&id)?;
        let capability=&self.providers[provider];
        if capability.explicit_unavailable.contains_key(&method) {
            return Some(format!("provider method '{}::{}' is explicitly unavailable on selected target '{}'",capability.declaration.name,capability.declaration.methods[method].function.name,self.provider_target_label()));
        }
        Some(format!("provider '{}' has no implementation for selected target '{}'; implement '{}' or register its target module", capability.declaration.name, self.provider_target_label(), capability.declaration.methods[method].function.name))
    }

    pub(crate) fn unavailable_provider_explicit_span(&self,id:usize)->Option<Span> {
        let &(provider,method)=self.unavailable_provider_slots.get(&id)?;
        self.providers[provider].explicit_unavailable.get(&method).copied()
    }

    pub(crate) fn is_bound_native_provider_method(&self,id:usize)->bool {
        self.providers.iter().any(|provider|provider.native_bindings.keys().any(|index|provider.implementations.get(index)==Some(&id)))
    }

    pub(crate) fn lazy_provider_native_module(&self,module:usize)->bool {
        let root=self.modules[module].root;
        self.custom_roots.values().any(|r|*r==root)
            && self.providers.iter().filter_map(|provider|provider.implementation_module)
                .any(|module|self.modules[module].root==root)
    }
}
