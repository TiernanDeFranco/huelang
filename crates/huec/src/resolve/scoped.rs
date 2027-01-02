use std::collections::{BTreeMap, BTreeSet};

use crate::diag::{Diagnostic, Related, Span};

use super::{Loader, Project, Target, syntax, traits};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Key {
    pub trait_id: usize,
    pub receiver: String,
    pub arguments: Vec<String>,
}

#[derive(Debug)]
pub(super) struct Implementation {
    pub key: Key,
    // Full substituted arguments are retained for legacy output equality
    // queries. The identity key contains caller inputs only.
    pub full_arguments: Vec<String>,
    pub module: usize,
    pub span: Span,
    pub exported: bool,
    pub visibility: syntax::Visibility,
}

#[derive(Debug, Default)]
pub(super) struct Scopes {
    pub implementations: Vec<Implementation>,
    pub providers: BTreeMap<usize, Vec<usize>>,
    pub selections: BTreeMap<usize, BTreeMap<Key, usize>>,
    pub imports: BTreeSet<(usize, usize)>,
    pub dot_methods: BTreeMap<String, BTreeMap<String, Vec<(usize, usize)>>>,
    pub has_exports: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DotSelection { Ordinary(usize), Bound(usize) }

pub(crate) struct LookupError {
    pub message: String,
    pub implementations: Vec<usize>,
}

impl From<String> for LookupError {
    fn from(message: String) -> Self {
        Self {
            message,
            implementations: Vec::new(),
        }
    }
}

impl Project {
    /// Does this exact, visible concrete trait application have one
    /// selected implementation? Absence is false; ambiguity is an error.
    pub(crate) fn query_trait_implementation(&self, from:usize, path:&[String], receiver:&str,args:&[String])->Result<bool,LookupError>{
        let (trait_id,provider)=self.trait_selector(from,path)
            .ok_or_else(|| LookupError::from(format!("'{}' is not an accessible trait",path.join("::"))))?;
        let expected=self.traits[trait_id].declaration.generics.len();
        if expected!=args.len(){return Err(format!("trait '{}' needs {expected} concrete type arguments",path.join("::")).into());}
        let input_arity=self.traits[trait_id].declaration.input_generics().len();
        let candidates=self.scoped.implementations.iter().enumerate()
            .filter(|(id,implementation)|implementation.key.trait_id==trait_id
                && implementation.key.receiver==receiver
                && implementation.key.arguments==args[..input_arity]
                && self.implementation_visible(from,*id,provider))
            .map(|(id,_)|id).collect::<Vec<_>>();
        if candidates.len()>1{return Err(self.ambiguous(&path.join("::"),candidates));}
        Ok(candidates.first().is_some_and(|&id|self.scoped.implementations[id].full_arguments==args))
    }

    pub(crate) fn has_scoped_impls(&self) -> bool {
        self.scoped.has_exports
    }
    /// Resolve an ordinary trait path or a module-qualified implementation.
    pub(super) fn trait_selector(
        &self,
        from: usize,
        path: &[String],
    ) -> Option<(usize, Option<usize>)> {
        let declared = match self.lookup(from, path) {
            Ok((Target::Trait(id), _)) => Some(id),
            _ => None,
        };
        if self.scoped.has_exports
            && let Some((name, provider_path)) = path.split_last()
            && !provider_path.is_empty()
            && let Ok((Target::Module(provider), _)) = self.lookup(from, provider_path)
            && declared.is_none_or(|trait_id| self.traits[trait_id].module != provider)
            && let Some(trait_id) = self.provider_trait(from, provider, name, declared)
        {
            return Some((trait_id, Some(provider)));
        }
        declared.map(|id| (id, None))
    }

    pub(super) fn provider_trait(
        &self,
        from: usize,
        provider: usize,
        name: &str,
        declared: Option<usize>,
    ) -> Option<usize> {
        let mut ids = self
            .scoped
            .providers
            .get(&provider)?
            .iter()
            .filter_map(|&id| {
                let implementation = &self.scoped.implementations[id];
                if !implementation.exported
                    || !self.visible(from, provider, implementation.visibility)
                {
                    return None;
                }
                let key = &implementation.key;
                declared
                    .map_or_else(
                        || self.traits[key.trait_id].declaration.name == name,
                        |trait_id| key.trait_id == trait_id,
                    )
                    .then_some(key.trait_id)
            });
        let id = ids.next()?;
        ids.all(|other| other == id).then_some(id)
    }

    pub(super) fn implementation_visible(
        &self,
        from: usize,
        id: usize,
        provider: Option<usize>,
    ) -> bool {
        let implementation = &self.scoped.implementations[id];
        let selected=self.scoped.selections.get(&from)
            .and_then(|keys|keys.get(&implementation.key)).map(|&selected|id==selected);
        self.source_implementation_visible(from,implementation.module,implementation.visibility,provider,selected)
    }

    /// The same visibility authority is used by early source-pattern
    /// specialization and by fully materialized scoped implementations.
    pub(super) fn source_implementation_visible(&self,from:usize,module:usize,visibility:syntax::Visibility,provider:Option<usize>,selected:Option<bool>)->bool {
        let exported=!visibility.is_private();
        if exported&&!self.visible(from,module,visibility){return false;}
        if let Some(provider)=provider{return module==provider;}
        if let Some(selected)=selected{return selected;}
        !exported||from==module||self.scoped.imports.contains(&(from,module))
    }

    pub(crate) fn choose_associated_bound_instance(&self,from:usize,candidates:impl Iterator<Item=usize>,rejected:&[usize],forwarding:Option<usize>)->Result<Option<usize>,LookupError> {
        let candidates=candidates.collect::<Vec<_>>();
        let mut available=candidates.iter().map(|&function|(self.functions[function].bound_instance.as_ref().expect("trait instance").implementation,Some(function)))
            .chain(rejected.iter().copied().map(|id|(id,None)))
            .filter(|&(id,_)|forwarding==Some(id)||self.implementation_visible(from,id,None)).collect::<Vec<_>>();
        if let Some(forwarded)=forwarding {
            if available.iter().any(|&(id,_)|id==forwarded){available.retain(|&(id,_)|id==forwarded);}
        }
        if available.len()>1 {return Err(self.ambiguous("generic trait bound",available.into_iter().map(|(id,_)|id).collect()));}
        match available.pop() {
            None=>Ok(None),
            Some((_,Some(function)))=>Ok(Some(function)),
            Some((_,None))=>Err("selected implementation does not satisfy its associated output constraint".to_owned().into()),
        }
    }

    pub(crate) fn choose_bound_instance(
        &self,
        from: usize,
        candidates: impl Iterator<Item = usize>,
        forwarding: Option<usize>,
    ) -> Result<Option<usize>, LookupError> {
        let mut visible = None;
        let mut ambiguous = Vec::new();
        for function in candidates {
            let id = self.functions[function]
                .bound_instance
                .as_ref()
                .expect("trait instance")
                .implementation;
            if forwarding == Some(id) {
                return Ok(Some(function));
            }
            if self.implementation_visible(from, id, None) {
                if let Some((_, first)) = visible {
                    if ambiguous.is_empty() {
                        ambiguous.push(first);
                    }
                    ambiguous.push(id);
                } else {
                    visible = Some((function, id));
                }
            }
        }
        if ambiguous.is_empty() {
            Ok(visible.map(|(function, _)| function))
        } else {
            Err(self.ambiguous("generic trait bound", ambiguous))
        }
    }

    /// Select each side independently before testing associated output
    /// equality. Invalid-output candidates remain in the ambiguity set.
    pub(crate) fn choose_pair_side(&self,from:usize,candidates:&[(usize,bool)],name:&str)->Result<Option<(usize,bool)>,LookupError>{
        let visible=candidates.iter().copied().filter(|(id,_)|self.implementation_visible(from,*id,None)).collect::<Vec<_>>();
        if visible.len()>1{return Err(self.ambiguous(name,visible.iter().map(|(id,_)|*id).collect()));}
        Ok(visible.first().copied())
    }

    pub(crate) fn choose_bound_pair(&self,from:usize,candidates:impl Iterator<Item=usize>)->Result<Option<usize>,LookupError> {
        let mut pairs=Vec::new();let mut left=BTreeSet::new();let mut right=BTreeSet::new();
        for id in candidates {
            let Some(a)=self.functions[id].bound_instance.as_ref() else{continue;};let Some(b)=a.secondary.as_ref() else{continue;};
            // Both exact interfaces must be independently visible at the call site.
            if self.implementation_visible(from,a.implementation,None)&&self.implementation_visible(from,b.implementation,None){
                left.insert(a.implementation);right.insert(b.implementation);pairs.push(id);
            }
        }
        if left.len()>1{return Err(self.ambiguous("first generic trait bound",left.into_iter().collect()));}
        if right.len()>1{return Err(self.ambiguous("second generic trait bound",right.into_iter().collect()));}
        if pairs.len()>1{return Err("ambiguous concrete two-bound function".to_owned().into());}
        Ok(pairs.pop())
    }

    pub(crate) fn lookup_dot_method(
        &self,
        from: usize,
        receiver: &str,
        trait_filter: Option<usize>,
        method: &str,
        matches_receiver: impl Fn(usize) -> bool,
    ) -> Result<Option<usize>, LookupError> {
        let Some(methods) = self
            .scoped
            .dot_methods
            .get(receiver)
            .and_then(|methods| methods.get(method))
        else {
            return Ok(None);
        };
        let eligible = || {
            methods.iter().copied().filter(|&(id, function)| {
                trait_filter.is_none_or(|trait_id| self.implementation_trait(id) == trait_id)
                    && matches_receiver(function)
                    && self.implementation_visible(from, id, None)
            })
        };
        let selected = |id: usize| {
            self.scoped
                .selections
                .get(&from)
                .and_then(|keys| keys.get(&self.scoped.implementations[id].key))
                == Some(&id)
        };
        let prefer_selected =
            self.scoped.selections.contains_key(&from) && eligible().any(|(id, _)| selected(id));
        let mut denied = None;
        let mut applicable = eligible()
            .filter(|&(id, _)| !prefer_selected || selected(id))
            .filter(|&(_, function)| match self.method_denial(from, function) {
                Some(reason) => {
                    denied = Some(reason);
                    false
                }
                None => true,
            });
        let Some((id, function)) = applicable.next() else {
            return match denied {
                Some(reason) => Err(format!("method '{method}' {reason}").into()),
                None => Ok(None),
            };
        };
        if let Some((next, _)) = applicable.next() {
            let ids = std::iter::once(id)
                .chain(std::iter::once(next))
                .chain(applicable.map(|(id, _)| id))
                .collect();
            Err(self.ambiguous(method, ids))
        } else {
            Ok(Some(function))
        }
    }

    pub(crate) fn lookup_dot_selection(
        &self, from: usize, receiver: &str, trait_filter: Option<usize>, method: &str,
        matches_receiver: impl Fn(usize) -> bool, by_value: bool,
    ) -> Result<Option<DotSelection>, LookupError> {
        if trait_filter.is_none() {
            if let Some((index,template))=self.bound_methods.iter().enumerate().find(|(_,template)|
                matches!(template.outer,super::BoundMethodOwner::Inherent{..}) && template.receiver_key==receiver && template.name==method) {
                if !by_value { return Err(format!("method '{method}' requires a concrete by-value receiver").into()); }
                if !self.visible(from,template.owner,template.visibility) {
                    return Err(format!("method '{method}' {}",template.visibility.denial()).into());
                }
                return Ok(Some(DotSelection::Bound(index)));
            }
        }
        if !by_value || !self.bound_methods.iter().any(|template|matches!(template.outer,super::BoundMethodOwner::Trait(_)) && template.receiver_key==receiver && template.name==method) {
            return self.lookup_dot_method(from,receiver,trait_filter,method,matches_receiver)
                .map(|choice|choice.map(DotSelection::Ordinary));
        }
        let ordinary=self.scoped.dot_methods.get(receiver).and_then(|methods|methods.get(method))
            .into_iter().flatten().filter_map(|&(id,function)|
                matches_receiver(function).then_some((id,DotSelection::Ordinary(function))));
        let bounded=self.bound_methods.iter().enumerate().filter_map(|(index,template)|
            match template.outer {
                super::BoundMethodOwner::Trait(id) if by_value && template.receiver_key==receiver && template.name==method=>Some((id,DotSelection::Bound(index))),
                _=>None,
            });
        let eligible=ordinary.chain(bounded).filter(|&(id,_)|
            trait_filter.is_none_or(|trait_id|self.implementation_trait(id)==trait_id)
                && self.implementation_visible(from,id,None)).collect::<Vec<_>>();
        let selected=|id:usize|self.scoped.selections.get(&from)
            .and_then(|keys|keys.get(&self.scoped.implementations[id].key))==Some(&id);
        let prefer_selected=self.scoped.selections.contains_key(&from) && eligible.iter().any(|(id,_)|selected(*id));
        let mut denied=None;
        let mut applicable=eligible.into_iter().filter(|&(id,_)|!prefer_selected||selected(id))
            .filter(|&(_,candidate)|{
                let reason=match candidate {
                    DotSelection::Ordinary(function)=>self.method_denial(from,function),
                    DotSelection::Bound(index)=>{
                        let template=&self.bound_methods[index];
                        (!self.visible(from,template.owner,template.visibility)).then(||template.visibility.denial())
                    }
                };
                if let Some(reason)=reason{denied=Some(reason);false}else{true}
            });
        let Some((id,choice))=applicable.next() else {
            return match denied {
                Some(reason)=>Err(format!("method '{method}' {reason}").into()),
                None=>Ok(None),
            };
        };
        if let Some((next,_))=applicable.next(){
            Err(self.ambiguous(method,std::iter::once(id).chain(std::iter::once(next)).chain(applicable.map(|(id,_)|id)).collect()))
        }else{Ok(Some(choice))}
    }

    pub(crate) fn implementation_trait(&self, implementation: usize) -> usize {
        self.scoped.implementations[implementation].key.trait_id
    }

    pub(super) fn ambiguous(&self, name: &str, implementations: Vec<usize>) -> LookupError {
        LookupError {
            message: format!(
                "'{name}' matches more than one implementation. Select one with use impl or qualify the provider and concrete trait arguments"
            ),
            implementations,
        }
    }

    pub(crate) fn trait_error(&self, error: LookupError, at: Span) -> Diagnostic {
        let mut diagnostic = Diagnostic::error("HUE-T002", error.message, at);
        let mut providers: Vec<_> = error
            .implementations
            .into_iter()
            .map(|id| {
                let implementation = &self.scoped.implementations[id];
                let provider = self.qualified_module(implementation.module);
                let name = &self.traits[implementation.key.trait_id].declaration.name;
                let mut path = format!("{provider}::{name}");
                if !implementation.key.arguments.is_empty() {
                    path.push('<');
                    path.push_str(&implementation.key.arguments.join(", "));
                    path.push('>');
                }
                let label = format!("{path} for {}", implementation.key.receiver);
                (label, implementation.span, implementation.exported)
            })
            .collect();
        providers.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.start.cmp(&b.1.start)));
        for (label, span, exported) in providers {
            if exported {
                diagnostic.help.push(format!(
                    "Select this implementation with `use impl {label};`"
                ));
            }
            diagnostic.related.push(Related {
                span,
                message: label,
            });
        }
        diagnostic
    }
}

impl Loader<'_> {
    pub(super) fn resolve_impl_uses(&mut self) {
        for (module, span, trait_ty, target) in std::mem::take(&mut self.impl_uses) {
            match self.resolve_impl_use(module, &trait_ty, &target) {
                Ok(id) => {
                    let key = self.project.scoped.implementations[id].key.clone();
                    let selections = self.project.scoped.selections.entry(module).or_default();
                    match selections.entry(key) {
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            entry.insert(id);
                        }
                        std::collections::btree_map::Entry::Occupied(entry)
                            if *entry.get() != id =>
                        {
                            let previous = *entry.get();
                            let error = self
                                .project
                                .ambiguous("use impl selection", vec![previous, id]);
                            self.diagnostics.push(self.project.trait_error(error, span));
                        }
                        _ => {}
                    }
                }
                Err(message) => self
                    .diagnostics
                    .push(Diagnostic::error("HUE-R009", message, span)),
            }
        }
    }

    fn resolve_impl_use(
        &self,
        module: usize,
        trait_ty: &syntax::Type,
        target: &syntax::Type,
    ) -> Result<usize, String> {
        let project = &self.project;
        let (trait_path, args) =
            traits::trait_reference(trait_ty).ok_or("use impl needs a provider-qualified trait")?;
        let (name, provider_path) = trait_path
            .split_last()
            .ok_or("use impl needs a provider-qualified trait")?;
        if provider_path.is_empty() {
            return Err("use impl needs a provider module before the trait name".into());
        }
        let (Target::Module(provider), _) = project.lookup(module, provider_path)? else {
            return Err("use impl needs a provider module before the trait name".into());
        };
        let visible = match project.lookup(module, trait_path) {
            Ok((Target::Trait(id), _)) => Some(id),
            _ => None,
        };
        let trait_id = project
            .provider_trait(module, provider, name, visible)
            .ok_or_else(|| {
                format!(
                    "'{}' does not identify one trait implemented by that provider",
                    trait_path.join("::")
                )
            })?;
        let trait_entry = &project.traits[trait_id];
        let input_arity=trait_entry.declaration.input_generics().len();
        let arguments = project
            .trait_argument_keys(module, args, input_arity, None)
            .ok_or("use impl needs the trait's concrete type arguments")?;
        let receiver = traits::concrete_type_key(target, &|path| project.record_key(module, path))
            .ok_or("use impl needs a supported concrete receiver type")?;
        let key = Key {
            trait_id,
            receiver,
            arguments,
        };
        let selected=project.scoped.providers[&provider]
            .iter()
            .copied()
            .find(|&id| {
                let implementation = &project.scoped.implementations[id];
                implementation.exported
                    && implementation.key == key
                    && self
                        .project
                        .visible(module, provider, implementation.visibility)
            })
            .ok_or_else(|| {
                format!(
                    "no implementation matches the selected trait arguments and receiver in '{}'",
                    project.qualified_module(provider)
                )
            })?;
        let constraints=super::associated::bound_output_constraints(project,module,trait_id,trait_ty,"<no type parameter>")?;
        let full=&project.scoped.implementations[selected].full_arguments;
        if !constraints.iter().all(|(index,key)|full.get(input_arity+*index)==Some(key)){
            return Err("selected implementation does not satisfy its associated output constraint".into());
        }
        Ok(selected)
    }
}
