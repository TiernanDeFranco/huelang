//! Target-independent provider capabilities. No nominal record, receiver,
//! trait object or dynamic lookup survives native lowering.
use super::{FunctionEntry, Loader, Symbol, Target};
use crate::{diag::{Diagnostic,Related,Span}, syntax::{AllocationEffect,FunctionKind,Method,ProviderDecl,TypeKind,Visibility}};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Debug)]
pub(crate) struct ProviderEntry {
    pub module: usize,
    pub declaration: ProviderDecl,
    pub span: Span,
    pub(crate) implementation: Option<Span>,
    pub(crate) implementations: BTreeMap<usize,usize>,
    pub(crate) unavailable: BTreeMap<usize,usize>,
}

fn unsupported(method: &Method, declaration: bool) -> Option<&'static str> {
    let f = &method.function;
    if f.kind != FunctionKind::Runtime || !f.generics.is_empty() || !f.value_params.is_empty()
        || f.trait_bound.is_some() || f.ffi.is_some() || f.foreign.is_some()
        || f.async_contract.is_some() || f.params.iter().any(|p| p.name=="self")
        || method.visibility.is_some() {
        return Some("provider functions are synchronous concrete functions with no receiver or individual visibility modifier");
    }
    if f.permissions.is_some() || f.cost.is_some() || f.runtime_requirement.is_some() {
        return Some("provider permission, cost and runtime requirements need verified interface effects; only req/ens are currently supported");
    }
    if method.has_body == declaration {
        return Some(if declaration { "provider declarations contain signatures ending in semicolons, not bodies" } else { "provider implementations require function bodies" });
    }
    None
}

impl Loader<'_> {
    pub(super) fn register_provider(&mut self,module:usize,visibility:Visibility,declaration:ProviderDecl,span:Span) {
        if declaration.methods.is_empty() {
            self.diagnostics.push(Diagnostic::error("HUE-R017","provider requires at least one function signature",span));return;
        }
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
            self.project.providers.push(ProviderEntry{module,declaration,span,implementation:None,implementations:BTreeMap::new(),unavailable:BTreeMap::new()});
        }
    }

    /// Target/feature projection already removed inactive implementations.
    /// Collect only actual provider handles, leaving genuine inherent impls
    /// untouched. Registration precedes staged/function lowering.
    pub(super) fn resolve_providers(&mut self) {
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
            let mut valid=true;
            for mut method in implementation.methods {
                if let Some(message)=unsupported(&method,false) {
                    self.diagnostics.push(Diagnostic::error("HUE-R017",message,method.span));valid=false;continue;
                }
                let Some(index)=provider.declaration.methods.iter().position(|decl| decl.function.name==method.function.name) else {
                    self.diagnostics.push(Diagnostic::error("HUE-R017",format!("'{}' is not declared by provider '{}'",method.function.name,provider.declaration.name),method.span));valid=false;continue;
                };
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
            if methods.len()!=provider.declaration.methods.len() {
                let missing=provider.declaration.methods.iter().enumerate().filter(|(index,_)|!methods.contains_key(index)).map(|(_,m)|m.function.name.as_str()).collect::<Vec<_>>().join(", ");
                self.diagnostics.push(Diagnostic::error("HUE-R017",format!("provider '{}' implementation is missing: {missing}",provider.declaration.name),span));valid=false;
            }
            if !valid {continue;}
            let provider=&mut self.project.providers[id];
            provider.implementation=Some(span);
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
        // Only a genuinely absent selected implementation creates a typed
        // slot. An invalid selected implementation remains a hard error.
        for (id, provider) in self.project.providers.iter_mut().enumerate() {
            if provider.implementation.is_some() { continue; }
            for (index, method) in provider.declaration.methods.iter().enumerate() {
                let mut function=method.function.clone();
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
impl super::Project {
    pub(crate) fn unavailable_provider_message(&self,id:usize)->Option<String> {
        let &(provider,method)=self.unavailable_provider_slots.get(&id)?;
        let capability=&self.providers[provider];
        Some(format!("provider '{}' has no implementation for selected target '{}'; implement '{}' or register its target module", capability.declaration.name, self.provider_target_label(), capability.declaration.methods[method].function.name))
    }

    pub(crate) fn lazy_provider_native_module(&self,module:usize)->bool {
        let root=self.modules[module].root;
        self.custom_roots.values().any(|r|*r==root)
            && self.providers.iter().flat_map(|provider|provider.implementations.values())
                .any(|id|self.modules[self.functions[*id].module].root==root)
    }
}
