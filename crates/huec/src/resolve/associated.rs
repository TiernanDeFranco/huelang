//! Specialize associated-output traits to ordinary, concrete Hue trait implementations.
//! The output is a type, not a compiler-known converter. All method bodies
//! still go through trait checking, verification and the usual backends.
use super::{Binding, Loader, Project, RecordEntry, Symbol, Target};
use crate::{
    diag::{Diagnostic, Related, Span},
    syntax::{
        AssociatedValue, ExprKind as E, ImplDecl, StructDecl, Type, TypeKind as T, Visibility,
    },
    traits::{self, Node},
};
use std::{collections::{BTreeMap, BTreeSet},path::PathBuf};

type Impl = (usize, Span, Visibility, ImplDecl);
type Key = (usize, String);
type Bindings = BTreeMap<String, Type>;
type LocalTypes = BTreeMap<String, Option<Type>>;

/// A compiler-owned semantic demand carries only stable nominal identities.
/// It cannot authorize an implementation, suppress a visibility check, or
/// create an executable function outside ordinary resolver/sema verification.
#[derive(Clone,Debug,PartialEq,Eq,PartialOrd,Ord)]
pub(super) struct DeclKey { file:PathBuf, owner:String, name:String }
impl DeclKey {
    fn new(p:&Project,module:usize,name:&str)->Self {Self{file:p.modules[module].path.clone(),owner:p.qualified_module(module),name:name.into()}}
    fn module(&self,p:&Project)->Option<usize>{
        let mut matches=p.modules.iter().enumerate().filter(|(id,m)|m.path==self.file&&p.qualified_module(*id)==self.owner).map(|(id,_)|id);
        let first=matches.next()?;matches.next().is_none().then_some(first)
    }
    fn trait_id(&self,p:&Project)->Option<usize>{
        let module=self.module(p)?;let mut matches=p.traits.iter().enumerate().filter(|(_,t)|t.module==module&&t.declaration.name==self.name).map(|(id,_)|id);
        let first=matches.next()?;matches.next().is_none().then_some(first)
    }
    fn pair_index(&self,p:&Project)->Option<usize>{
        let module=self.module(p)?;let mut matches=p.bound_functions.iter().enumerate().filter(|(_,f)|f.module==module&&f.function.name==self.name&&f.pair_input.is_some()).map(|(id,_)|id);
        let first=matches.next()?;matches.next().is_none().then_some(first)
    }
}
#[derive(Clone,Debug,PartialEq,Eq,PartialOrd,Ord)]
pub(super) enum DemandType { Unit,Scalar(String),Record(DeclKey,Vec<DemandType>),Option(Box<DemandType>),Inline(Box<DemandType>,usize),Tuple(Vec<DemandType>) }
impl DemandType {
    fn from_typed(p:&Project,ty:&crate::ir::Type)->Option<Self>{
        if !crate::generics::supported_argument(ty)||crate::generics::substitute(ty,&|_|None).is_none(){return None;}
        fn walk(p:&Project,ty:&crate::ir::Type,depth:usize,nodes:&mut usize)->Option<DemandType>{
            use crate::ir::Type as I;
            *nodes+=1;if depth>32||*nodes>128{return None;}
            Some(match ty {
                I::Unit=>DemandType::Unit,
                I::Int(_)|I::Bool|I::Char|I::CFloat(32|64)=>{
                    let key=traits::typed_type_key(ty)?;if !traits::is_named_concrete(&key){return None;}DemandType::Scalar(key)
                }
                I::Record(record) if record.tuple=>DemandType::Tuple(record.fields.iter().map(|f|walk(p,&f.ty,depth+1,nodes)).collect::<Option<Vec<_>>>()?),
                I::Record(record)=>{
                    let mut matches=p.records.iter().filter(|entry| entry.module==record.module && format!("{}::{}",p.qualified_module(entry.module),entry.declaration.name)==record.name);
                    let entry=matches.next()?;if matches.next().is_some()||entry.declaration.generics.len()!=record.type_args.len()||entry.declaration.capacity_param.is_some(){return None;}
                    let key=DeclKey::new(p,entry.module,&entry.declaration.name);
                    DemandType::Record(key,record.type_args.iter().map(|t|walk(p,t,depth+1,nodes)).collect::<Option<Vec<_>>>()?)
                }
                I::Option(t)=>DemandType::Option(Box::new(walk(p,t,depth+1,nodes)?)),
                I::Inline(t,n)=>DemandType::Inline(Box::new(walk(p,t,depth+1,nodes)?),*n),
                _=>return None,
            })
        }
        walk(p,ty,0,&mut 0)
    }
    fn syntax(&self,p:&mut Project,module:usize,span:Span)->Option<Type>{
        let kind=match self {
            Self::Unit=>T::Unit,
            Self::Scalar(name) if traits::is_named_concrete(name)=>T::Named(vec![name.clone()]),
            Self::Scalar(_)=>return None,
            Self::Record(key,args)=>{
                let owner=key.module(p)?;let mut matches=p.records.iter().enumerate().filter(|(_,entry)|entry.module==owner&&entry.declaration.name==key.name);
                let (id,entry)=matches.next()?;if matches.next().is_some()||entry.declaration.generics.len()!=args.len()||entry.declaration.capacity_param.is_some(){return None;}
                let name=bind_record(p,module,id);let types=args.iter().map(|ty|ty.syntax(p,module,span)).collect::<Option<Vec<_>>>()?;
                if types.is_empty(){T::Named(vec![name])}else{T::Generic(vec![name],types)}
            }
            Self::Option(ty)=>T::Option(Box::new(ty.syntax(p,module,span)?)),
            Self::Inline(ty,n)=>T::InlineArray(Box::new(ty.syntax(p,module,span)?),*n),
            Self::Tuple(types)=>T::Tuple(types.iter().map(|ty|ty.syntax(p,module,span)).collect::<Option<Vec<_>>>()?),
        };Some(Type{kind,span})
    }
}
#[derive(Clone,Debug,PartialEq,Eq,PartialOrd,Ord)]
pub(super) enum Demand { Witness(DeclKey,DemandType),Pair(DeclKey,DemandType,DemandType) }
impl Project {
    fn queue_bound_demand(&self,demand:Demand){
        if !self.attempted_bound_demands.contains(&demand){self.value_requests.lock().expect("specialization worklist").insert(super::ValueRequest::bound(demand));}
    }
    pub(crate) fn request_bound_witness(&self,template:usize,input:&crate::ir::Type){
        let Some(template)=self.bound_methods.get(template) else{return;};
        let Some(receiver)=traits::typed_type_key(input) else{return;};
        if template.instances.contains_key(&receiver)||!self.open_bound_traits.contains(&template.bound){return;}
        let Some(ty)=DemandType::from_typed(self,input) else{return;};let entry=&self.traits[template.bound];
        self.queue_bound_demand(Demand::Witness(DeclKey::new(self,entry.module,&entry.declaration.name),ty));
    }
    pub(crate) fn request_bound_pair(&self,caller:usize,template:&super::BoundFunction,first:&crate::ir::Type,second:&crate::ir::Type){
        let (Some(a),Some(b))=(traits::typed_type_key(first),traits::typed_type_key(second)) else{return;};
        if template.pair_instances.contains_key(&(a.clone(),b.clone())){return;}
        let Some((at,bt))=template.pair_traits else{return;};let from=self.functions[caller].module;
        // Missing exact type pairs only. Existing but invisible candidates do
        // not gain visibility by requesting a replay.
        let possible=|trait_id,receiver:&str|self.open_bound_traits.contains(&trait_id)||self.scoped.implementations.iter().enumerate().any(|(id,imp)|imp.key.trait_id==trait_id&&imp.key.receiver==receiver&&self.implementation_visible(from,id,None));
        if !possible(at,&a)||!possible(bt,&b){return;}
        let (Some(a),Some(b))=(DemandType::from_typed(self,first),DemandType::from_typed(self,second)) else{return;};
        self.queue_bound_demand(Demand::Pair(DeclKey::new(self,template.module,&template.function.name),a,b));
    }
}


#[derive(Default)]
struct Specializations {
    patterns: BTreeMap<usize, Vec<Impl>>,
    pending: BTreeSet<Key>,
    outputs: BTreeMap<Key, (usize, Vec<Type>)>,
    repeated_locals: usize,
    reflected: Vec<(String,Type,usize)>,
    reflected_steps: usize,
    method_bounds: bool,
    // Only actual projections through a selected layout contribute field names.
    // This path is diagnostic context, not part of specialization identity.
    layout_path: String,
}

pub(super) fn lower(loader: &mut Loader<'_>,requests:Option<&BTreeSet<super::ValueRequest>>) {
    if !loader
        .impls
        .iter()
        .any(|(_, _, _, i)| i.associated.is_some() || i.is_open_pattern())
        && !loader
            .project
            .traits
            .iter()
            .any(|t| t.declaration.associated.is_some())
        && !loader.project.bound_functions.iter().any(|f|f.function.second_trait_bound.is_some())
    {
        return;
    }
    let mut state = Specializations {
        method_bounds: !loader.pending_inherent_method_bounds.is_empty() || loader.project.traits.iter().any(|entry| entry.declaration.methods.iter()
            .any(|method| method.function.trait_bound.is_some())),
        ..Specializations::default()
    };
    let mut concrete = Vec::new();
    // Ordinary traits can use the same demand-materialized witnesses. No
    // synthetic associated output is introduced for a plain interface.
    let plain_ids: BTreeSet<usize> = loader.impls.iter().filter_map(|(module,_,_,item)| {
        if item.associated.is_some() || !item.is_open_pattern(){return None;}
        let (path,args)=traits::trait_reference(&item.trait_ty)?;
        let (Target::Trait(id),_)=loader.project.lookup(*module,path).ok()? else{return None;};
        let decl=&loader.project.traits[id].declaration;
        (args.is_empty() && decl.generics.is_empty() && decl.associated.is_none()).then_some(id)
    }).collect();
    for (module, span, visibility, item) in std::mem::take(&mut loader.impls) {
        let maybe_trait = traits::trait_reference(&item.trait_ty)
            .and_then(|(path, _)| associated(&loader.project, module, path));
        let Some(def) = &item.associated else {
            let plain_id=traits::trait_reference(&item.trait_ty).and_then(|(path,_)| {
                let (Target::Trait(id),_)=loader.project.lookup(module,path).ok()? else{return None;};
                plain_ids.contains(&id).then_some(id)
            });
            if let Some(id)=plain_id {
                let (types,capacity)=item.pattern_params();
                let mut names=BTreeSet::new();
                let mut target=item.target.clone();
                let mut used=BTreeSet::new();
                traits::visit_type(&mut target,&mut |node| if let Node::Ty(t)=node {
                    if let T::Named(path)=&t.kind && let [n]=path.as_slice() {used.insert(n.clone());}
                });
                let valid=types.iter().all(|n| n!="Self" && !traits::is_named_concrete(n) && used.contains(n) && names.insert(n))
                    && valid_capacity_pattern(&item.target,capacity)
                    && capacity.is_none_or(|n| n!="Self" && !names.iter().any(|t| t.as_str()==n) && has_extent(&item.target,n));
                if !valid || !visibility.is_private() || !matches!(&item.trait_ty.kind,T::Named(_)) {
                    loader.diagnostics.push(Diagnostic::error("HUE-R009","open ordinary trait impl requires a private, parameter-free interface and distinct receiver parameters",span));
                    continue;
                }
                if !item.is_open_pattern(){concrete.push((id,module,item.target.clone(),span));}
                state.patterns.entry(id).or_default().push((module,span,visibility,item));
            } else if let Some(id) = maybe_trait {
                loader.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    format!(
                        "implementation must define associated types '{}'",
                        loader.project.traits[id].declaration.associated_names().cloned().collect::<Vec<_>>().join(", ")
                    ),
                    span,
                ));
            } else if item.is_open_pattern() {
                loader.diagnostics.push(Diagnostic::error("HUE-R009","open impl needs a supported named trait without explicit type arguments",span));
            } else {
                loader.impls.push((module, span, visibility, item));
            }
            continue;
        };
        let Some(id) = maybe_trait else {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!(
                    "expected a visible trait declaring associated type '{}'",
                    def.name
                ),
                span,
            ));
            continue;
        };
        let decl = &loader.project.traits[id].declaration;
        let declared_names = decl.associated_names().collect::<BTreeSet<_>>();
        let defined_names = def.names().collect::<BTreeSet<_>>();
        if declared_names != defined_names
            || defined_names.len() != 1 + def.additional.len()
            || !matches!(&item.trait_ty.kind, T::Named(_))
            || !visibility.is_private()
        {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!(
                    "use an unscoped impl of '{}' and define exactly the associated types '{}'",
                    decl.name,
                    decl.associated_names().cloned().collect::<Vec<_>>().join(", ")
                ),
                span,
            ));
            continue;
        }
        let mut names = BTreeSet::new();
        if def.generics.iter().any(|name| {
            name == "Self"
                || declared_names.contains(name)
                || traits::is_named_concrete(name)
                || !names.insert(name)
        }) {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "duplicate or reserved implementation parameter",
                span,
            ));
            continue;
        }
        if let Some(n) = &def.capacity
            && (names.contains(n)
                || declared_names.contains(n)
                || n == "Self"
                || !has_extent(&item.target,n))
        {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "an extent parameter must be distinct and bind a fixed-array length in the receiver",
                span,
            ));
            continue;
        }
        if !valid_capacity_pattern(&item.target,def.capacity.as_deref()) {
            loader.diagnostics.push(Diagnostic::error("HUE-R009","receiver extent patterns must name their declared capacity parameter directly",span));
            continue;
        }
        if def.generics.is_empty() && def.capacity.is_none() {
            concrete.push((id, module, item.target.clone(), span));
        }
        state
            .patterns
            .entry(id)
            .or_default()
            .push((module, span, visibility, item));
    }
    for (id, module, ty, span) in concrete {
        state.project(loader, module, id, ty, span);
    }
    loader.project.open_bound_traits=state.patterns.iter().filter_map(|(id,items)|items.iter().any(|item|item.3.is_open_pattern()).then_some(*id)).collect();
    if let Some(requests)=requests {
        for demand in requests.iter().filter_map(|request|request.bound.as_ref()){
            loader.project.attempted_bound_demands.insert(demand.clone());
            match demand {
                Demand::Witness(key,ty)=>{
                    let Some(id)=key.trait_id(&loader.project) else{continue;};
                    if !loader.project.open_bound_traits.contains(&id){continue;}
                    let entry=&loader.project.traits[id];let (module,span)=(entry.module,entry.span);
                    if let Some(ty)=ty.syntax(&mut loader.project,module,span){state.demand_trait(loader,module,id,ty,span);}
                }
                Demand::Pair(key,a,b)=>{
                    let Some(index)=key.pair_index(&loader.project) else{continue;};
                    let template=&loader.project.bound_functions[index];let f=&template.function;let (module,span)=(template.module,template.span);
                    let resolve=|bound:&Type|traits::trait_reference(bound).and_then(|(path,args)|if args.is_empty(){match loader.project.lookup(module,path).ok()?.0{Target::Trait(id)=>Some(id),_=>None}}else{None});
                    let (Some(at),Some(bt))=(f.trait_bound.as_ref().and_then(resolve),f.second_trait_bound.as_ref().and_then(resolve)) else{continue;};
                    let (Some(a),Some(b))=(a.syntax(&mut loader.project,module,span),b.syntax(&mut loader.project,module,span)) else{continue;};
                    let (Some(ak),Some(bk))=(self::key(&loader.project,module,&a),self::key(&loader.project,module,&b)) else{continue;};
                    loader.project.bound_functions[index].pair_demands.insert((ak,bk));
                    state.demand_trait(loader,module,at,a,span);state.demand_trait(loader,module,bt,b,span);
                }
            }
        }
    }

    for i in 0..loader.project.type_aliases.len() {
        let (module, _, mut ty) = loader.project.type_aliases[i].clone();
        traits::visit_type(&mut ty, &mut |n| state.rewrite(loader, module, n));
        loader.project.type_aliases[i].2 = ty;
    }
    for i in 0..loader.project.records.len() {
        let module = loader.project.records[i].module;
        let mut fields = loader.project.records[i].declaration.fields.clone();
        for field in &mut fields {
            traits::visit_type(&mut field.ty, &mut |n| state.rewrite(loader, module, n));
        }
        loader.project.records[i].declaration.fields = fields;
    }
    let mut functions = std::mem::take(&mut loader.project.functions);
    for entry in &mut functions {
        traits::visit_function(&mut entry.function, |n| {
            state.rewrite(loader, entry.module, n)
        });
    }
    // Restore function entries during discovery: callee return layouts and
    // cross-package visibility can now be resolved without speculative typing.
    loader.project.functions = functions;
    if state.patterns.values().flatten().any(|item| item.3.is_open_pattern())
        || loader.project.bound_functions.iter().any(|f|f.function.second_trait_bound.is_some())
    {
        for index in 0..loader.project.functions.len() {
            let entry=loader.project.functions[index].clone();
            state.seed_bound_calls(loader, entry.module, &entry.function, None);
        }
        // A concrete method can contain another concrete generic receiver.
        // Process the growing list once; specialization is memoized and bounded.
        let mut index=0;
        while index<loader.impls.len() {
            let (module,_,_,implementation)=loader.impls[index].clone();
            index+=1;
            for method in implementation.methods {
                state.seed_bound_calls(loader,module,&method.function,Some(&implementation.target));
            }
        }
    }
    let mut functions=std::mem::take(&mut loader.project.functions);
    export_adapters(loader, &mut state, &mut functions);
    loader.project.functions = functions;
}

fn associated(p: &Project, module: usize, path: &[String]) -> Option<usize> {
    let (Target::Trait(id), _) = p.lookup(module, path).ok()? else {
        return None;
    };
    p.traits[id].declaration.associated.as_ref().map(|_| id)
}

fn associated_index(p: &Project, id: usize, name: &str) -> Option<usize> {
    p.traits[id].declaration.associated_names().position(|member| member==name)
}

fn key(p: &Project, m: usize, t: &Type) -> Option<String> {
    traits::concrete_type_key(t, &|path| p.record_key(m, path))
}

/// Bind an unspellable name to an already resolved record. A type argument
/// from another package must keep its identity, even under a local alias.
fn bind_record(p: &mut Project, module: usize, id: usize) -> String {
    let name = format!("<associated record {id}>");
    let span = p.records[id].span;
    p.modules[module]
        .names
        .entry(name.clone())
        .or_insert(Binding {
            span,
            visibility: Visibility::Private,
            symbol: Symbol::Definition(Target::Record(id)),
        });
    name
}

fn rebind(p: &mut Project, from: usize, to: usize, ty: Type) -> Type {
    rebind_parameters(p,from,to,ty,&Bindings::new())
}

fn rebind_parameters(p:&mut Project,from:usize,to:usize,ty:Type,bindings:&Bindings)->Type {
    // Expand aliases while they are still meaningful in their home module.
    // Bound total work as well as depth for alias trees, not just cycles.
    fn expand(p: &mut Project, from: usize, to: usize, mut ty: Type, left: &mut usize,bindings:&Bindings) -> Type {
        traits::visit_type(&mut ty, &mut |n| {
            let Node::Ty(t) = n else { return };
            // These arguments already belong to `to`; don't resolve them again
            // in the declaration's module or confuse a generic with an alias.
            if let T::Named(path)=&t.kind && path.len()==1 && let Some(actual)=bindings.get(&path[0]) {
                t.kind=actual.kind.clone();return;
            }
            if let T::Named(path) = &t.kind
                && let Some((owner, value)) = p.lookup_alias(from, path)
            {
                if *left == 0 {
                    t.kind = T::Error;
                    return;
                }
                *left -= 1;
                t.kind = expand(p, owner, to, value.clone(), left,&Bindings::new()).kind;
            } else if from != to
                && let T::Named(path) | T::Generic(path, _) = &mut t.kind
                && let Ok(id) = p.lookup_record(from, path)
            {
                *path = vec![bind_record(p, to, id)];
            } else if from != to
                && let T::Named(path) = &mut t.kind
                && let Ok((target @ Target::Standard(super::StandardItem::String, owner), _)) =
                    p.lookup(from, path)
            {
                // Owned String is a standard target, not a Record. Transport
                // its resolved identity, not the spelling/import in the
                // implementation module (which may be absent or shadowed).
                let name = format!("<associated standard String {owner}>");
                p.modules[to].names.entry(name.clone()).or_insert(Binding {
                    span: t.span,
                    visibility: Visibility::Private,
                    symbol: Symbol::Definition(target),
                });
                *path = vec![name];
            }
        });
        ty
    }
    expand(p, from, to, ty, &mut 64,bindings)
}

fn bound_member(project:&Project,module:usize,trait_id:usize,parameter:&str,ty:&Type)->Option<usize>{
    let parameter_type=|t:&Type|matches!(&t.kind,T::Named(path) if path.as_slice()==[parameter]);
    let member=match &ty.kind {
        T::Generic(path,args) if args.len()==1 && parameter_type(&args[0])=>path.split_last().and_then(|(member,trait_path)|(associated(project,module,trait_path)==Some(trait_id)).then_some(member)),
        T::Named(path)=>match path.as_slice(){[owner,member] if owner==parameter=>Some(member),_=>None},
        _=>None,
    }?;
    associated_index(project,trait_id,member)
}

/// Replace only projections of the bound receiver and its selected trait.
/// The concrete implementing type and associated layout already went through
/// ordinary coherence and associated-implementation validation. Preserve the
/// method witness and let the normal type checker/verifier check each body.
pub(super) fn lower_bound_projection(
    project: &mut Project, module: usize, function: &mut crate::syntax::Function,
    trait_id: usize, parameter: &str, receiver_module: usize, receiver_key: &str, outputs: &[Type],
) {
    let names=project.traits[trait_id].declaration.associated_names().cloned().collect::<Vec<_>>();
    if names.is_empty() || names.len()!=outputs.len() { return; }
    let outputs=outputs.iter().cloned().map(|output| rebind(project, receiver_module, module, output)).collect::<Vec<_>>();
    let parameter_type = |t: &Type| matches!(&t.kind, T::Named(path) if path.as_slice() == [parameter]);
    traits::visit_function(function, |node| match node {
        Node::Ty(ty) => {
            if let Some(index)=bound_member(project,module,trait_id,parameter,ty) { ty.kind=outputs[index].kind.clone(); }
        }
        Node::Expr(e) => {
            if let E::TraitMethodPath(call) = &mut e.kind
                && call.target.is_none() && call.arguments.len() == 1 && parameter_type(&call.arguments[0])
                && associated(project, module, &call.trait_path) == Some(trait_id) {
                call.target = Some(receiver_key.to_owned());
                call.arguments = outputs.clone();
            }
        }
    });
}

fn has_extent(ty:&Type,name:&str)->bool{
    let mut ty=ty.clone();let mut found=false;
    traits::visit_type(&mut ty,&mut |node| if let Node::Ty(t)=node {
        if matches!(&t.kind,T::ArrayParam(_,n) if n==name)
            || matches!(&t.kind,T::CapacityExpression(_,_,extent) if matches!(&extent.kind,E::Path(p) if p.as_slice()==[name]))
        {found=true;}
    });
    found
}

fn valid_capacity_pattern(ty:&Type,capacity:Option<&str>)->bool{
    let mut shape=ty.clone();let mut valid=true;
    traits::visit_type(&mut shape,&mut |node| if let Node::Ty(t)=node {
        match &t.kind {
            T::ArrayParam(_,name)=>valid &= capacity==Some(name.as_str()),
            T::CapacityExpression(_,_,extent)=>valid &= matches!(&extent.kind,E::Path(p) if capacity.is_some_and(|n|p.as_slice()==[n])),
            T::ArrayExtent(..)=>valid=false,
            _=>{}
        }
    });valid
}

// Recover record identity from the resolved concrete capacity type. An
// alias or another record with identical fields cannot inherit the witness.
fn capacity_instance<'a>(p:&Project,module:usize,ty:&'a Type)->Option<(usize,&'a [Type],usize)> {
    match &ty.kind {
        T::CapacityGeneric(path,payload,n)=>{
            let mut selected=path.clone();selected.push(crate::syntax::value_member(&[*n]));
            Some((p.lookup_record(module,&selected).ok()?,payload,*n))
        }
        T::Named(path)=>{
            let id=p.lookup_record(module,path).ok()?;
            let n=path.last().and_then(|member|crate::syntax::capacity_value(member))
                .or_else(||p.capacity_records.iter().find_map(|((_,n),record)|(*record==id).then_some(*n)))
                .or_else(||p.inline_strings.iter().find_map(|(n,instance)|(instance.record==id).then_some(*n)))?;
            Some((id,&[],n))
        }
        _=>None,
    }
}

// Match every occurrence of the single extent binder across the receiver
// shape. Repeated occurrences must describe the same actual length.
fn bound_extent(p:&Project,source:usize,pattern:&Type,actual:&Type,name:&str)->Option<usize>{
    fn bind(found:&mut Option<usize>,n:usize)->bool{
        if found.is_some_and(|prior|prior!=n){return false;}*found=Some(n);true
    }
    fn walk(p:&Project,source:usize,pattern:&Type,actual:&Type,name:&str,found:&mut Option<usize>)->bool{
        match (&pattern.kind,&actual.kind) {
            (T::ArrayParam(x,n),T::InlineArray(y,count)) if n==name=>{
                bind(found,*count)&&walk(p,source,x,y,name,found)
            }
            (T::CapacityExpression(_,payload,extent),_) if matches!(&extent.kind,E::Path(path) if path.as_slice()==[name])=>{
                let Some((_,actual_payload,count))=capacity_instance(p,source,actual) else{return false;};
                bind(found,count)&&payload.len()==actual_payload.len()&&payload.iter().zip(actual_payload).all(|(x,y)|walk(p,source,x,y,name,found))
            }
            (T::InlineArray(x,_),T::InlineArray(y,_))|(T::Option(x),T::Option(y))|(T::Slice(x),T::Slice(y))|(T::HeapArray(x),T::HeapArray(y))
            |(T::Pointer{inner:x,..},T::Pointer{inner:y,..})=>walk(p,source,x,y,name,found),
            (T::Tuple(a),T::Tuple(b))|(T::Generic(_,a),T::Generic(_,b))=>a.len()==b.len()&&a.iter().zip(b).all(|(x,y)|walk(p,source,x,y,name,found)),
            _=>!has_extent(pattern,name),
        }
    }
    let mut found=None;
    walk(p,source,pattern,actual,name,&mut found).then_some(found).flatten()
}
fn capacity_matches(p:&Project,source:usize,pattern:&Type,actual:&Type,name:Option<&str>)->bool{
    name.is_none_or(|name|bound_extent(p,source,pattern,actual,name).is_some())
}

fn unify(
    p: &Project,
    m: usize,
    pattern: &Type,
    source: usize,
    actual: &Type,
    names: &[String],
    args: &mut Bindings,
) -> bool {
    let mut child = |pat: &Type, ty: &Type| unify(p, m, pat, source, ty, names, args);
    match (&pattern.kind, &actual.kind) {
        (T::Named(path), _) if path.len() == 1 && names.contains(&path[0]) => {
            match args.get(&path[0]) {
                Some(old) => key(p, source, old) == key(p, source, actual),
                None => {
                    args.insert(path[0].clone(), actual.clone());
                    true
                }
            }
        }
        (T::Option(a), T::Option(b)) | (T::HeapArray(a),T::HeapArray(b)) => child(a, b),
        (T::Pointer{mutable:a,inner:x}, T::Pointer{mutable:b,inner:y}) => a==b && child(x,y),
        (T::Slice(a), T::Slice(b)) => child(a,b),
        (T::ArrayParam(a, _), T::InlineArray(b, _)) => child(a, b),
        (T::InlineArray(a, n), T::InlineArray(b, k)) => n == k && child(a, b),
        (T::CapacityGeneric(path,payload,n),_)=>{
            let Some((id,actual_payload,actual_n))=capacity_instance(p,source,actual) else{return false;};
            let mut selected=path.clone();selected.push(crate::syntax::value_member(&[*n]));
            *n==actual_n && p.lookup_record(m,&selected).ok()==Some(id) && payload.len()==actual_payload.len()
                && payload.iter().zip(actual_payload).all(|(a,b)|child(a,b))
        }
        (T::CapacityExpression(path,payload,extent),_) if matches!(&extent.kind,E::Path(_))=>{
            let Some((id,actual_payload,n))=capacity_instance(p,source,actual) else{return false;};
            let mut selected=path.clone();selected.push(crate::syntax::value_member(&[n]));
            p.lookup_record(m,&selected).ok()==Some(id) && payload.len()==actual_payload.len()
                && payload.iter().zip(actual_payload).all(|(a,b)|child(a,b))
        }
        (T::Tuple(a), T::Tuple(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| child(a, b))
        }
        (T::Generic(x, a), T::Generic(y, b)) => {
            p.record_key(m, x)
                .is_some_and(|k| Some(k) == p.record_key(source, y))
                && a.len() == b.len()
                && a.iter().zip(b).all(|(a, b)| child(a, b))
        }
        _ => key(p, m, pattern).is_some_and(|k| Some(k) == key(p, source, actual)),
    }
}

impl Specializations {
    // Early discovery is not type checking: use only declared or directly
    // propagated layouts and preserve normal verification of the actual call.
    fn seed_bound_calls(&mut self, loader: &mut Loader<'_>, module: usize, function: &crate::syntax::Function, receiver: Option<&Type>) {
        if !function.generics.is_empty() || !function.value_params.is_empty() { return; }
        let locals = function.params.iter().map(|p| {
            let mut ty=p.ty.clone();
            // Ordinary trait methods are materialized before resolve_impls.
            // The declared Self is the concrete impl target for discovery only.
            if let Some(receiver)=receiver {
                traits::visit_type(&mut ty,&mut |node|if let Node::Ty(t)=node {
                    if matches!(&t.kind,T::Named(path) if path.as_slice()==["Self"]) {
                        t.kind=receiver.kind.clone();
                    }
                });
            }
            (p.name.clone(),Some(ty))
        }).collect();
        self.discover_block(loader,module,&function.body,locals);
    }

    // Project only fields of the exact known nominal record or selected enum
    // payload. Every name introduced by the pattern is shadowed independently
    // of whether we can discover its type. No unverified runtime value is used.
    fn nominal_parts(p:&Project,module:usize,ty:&Type)->Option<(usize,Vec<Type>)>{
        match &ty.kind {
            T::Named(path)=>Some((p.lookup_record(module,path).ok()?,Vec::new())),
            T::Generic(path,args)=>Some((p.lookup_record(module,path).ok()?,args.clone())),
            _=>None,
        }
    }

    fn pattern_fields(loader:&mut Loader<'_>,module:usize,known:&Type,base:usize,layout:usize)->Option<Vec<(String,Option<Type>)>> {
        let (id,args)=Self::nominal_parts(&loader.project,module,known)?;
        if id!=base{return None;}
        let entry=loader.project.records.get(layout)?;
        let (owner,decl)=(entry.module,entry.declaration.clone());
        if decl.capacity_param.is_some() || decl.generics.len()!=args.len(){return None;}
        let bindings=decl.generics.into_iter().zip(args).collect::<Bindings>();
        Some(decl.fields.into_iter().map(|field| {
            let ty=if loader.project.visible(module,owner,field.visibility){
                let t=rebind_parameters(&mut loader.project,owner,module,field.ty,&bindings);
                key(&loader.project,module,&t).map(|_|t)
            }else{None};(field.name,ty)
        }).collect())
    }

    fn local_type(&self,loader: &mut Loader<'_>, module: usize, expr: &crate::syntax::Expr, locals: &LocalTypes) -> Option<Type> {
        use crate::syntax::UnOp;
        match &expr.kind {
            E::Path(path) if path.len()==1 => locals.get(&path[0])?.clone(),
            E::Unary(op @ (UnOp::Addr|UnOp::AddrMut), inner) => Some(Type {
                kind:T::Pointer{mutable:*op==UnOp::AddrMut,inner:Box::new(self.local_type(loader,module,inner,locals)?)},span:expr.span,
            }),
            E::Unary(UnOp::Deref,inner) => {
                let Type{kind:T::Pointer{inner,..},..}=self.local_type(loader,module,inner,locals)? else {return None;};
                Some(*inner)
            }
            // This built-in operation has exactly the payload layout of its
            // Option receiver. No assumptions about presence are introduced;
            // the ordinary verifier still checks the unwrap.
            E::Method(receiver,name,args,_) if name=="inner" && args.is_empty() => {
                let ty=self.local_type(loader,module,receiver,locals)?;
                let ty=rebind(&mut loader.project,module,module,ty);
                if let T::Option(inner)=ty.kind {Some(*inner)}else{None}
            }
            E::Tuple(values) => Some(Type { kind:T::Tuple(values.iter().map(|v|self.local_type(loader,module,v,locals)).collect::<Option<Vec<_>>>()?),span:expr.span }),
            E::Field(base,name,_) => {
                let ty=self.local_type(loader,module,base,locals)?;
                let ty=rebind(&mut loader.project,module,module,ty);
                let ty=match ty.kind{T::Pointer{inner,..}=>*inner,_=>ty};
                let (id,_)=Self::nominal_parts(&loader.project,module,&ty)?;
                // Enum parent fields contain compiler-private representation.
                if loader.project.enums.contains_key(&id){return None;}
                Self::pattern_fields(loader,module,&ty,id,id)?.into_iter().find(|(field,_)|field==name)?.1
            }
            E::Record(path,fields) => {
                if loader.project.lookup_variant(module,path).is_some(){return None;}
                let id=loader.project.lookup_record(module,path).ok()?;
                let entry=loader.project.records.get(id)?;
                if entry.declaration.capacity_param.is_some(){return None;}
                if entry.declaration.generics.is_empty(){return Some(Type{kind:T::Named(path.clone()),span:expr.span});}
                let (owner,declaration)=(entry.module,entry.declaration.clone());
                let mut bindings=Bindings::new();
                for literals in [false,true] {
                    for init in fields {
                        let field=declaration.fields.iter().find(|f|f.name==init.name)?;
                        let mut unresolved=false;
                        let mut ty=field.ty.clone();
                        traits::visit_type(&mut ty,&mut |node| if let Node::Ty(t)=node {
                            if let T::Named(p)=&t.kind && p.len()==1 && declaration.generics.contains(&p[0]) && !bindings.contains_key(&p[0]) {unresolved=true;}
                        });
                        if !unresolved{continue;}
                        let known=if literals {
                            let name=match &init.value.kind {E::Int(_)=>"i32",E::Float{..}=>"f64",E::Bool(_)=>"bool",E::Char(_)=>"char",_=>continue};
                            Some(Type{kind:T::Named(vec![name.into()]),span:init.value.span})
                        } else {self.local_type(loader,module,&init.value,locals)};
                        let Some(actual)=known else {continue;};
                        let actual=rebind(&mut loader.project,module,module,actual);
                        if !unify(&loader.project,owner,&field.ty,module,&actual,&declaration.generics,&mut bindings){return None;}
                    }
                }
                let types=declaration.generics.iter().map(|name|bindings.get(name).cloned()).collect::<Option<Vec<_>>>()?;
                Some(Type{kind:T::Generic(path.clone(),types),span:expr.span})
            }
            E::Call(callee,args,_) => {
                let E::Path(path)=&callee.kind else {return None;};
                if path.len()==1 && locals.contains_key(&path[0]) {return None;}
                let (target,_)=loader.project.lookup(module,path).ok()?;
                if matches!(target,Target::BoundFunction(_)){
                    // Nested calls are visited before their parent. Only use
                    // an output already selected by that exact receiver;
                    // inference itself must not create speculative impls.
                    let (index,id,receiver)=self.bound_receiver(loader,module,expr,locals)?;
                    let (selected,outputs)=self.outputs.get(&(id,key(&loader.project,module,&receiver)?))?.clone();
                    let entry=loader.project.bound_functions.get(index)?;
                    let (owner,parameter,mut ret)=(entry.module,entry.function.generics.first()?.clone(),entry.function.ret.clone()?);
                    let mut bindings=Bindings::new();
                    // Use unspellable projection placeholders so a selected
                    // output's own nominal names cannot be mistaken for the
                    // bound function's generic parameter during substitution.
                    let projections=outputs.into_iter().enumerate().map(|(i,ty)|{
                        let name=format!("<associated output {i}>");
                        bindings.insert(name.clone(),rebind(&mut loader.project,selected,module,ty));
                        name
                    }).collect::<Vec<_>>();
                    traits::visit_type(&mut ret,&mut |node|if let Node::Ty(t)=node{
                        if let Some(i)=bound_member(&loader.project,owner,id,&parameter,t) && let Some(name)=projections.get(i){t.kind=T::Named(vec![name.clone()]);}
                    });
                    bindings.insert(parameter,receiver);
                    let ret=rebind_parameters(&mut loader.project,owner,module,ret,&bindings);
                    return key(&loader.project,module,&ret).map(|_|ret);
                }
                let Target::Function(index)=target else{return None;};
                let entry=loader.project.functions.get(index)?;
                let (owner,f)=(entry.module,entry.function.clone());
                if !f.value_params.is_empty() || f.params.len()!=args.len(){return None;}
                let ty=f.ret?;
                let mut bindings=Bindings::new();
                // Match the normal generic checker's left-to-right argument
                // inference. Later literal arguments already have a type hint
                // if their parameter's variables were inferred earlier.
                for (param,arg) in f.params.iter().zip(args) {
                    let mut unresolved=false;
                    let mut pattern=param.ty.clone();
                    traits::visit_type(&mut pattern,&mut |node| if let Node::Ty(t)=node {
                        if let T::Named(name)=&t.kind && name.len()==1 && f.generics.contains(&name[0]) && !bindings.contains_key(&name[0]) {unresolved=true;}
                    });
                    if !unresolved{continue;}
                    let actual=if let Some(known)=self.local_type(loader,module,arg,locals){known}
                    else {
                        // Only directly unconstrained scalar literals have an
                        // unambiguous default; compound/coerced expressions
                        // are left to the ordinary semantic checker.
                        if !matches!(&pattern.kind,T::Named(name) if name.len()==1 && f.generics.contains(&name[0])){return None;}
                        let name=match &arg.kind {E::Int(_)=>"i32",E::Float{..}=>"f64",E::Bool(_)=>"bool",E::Char(_)=>"char",_=>return None};
                        Type{kind:T::Named(vec![name.into()]),span:arg.span}
                    };
                    let actual=rebind(&mut loader.project,module,module,actual);
                    if key(&loader.project,module,&actual).is_none() || !unify(&loader.project,owner,&pattern,module,&actual,&f.generics,&mut bindings){return None;}
                }
                if bindings.len()!=f.generics.len(){return None;}
                let ty=rebind_parameters(&mut loader.project,owner,module,ty,&bindings);
                key(&loader.project,module,&ty).map(|_|ty)
            }
            _=>None,
        }
    }

    fn bound_receiver(&self,loader:&mut Loader<'_>,module:usize,expr:&crate::syntax::Expr,locals:&LocalTypes)->Option<(usize,usize,Type)> {
        let E::Call(callee,args,_) = &expr.kind else { return None; };
        let E::Path(path) = &callee.kind else { return None; };
        if path.len()==1 && locals.contains_key(&path[0]) { return None; }
        let (Target::BoundFunction(index),_) = loader.project.lookup(module,path).ok()? else { return None; };
        let bound = &loader.project.bound_functions[index];
        if args.len()!=bound.function.params.len() || !bound.function.value_params.is_empty(){return None;}
        let (trait_path,type_args) = bound.function.trait_bound.as_ref().and_then(traits::trait_reference)?;
        if !type_args.is_empty() { return None; }
        let (Target::Trait(id),_)=loader.project.lookup(bound.module,trait_path).ok()? else{return None;};
        if !self.patterns.contains_key(&id){return None;}
        let first = bound.function.params.first()?;
        let (receiver,expects_ref)=match &first.ty.kind { T::Pointer{inner,..}=>(inner.as_ref(),true), _=>(&first.ty,false) };
        let [parameter]=bound.function.generics.as_slice() else {return None;};
        if !matches!(&receiver.kind,T::Named(path) if path.as_slice()==[parameter.as_str()]) {return None;}
        let arg=args.first()?;
        let annotation=self.local_type(loader,module,arg,locals)?;
        let mut ty=rebind(&mut loader.project,module,module,annotation);
        if expects_ref {
            let T::Pointer{inner,..}=ty.kind else { return None; };
            ty=*inner;
        }
        key(&loader.project,module,&ty)?;
        Some((index,id,ty))
    }

    fn demand_trait(&mut self,loader:&mut Loader<'_>,module:usize,id:usize,ty:Type,span:Span) {
        let ty=rebind(&mut loader.project,module,module,ty);
        let Some(receiver_key)=key(&loader.project,module,&ty) else{return;};
        if self.outputs.contains_key(&(id,receiver_key)){return;}
        if !self.patterns.get(&id).is_some_and(|patterns|patterns.iter().any(|item|{
            let (params,capacity)=item.3.pattern_params();
            let mut args=Bindings::new();
            item.3.is_open_pattern() && unify(&loader.project,item.0,&item.3.target,module,&ty,params,&mut args)
                && args.len()==params.len() && capacity_matches(&loader.project,module,&item.3.target,&ty,capacity)
        })){return;}
        self.project(loader,module,id,ty,span);
    }

    fn discover_explicit_inherent(&mut self,loader:&mut Loader<'_>,module:usize,callee:&crate::syntax::Expr){
        let receiver=match &callee.kind{
            E::TraitMethodPath(call) if call.target.is_none() && !call.arguments.is_empty()=>{
                Some((T::Generic(call.trait_path.clone(),call.arguments.clone()),call.method.as_str()))
            }
            E::MixedValuePath{path,types,arguments,member:Some(method),..} if arguments.len()==1=>{
                let Ok(n)=crate::syntax::computed_extent_with(&arguments[0],&[]) else{return;};
                Some((super::value_generics::capacity_type(path.clone(),types.clone(),n),method.as_str()))
            },
            _=>None,
        };
        let Some((kind,method))=receiver else{return;};
        let receiver=Type{kind,span:callee.span};
        let demands=loader.project.inherent_trait_demands(module,&receiver,method,true);
        for (id,ty) in demands{self.demand_trait(loader,module,id,ty,callee.span);}
    }

    fn discover_call(&mut self, loader: &mut Loader<'_>, module: usize, expr: &crate::syntax::Expr, locals: &LocalTypes) {
        if let E::Call(callee,_,_)=&expr.kind{self.discover_explicit_inherent(loader,module,callee);}
        if self.discover_pair_call(loader,module,expr,locals){return;}
        let Some((_,id,ty))=self.bound_receiver(loader,module,expr,locals) else{return;};
        // Already materialized concrete and generic implementations are
        // reused by local return-shape propagation and normal type checking.
        if self.outputs.contains_key(&(id,key(&loader.project,module,&ty).unwrap())){return;}
        if !self.patterns.get(&id).is_some_and(|patterns| patterns.iter().any(|item| {
            let (params,capacity)=item.3.pattern_params();
            if !item.3.is_open_pattern() { return false; }
            let mut args=Bindings::new();
            unify(&loader.project,item.0,&item.3.target,module,&ty,params,&mut args)
                && args.len()==params.len() && capacity_matches(&loader.project,module,&item.3.target,&ty,capacity)
        })) { return; }
        self.project(loader,module,id,ty,expr.span);
    }

    fn discover_pair_call(&mut self,loader:&mut Loader<'_>,module:usize,expr:&crate::syntax::Expr,locals:&LocalTypes)->bool {
        let E::Call(callee,args,_)=&expr.kind else{return false;};let E::Path(path)=&callee.kind else{return false;};
        if path.len()==1 && locals.contains_key(&path[0]){return false;}
        let Ok((Target::BoundFunction(index),_))=loader.project.lookup(module,path) else{return false;};
        let template=&loader.project.bound_functions[index];let f=&template.function;
        if f.second_trait_bound.is_none(){return false;}
        let Some(slot)=template.pair_input else{return true;};
        let bound_id=|ty:&Type|traits::trait_reference(ty).and_then(|(p,a)|if a.is_empty(){match loader.project.lookup(template.module,p).ok()?.0 {Target::Trait(id)=>Some(id),_=>None}}else{None});
        let Some(first)=f.trait_bound.as_ref().and_then(bound_id) else{return true;};
        let Some(second)=f.second_trait_bound.as_ref().and_then(bound_id) else{return true;};
        let known=[args.first().and_then(|a|self.local_type(loader,module,a,locals)),args.get(slot).and_then(|a| self.local_type(loader,module,a,locals))];
        let [a,b]=known;
        let a=a.map(|ty|rebind(&mut loader.project,module,module,ty));let b=b.map(|ty|rebind(&mut loader.project,module,module,ty));
        if let Some(ty)=a.clone(){self.demand_trait(loader,module,first,ty,expr.span);}
        if let Some(ty)=b.clone(){self.demand_trait(loader,module,second,ty,expr.span);}
        let (Some(a),Some(b))=(a,b) else {loader.project.bound_functions[index].pair_unknown_demand=true;return true;};
        if let (Some(ak),Some(bk))=(key(&loader.project,module,&a),key(&loader.project,module,&b)) {
            loader.project.bound_functions[index].pair_demands.insert((ak,bk));
        }else{loader.project.bound_functions[index].pair_unknown_demand=true;}
        true
    }

    // The receiver type is already concrete in this source scope. Discover
    // only generic associated impl patterns whose method and receiver match;
    // ordinary overload resolution still happens in sema.
    fn discover_method(&mut self,loader:&mut Loader<'_>,module:usize,receiver:&crate::syntax::Expr,name:&str,arity:usize,locals:&LocalTypes,span:Span) {
        let Some(ty)=self.local_type(loader,module,receiver,locals) else{return;};
        let ty=rebind(&mut loader.project,module,module,ty);
        let ty=match ty.kind{T::Pointer{inner,..}=>*inner,_=>ty};
        let demands=loader.project.inherent_trait_demands(module,&ty,name,false);
        for (id,key_ty) in demands{self.demand_trait(loader,module,id,key_ty,span);}
        let Some(receiver_key)=key(&loader.project,module,&ty) else{return;};
        let ids=self.patterns.iter().filter_map(|(id,patterns)| {
            if self.outputs.contains_key(&(*id,receiver_key.clone())){return None;}
            if !loader.project.traits[*id].declaration.methods.iter().any(|method|method.function.name==name && method.function.params.len()==arity+1){return None;}
            patterns.iter().any(|item|{
                let (params,capacity)=item.3.pattern_params();
                let mut args=Bindings::new();
                item.3.is_open_pattern() && unify(&loader.project,item.0,&item.3.target,module,&ty,params,&mut args) && args.len()==params.len() && capacity_matches(&loader.project,module,&item.3.target,&ty,capacity)
            }).then_some(*id)
        }).collect::<Vec<_>>();
        for id in ids {self.project(loader,module,id,ty.clone(),span);}
    }

    fn discover_method_bound(&mut self,loader:&mut Loader<'_>,module:usize,
        receiver:&crate::syntax::Expr,name:&str,args:&[crate::syntax::Expr],
        locals:&LocalTypes,span:Span) {
        let Some(receiver)=self.local_type(loader,module,receiver,locals) else{return;};
        if matches!(receiver.kind,T::Pointer{..}){return;}
        let receiver=rebind(&mut loader.project,module,module,receiver);
        let Some(receiver_key)=key(&loader.project,module,&receiver) else{return;};
        let mut bounds=BTreeSet::new();
        for (owner,_,_,item) in &loader.impls {
            if key(&loader.project,*owner,&item.target).as_ref()!=Some(&receiver_key){continue;}
            for method in &item.methods {
                let f=&method.function;
                if f.name!=name || f.params.len()!=args.len()+1 {continue;}
                let Some(index)=traits::method_bound_input(f) else{continue;};
                let Some((path,args))=f.trait_bound.as_ref().and_then(traits::trait_reference) else{continue;};
                if !args.is_empty(){continue;}
                let Ok((Target::Trait(id),_))=loader.project.lookup(*owner,path) else{continue;};
                if self.patterns.contains_key(&id){bounds.insert((id,index));}
            }
        }
        for pending in &loader.pending_inherent_method_bounds {
            let template=&loader.project.bound_methods[pending.template];
            if template.receiver_key==receiver_key && template.name==name && template.arity==args.len()+1 && self.patterns.contains_key(&pending.bound) {
                bounds.insert((pending.bound,template.input_index));
            }
        }
        for (id,index) in bounds {
            let Some(input)=args.get(index-1).and_then(|input|self.local_type(loader,module,input,locals)) else{continue;};
            self.demand_trait(loader,module,id,input,span);
        }
    }

    fn reflected_type(&self,mut ty:Type)->Type {
        traits::visit_type(&mut ty,&mut |node| {
            if let Node::Ty(t)=node && let T::Named(path)=&t.kind
                && let [binder,member]=path.as_slice() && member=="Type"
                && let Some((_,actual,_))=self.reflected.iter().rev().find(|(name,_,_)|name==binder)
            {t.kind=actual.kind.clone();}
        });
        ty
    }

    fn staged_condition(&self,expr:&crate::syntax::Expr)->Option<bool>{
        use crate::syntax::BinOp;
        let integer=|value:&crate::syntax::Expr| match &value.kind {
            E::Int(n)=>Some(*n),
            E::Method(receiver,name,args,_) if name=="index" && args.is_empty()=>{
                let E::Path(path)=&receiver.kind else{return None;};
                let [name]=path.as_slice() else{return None;};
                self.reflected.iter().rev().find(|(binder,_,_)|binder==name).map(|(_,_,i)|*i as u128)
            }
            _=>None,
        };
        match &expr.kind {
            E::Bool(value)=>Some(*value),
            E::Binary(BinOp::And,a,b)=>Some(self.staged_condition(a)?&&self.staged_condition(b)?),
            E::Binary(BinOp::Or,a,b)=>Some(self.staged_condition(a)?||self.staged_condition(b)?),
            E::Binary(op,a,b)=>{
                let a=integer(a)?;let b=integer(b)?;
                match op{BinOp::Eq=>Some(a==b),BinOp::Ne=>Some(a!=b),BinOp::Lt=>Some(a<b),BinOp::Le=>Some(a<=b),BinOp::Gt=>Some(a>b),BinOp::Ge=>Some(a>=b),_=>None}
            }
            _=>None,
        }
    }

    fn discover_block(&mut self, loader: &mut Loader<'_>, module: usize, block: &crate::syntax::Block, mut locals: LocalTypes) {
        use crate::syntax::{StmtKind as S, ForBinding};
        for statement in &block.stmts {
            match &statement.kind {
                S::Let{name,ty,init,..} => {
                    if let Some(expr)=init { self.discover_expr(loader,module,expr,&locals); }
                    let known=ty.clone().map(|ty|self.reflected_type(ty)).or_else(||init.as_ref().and_then(|expr|self.local_type(loader,module,expr,&locals)));
                    locals.insert(name.clone(),known);
                }
                S::Expr(expr)|S::Return(Some(expr)) => self.discover_expr(loader,module,expr,&locals),
                S::While{condition,body,..} => {
                    self.discover_expr(loader,module,condition,&locals);
                    self.discover_block(loader,module,body,locals.clone());
                }
                S::Loop{body,..} => self.discover_block(loader,module,body,locals.clone()),
                S::For{binding:ForBinding::Name(name),iterable,body,..} => {
                    self.discover_expr(loader,module,iterable,&locals);
                    let mut nested=locals.clone(); nested.insert(name.clone(),None);
                    self.discover_block(loader,module,body,nested);
                }
                S::ForFields{name,source,body} => {
                    // Discover concrete field types in the same order as the
                    // staged checker. Do not discover an unselected #if arm.
                    let E::FieldsOf(ty)=&source.kind else{continue;};
                    let ty=self.reflected_type((**ty).clone());
                    let ty=rebind(&mut loader.project,module,module,ty);
                    let Some((id,_))=Self::nominal_parts(&loader.project,module,&ty) else{continue;};
                    if loader.project.enums.contains_key(&id){continue;}
                    let Some(fields)=Self::pattern_fields(loader,module,&ty,id,id) else{continue;};
                    for (index,(_,field)) in fields.into_iter().enumerate(){
                        if self.reflected_steps>=65536{break;}
                        self.reflected_steps+=1;
                        let Some(field)=field else{continue;};
                        let mut nested=locals.clone();nested.insert(name.clone(),None);
                        self.reflected.push((name.clone(),field,index));
                        self.discover_block(loader,module,body,nested);
                        self.reflected.pop();
                    }
                }
                S::ForRange{staged:false,name,start,end,body,..} => {
                    self.discover_expr(loader,module,start,&locals); self.discover_expr(loader,module,end,&locals);
                    let mut nested=locals.clone(); nested.insert(name.clone(),None);
                    self.discover_block(loader,module,body,nested);
                }
                S::UncheckedRead{name,..} => {locals.insert(name.clone(),None);}
                S::LetDestructure{pattern,ty,init} => {
                    use crate::syntax::{ProductPattern,PayloadPattern};
                    self.discover_expr(loader,module,init,&locals);
                    let known=ty.clone().or_else(||self.local_type(loader,module,init,&locals));
                    let known=known.map(|t|rebind(&mut loader.project,module,module,t));
                    // Every binder shadows its outer names, even if its type is unknown.
                    for name in pattern.bindings(){locals.insert(name.to_owned(),None);}
                    match (pattern,known) {
                        (ProductPattern::Tuple(items),Some(Type{kind:T::Tuple(types),..})) if items.len()==types.len()=>{
                            for (item,ty) in items.iter().zip(types){if let PayloadPattern::Bind(name)=item {locals.insert(name.clone(),Some(ty));}}
                        },
                        (ProductPattern::Record(path,items),Some(known))=>{
                            if let Ok(id)=loader.project.lookup_record(module,path) && !loader.project.enums.contains_key(&id)
                                && let Some(fields)=Self::pattern_fields(loader,module,&known,id,id){
                                for item in items{if let PayloadPattern::Bind(name)=&item.pattern {
                                    if let Some((_,ty))=fields.iter().find(|(field,_)|field==&item.name){locals.insert(name.clone(),ty.clone());}
                                }}
                            }
                        },_=>{}
                    }
                },
                _ => {},
            }
        }
        if let Some(expr)=&block.tail { self.discover_expr(loader,module,expr,&locals); }
    }

    fn discover_expr(&mut self, loader: &mut Loader<'_>, module: usize, expr: &crate::syntax::Expr, locals: &LocalTypes) {
        match &expr.kind {
            E::Call(callee,args,_) => {
                self.discover_expr(loader,module,callee,locals);
                for arg in args { self.discover_expr(loader,module,arg,locals); }
                self.discover_call(loader,module,expr,locals);
            }
            E::Method(receiver,name,args,_) => {
                self.discover_expr(loader,module,receiver,locals);
                for arg in args { self.discover_expr(loader,module,arg,locals); }
                self.discover_method(loader,module,receiver,name,args.len(),locals,expr.span);
                if self.method_bounds {self.discover_method_bound(loader,module,receiver,name,args,locals,expr.span);}
            }
            E::Block(block) => self.discover_block(loader,module,block,locals.clone()),
            E::If{staged:false,condition,then_block,else_expr} => {
                self.discover_expr(loader,module,condition,locals);
                self.discover_block(loader,module,then_block,locals.clone());
                if let Some(other)=else_expr {self.discover_expr(loader,module,other,locals);}
            }
            E::If{staged:true,condition,then_block,else_expr} => {
                match self.staged_condition(condition){
                    Some(true)=>self.discover_block(loader,module,then_block,locals.clone()),
                    Some(false)=>if let Some(other)=else_expr{self.discover_expr(loader,module,other,locals);},
                    None=>{},
                }
            }
            E::ArrowClosure{params,body} => {
                let mut nested=locals.clone();
                for param in params {nested.insert(param.name.clone(),param.ty.clone());}
                self.discover_expr(loader,module,body,&nested);
            }
            E::Match(value,arms) => {
                use crate::syntax::{MatchPattern,VariantPattern,PayloadPattern};
                self.discover_expr(loader,module,value,locals);
                let known=self.local_type(loader,module,value,locals).map(|t|rebind(&mut loader.project,module,module,t));
                for arm in arms {
                    let mut nested=locals.clone();
                    match &arm.pattern {
                        MatchPattern::Some(name) => {
                            let payload=match &known {Some(Type{kind:T::Option(inner),..})=>Some((**inner).clone()),_=>None};
                            nested.insert(name.clone(),payload);
                        },
                        MatchPattern::Variant{path,payload} => {
                            for name in payload.bindings(){nested.insert(name.to_owned(),None);}
                            if let Some(known)=&known && let Some((base,tag))=loader.project.lookup_variant(module,path)
                                && let Some(&layout)=loader.project.enum_records.get(&base).and_then(|entries|entries.get(tag))
                                && let Some(fields)=Self::pattern_fields(loader,module,known,base,layout){
                                match payload {
                                    VariantPattern::Tuple(items) if items.len()==fields.len()=>for (item,(_,ty)) in items.iter().zip(fields){
                                        if let PayloadPattern::Bind(name)=item{nested.insert(name.clone(),ty);}
                                    },
                                    VariantPattern::Named(items)=>for item in items{if let PayloadPattern::Bind(name)=&item.pattern{
                                        if let Some((_,ty))=fields.iter().find(|(field,_)|field==&item.name){nested.insert(name.clone(),ty.clone());}
                                    }},_=>{}
                                }
                            }
                        },
                        _=>{},
                    }
                    self.discover_expr(loader,module,&arm.value,&nested);
                }
            },
            E::Tuple(values)|E::Array(values)|E::HeapArray(values) => for value in values {self.discover_expr(loader,module,value,locals);},
            E::Binary(_,a,b)|E::Assign(_,a,b)|E::Index(a,b) => {self.discover_expr(loader,module,a,locals);self.discover_expr(loader,module,b,locals);},
            E::Subslice{base,start,end} => for value in [base,start,end] {self.discover_expr(loader,module,value,locals);},
            E::Unary(_,value)|E::Field(value,..)|E::Await(value)|E::IsVariant(value,_) => self.discover_expr(loader,module,value,locals),
            E::Record(_,fields) => for field in fields {self.discover_expr(loader,module,&field.value,locals);},
            // Staged expressions need their own typed expansion environment.
            // They do not add speculative instances.
            _=>{},
        }
    }

    fn rewrite(&mut self, loader: &mut Loader<'_>, module: usize, node: Node<'_>) {
        match node {
            Node::Ty(t) => {
                if let T::Generic(path, args) = &t.kind
                    && let Some((name, trait_path)) = path.split_last()
                    && let [arg] = args.as_slice()
                    && !trait_path.is_empty()
                    && let Some(id) = associated(&loader.project, module, trait_path)
                    && let Some(index)=associated_index(&loader.project,id,name)
                {
                    t.kind = self.project(loader, module, id, arg.clone(), t.span).get(index).map_or(T::Error, |output|output.kind.clone());
                }
            }
            Node::Expr(e) => {
                if let E::TraitMethodPath(call) = &mut e.kind
                    && let [arg] = call.arguments.as_slice()
                    && call.target.is_none()
                    && let Some(id) = associated(&loader.project, module, &call.trait_path)
                {
                    call.target = key(&loader.project, module, arg);
                    call.arguments = self.project(loader, module, id, arg.clone(), e.span);
                }
            }
        }
    }

    fn project(
        &mut self,
        loader: &mut Loader<'_>,
        source: usize,
        id: usize,
        ty: Type,
        span: Span,
    ) -> Vec<Type> {
        let mut ty = rebind(&mut loader.project, source, source, ty);
        let error = Type {
            kind: T::Error,
            span,
        };
        let name = loader.project.traits[id].declaration.name.clone();
        let names=loader.project.traits[id].declaration.associated_names().cloned().collect::<Vec<_>>();
        let errors=|| vec![error.clone();names.len()];
        let mut nodes = 0;
        traits::visit_type(&mut ty, &mut |_| nodes += 1);
        if nodes > 512 {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!("excessive type expansion for {name}"),
                span,
            ));
            return errors();
        }
        let Some(receiver) = key(&loader.project, source, &ty) else {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!("'{name}' needs a concrete implementing type"),
                span,
            ));
            return errors();
        };
        let k = (id, receiver.clone());
        if let Some((owner, output)) = self.outputs.get(&k) {
            return output.iter().cloned().map(|ty| rebind(&mut loader.project,*owner,source,ty)).collect();
        }
        if self.pending.len() >= 32 || self.outputs.len() >= 1024 || self.pending.contains(&k) {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!(
                    "cyclic or excessive associated type specialization: {name} for {receiver}"
                ),
                span,
            ));
            return errors();
        }
        let mut matches = self
            .patterns
            .get(&id)
            .into_iter()
            .flatten()
            .filter_map(|item| {
                let (params, capacity) = item.3.pattern_params();
                let mut args = Bindings::new();
                (unify(
                    &loader.project,
                    item.0,
                    &item.3.target,
                    source,
                    &ty,
                    params,
                    &mut args,
                ) && args.len() == params.len() && capacity_matches(&loader.project,source,&item.3.target,&ty,capacity))
                .then_some((item, args))
            });
        let Some((item, mut args)) = matches.next() else {
            self.outputs.insert(k, (source, errors()));
            let mut diagnostic = Diagnostic::error(
                "HUE-R009",
                format!("no implementation of {name} for {receiver}"),
                span,
            );
            if loader.project.qualified_trait(id) == "std::ffi::CRepr" {
                if !self.layout_path.is_empty() {
                    diagnostic
                        .reason
                        .push(format!("CRepr field path: {}", self.layout_path));
                }
                if ty.span != span {
                    diagnostic.related.push(Related {
                        span: ty.span,
                        message: "this type needs its own C representation".into(),
                    });
                }
                diagnostic.help.push(match &ty.kind {
                    T::Owner(_) | T::HeapArray(_) =>
                        "Keep ownership in Hue. Expose a handle with an explicit lifetime, or use a call-scoped view for a supported import.".into(),
                    T::Slice(_) | T::Pointer { .. } =>
                        "A borrowed view needs a call-scoped import; return a by-value copy or an explicit handle instead.".into(),
                    T::Named(path) if loader.project.lookup_record(source, path).is_ok() =>
                        format!("Implement std::ffi::CRepr for {receiver} with a by-value Repr, to_c, from_c and inactive_c."),
                    _ => "Use a supported by-value representation or implement std::ffi::CRepr for a local wrapper type.".into(),
                });
            }
            loader.diagnostics.push(diagnostic);
            return errors();
        };
        if matches.next().is_some() {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!("overlapping implementations of {name} for {receiver}"),
                span,
            ));
            return errors();
        }
        let (module, decl_span, visibility, mut item) = item.clone();
        let capacity = item.pattern_params().1.map(str::to_owned);
        let def = item.associated.take();
        item.plain_generics.clear();
        item.plain_capacity=None;
        let T::Named(path) = item.trait_ty.kind.clone() else {
            unreachable!()
        };
        let extent=capacity.as_deref().and_then(|name|bound_extent(&loader.project,source,&item.target,&ty,name).map(|n|(name,n)));
        let mut target_shape=item.target.clone();let mut direct_capacity=false;let mut array_capacity=false;
        traits::visit_type(&mut target_shape,&mut |node| if let Node::Ty(t)=node {
            direct_capacity|=matches!(&t.kind,T::CapacityExpression(..));
            array_capacity|=matches!(&t.kind,T::ArrayParam(..));
        });
        let limit=if direct_capacity&&!array_capacity{4096}else{256};
        if let Some((_, n)) = extent.filter(|(_, n)| !(1..=limit).contains(n)) {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!("capacity specialization extent {n} is outside the verified extent budget 1..={limit}"),
                span,
            ));
            return errors();
        }
        let specialize_length = |ty: &mut Type, diagnostics: &mut Vec<Diagnostic>| {
            match &ty.kind {
                T::ArrayParam(inner,param) if extent.is_some_and(|(name,_)| name == param) => {
                    ty.kind = T::InlineArray(inner.clone(), extent.unwrap().1);
                }
                T::CapacityExpression(path,payload,expr) => match crate::syntax::computed_extent(expr,extent){
                    Ok(n)=>ty.kind=super::value_generics::capacity_type(path.clone(),payload.clone(),n),
                    Err(message)=>{diagnostics.push(Diagnostic::error("HUE-R009",message,expr.span));ty.kind=T::Error;}
                },
                T::ArrayExtent(inner,expr) => match crate::syntax::computed_extent(expr, extent) {
                    Ok(n) => ty.kind = T::InlineArray(inner.clone(), n),
                    Err(message) => { diagnostics.push(Diagnostic::error("HUE-R009", message, expr.span)); ty.kind = T::Error; }
                },
                _ => {}
            }
        };
        let initial_errors = loader.diagnostics.len();
        self.pending.insert(k.clone());
        for value in args.values_mut() {
            *value = rebind(&mut loader.project, source, module, value.clone());
        }
        item.target = rebind(&mut loader.project, source, module, ty);
        let mut values=def.into_iter().flat_map(|d|d.into_values()).collect::<BTreeMap<_,_>>();
        let mut outputs=Vec::with_capacity(names.len());
        for member in &names {
            let mut substitute = |ty: &mut Type, field: Option<&str>, output_name: &str| {
                let mark = self.layout_path.len();
                if let Some(field) = field {
                    if mark == 0 {
                        self.layout_path.push_str(output_name);
                    }
                    self.layout_path.push('.');
                    self.layout_path.push_str(field);
                    let mut element = &ty.kind;
                    while let T::InlineArray(inner, _) | T::ArrayParam(inner, _) | T::ArrayExtent(inner, _) = element {
                        self.layout_path.push_str("[]");
                        element = &inner.kind;
                    }
                }
                traits::visit_type(ty, &mut |node| {
                    if let Node::Ty(t) = node {
                        specialize_length(t, &mut loader.diagnostics);
                        if let T::Named(p) = &t.kind {
                            match p.as_slice() {
                                [param] if args.contains_key(param) => {
                                    t.kind = args[param].kind.clone()
                                }
                                [param, output] if names.contains(output) && args.contains_key(param) => {
                                    let index=names.iter().position(|name|name==output).unwrap();
                                    t.kind=self.project(loader,module,id,args[param].clone(),span).get(index).map_or(T::Error,|ty|ty.kind.clone());
                                }
                                [s] if s == "Self" => t.kind = item.target.kind.clone(),
                                _ => {}
                            }
                        }
                        self.rewrite(loader, module, Node::Ty(t));
                    }
                });
                self.layout_path.truncate(mark);
            };
            let output=match values.remove(member).expect("validated associated type set") {
            AssociatedValue::Type(mut value) => {
                substitute(&mut value, None, member);
                value
            }
            AssociatedValue::CLayout(mut fields) => {
                for f in &mut fields {
                    substitute(&mut f.ty, Some(&f.name), member);
                }
                let index = loader.project.records.len();
                let signature = if names.len()==1 {format!("{}:{receiver}", loader.project.qualified_trait(id))} else {format!("{}:{receiver}:{member}",loader.project.qualified_trait(id))};
                let hash = blake3::hash(signature.as_bytes()).to_hex();
                let tag = format!("HueLayout_{}", &hash[..24]);
                loader.project.records.push(RecordEntry {
                    module,
                    span: decl_span,
                    visibility: Visibility::Export,
                    declaration: StructDecl {
                        name: tag,
                        invariants: Vec::new(),
                        generics: vec![],
                        capacity_param: None,
                        c_layout: true,
                        minimum_align: None,
                        fields,
                    },
                });
                Type {
                    kind: T::Named(vec![bind_record(&mut loader.project, module, index)]),
                    span: decl_span,
                }
            }
        };
            outputs.push(output);
        }
        if loader.diagnostics.len() != initial_errors {
            self.pending.remove(&k);
            self.outputs.insert(k, (module, errors()));
            return errors();
        }
        self.outputs.insert(k.clone(), (module, outputs.clone()));
        if !names.is_empty(){item.trait_ty.kind = T::Generic(path, outputs.clone());}
        args.extend(names.iter().cloned().zip(outputs.iter().cloned()));
        // A method may project unrelated values outside its associated layout.
        let enclosing_path = std::mem::take(&mut self.layout_path);
        for method in &mut item.methods {
            traits::visit_function(&mut method.function, |node| match node {
                Node::Ty(t) => {
                    specialize_length(t, &mut loader.diagnostics);
                    if let T::Named(p) = &t.kind
                        && let [param] = p.as_slice()
                        && let Some(value) = args.get(param)
                    {
                        t.kind = value.kind.clone();
                    }
                    self.rewrite(loader, module, Node::Ty(t));
                }
                Node::Expr(e) => {
                    if let E::RepeatLocal(local, count_expr) = &e.kind {
                        match crate::syntax::computed_extent(count_expr, extent) {
                            Ok(count) => {
                                // Materialize references only; an initializer is evaluated once.
                                self.repeated_locals += count;
                                if self.repeated_locals > 65536 {
                                    loader.diagnostics.push(Diagnostic::error("HUE-R009", "array specialization exceeds the repeated-local budget", span));
                                    e.kind = E::Error;
                                } else {
                                    e.kind = E::Array(vec![crate::syntax::Expr {kind: E::Path(vec![local.clone()]), span: e.span}; count]);
                                }
                            }
                            Err(message) => { loader.diagnostics.push(Diagnostic::error("HUE-R009", message, count_expr.span)); e.kind=E::Error; }
                        }
                    }
                    if let E::Record(p, _) = &mut e.kind
                        && let [member]=p.as_slice()
                        && names.contains(member)
                        && let Some(Type {kind:T::Named(actual), ..})=args.get(member)
                    {
                        p.clone_from(actual);
                    }
                    self.rewrite(loader, module, Node::Expr(e));
                }
            });
            // Immutable specialized value; normal branches and loops can use N.
            if let Some((name, count)) = extent {
                let header = method.function.header;
                if method.function.params.iter().any(|p| p.name == name) {
                    loader.diagnostics.push(Diagnostic::error("HUE-R009", "method parameter shadows the associated extent parameter", header));
                } else {
                    let body = std::sync::Arc::make_mut(&mut method.function.body);
                    body.stmts.insert(0, crate::syntax::Stmt { span: header, kind: crate::syntax::StmtKind::Let {
                        name:name.into(), mutable:false,
                        ty:Some(Type {kind:T::Named(vec!["usize".into()]),span:header}),
                        init:Some(crate::syntax::Expr {kind:E::Int(count as u128),span:header}),
                    }});
                }
            }
        }
        self.layout_path = enclosing_path;
        self.pending.remove(&k);
        loader.impls.push((module, decl_span, visibility, item));
        outputs.into_iter().map(|output|rebind(&mut loader.project,module,source,output)).collect()
    }
}

// This is the single standard protocol used for automatic native returns.
// Container names, tags and payload policies belong to the Hue impls.
pub(super) fn protocol_path() -> Vec<String> {
    ["std", "ffi", "CRepr"].map(String::from).into()
}

pub(super) fn may_need_protocol(f: &crate::syntax::Function) -> bool {
    f.ffi
        .as_ref()
        .is_some_and(|ffi| ffi.export && !ffi.trusted_caller)
        && f.foreign.is_none()
        && f.generics.is_empty()
        && f.trait_bound.is_none()
        && f.ret.as_ref().is_some_and(|ty| match &ty.kind {
            T::Named(path) => {
                path.as_slice() == ["bool"]
                    || !matches!(path.as_slice(),[name] if traits::is_named_concrete(name))
            }
            T::Unit
            | T::Error
            | T::Pointer { .. }
            | T::RawPointer { .. }
            | T::Owner(_)
            | T::HeapArray(_)
            | T::Slice(_)
            | T::Function { .. } => false,
            _ => true,
        })
}

/// Keep the original Hue function, including its result contracts, as the
/// sole source-level binding. Only the synthetic adapter owns the C symbol.
/// Its body is checked as ordinary Hue, including the native export checks
/// on the combined effects of the implementation and the selected encoder.
fn export_adapters(
    loader: &mut Loader<'_>,
    state: &mut Specializations,
    functions: &mut Vec<super::FunctionEntry>,
) {
    use crate::syntax::{AllocationEffect, Block, Expr, TraitMethodPath};
    use std::sync::Arc;
    let path = protocol_path();
    let base = functions.len();
    let mut adapters = Vec::new();
    for (original_id, entry) in functions.iter_mut().enumerate() {
        let module = entry.module;
        if !may_need_protocol(&entry.function) {
            continue;
        }
        let Some(id) = associated(&loader.project, module, &path) else {
            continue;
        };
        let result = rebind(
            &mut loader.project,
            module,
            module,
            entry.function.ret.clone().unwrap(),
        );
        // Do not adapt scalars, imported C type names or direct layout
        // records, including aliases and explicit associated projections.
        if let T::Named(p) = &result.kind
            && p.as_slice() != ["bool"]
        {
            let Ok(record) = loader.project.lookup_record(module, p) else {
                continue;
            };
            if loader.project.records[record].declaration.c_layout {
                continue;
            }
        }
        let span = result.span;
        let Some(receiver) = key(&loader.project, module, &result) else {
            continue;
        };
        state.layout_path = format!("{}.return", entry.function.name);
        let projected = state.project(loader,module,id,result,span).into_iter().next().expect("CRepr has one associated output");
        state.layout_path.clear();
        if matches!(projected.kind, T::Error) {
            continue;
        }
        let mut adapter = entry.clone();
        let original = &mut entry.function;
        if !original.requires.is_empty() || !original.ensures.is_empty() {
            // Preserve this fact before erasing logical postconditions. A C ABI
            // contract cannot silently describe the adapter as unconstrained.
            loader
                .project
                .projected_contract_exports
                .insert(base + adapters.len());
        }
        original.ffi = None;
        let f = &mut adapter.function;
        let native = f.ffi.as_mut().unwrap();
        native.symbol.get_or_insert_with(|| original.name.clone());
        f.name = format!("<native return of {}>", original.name);
        adapter.visibility = Visibility::Private;
        f.ret = Some(projected.clone());
        // Postconditions and costs refer to the logical result, not its C
        // representation. The original function retains and proves both.
        f.ensures.clear();
        f.cost = None;
        let alias = format!("<export source {original_id}>");
        loader.project.modules[module].names.insert(
            alias.clone(),
            Binding {
                span: entry.span,
                visibility: Visibility::Private,
                symbol: Symbol::Definition(Target::Function(original_id)),
            },
        );
        let args = f
            .params
            .iter()
            .map(|p| Expr {
                kind: E::Path(vec![p.name.clone()]),
                span: p.span,
            })
            .collect();
        let invoke = Expr {
            kind: E::Call(
                Box::new(Expr {
                    kind: E::Path(vec![alias]),
                    span,
                }),
                args,
                f.allocation,
            ),
            span,
        };
        let encode = Expr {
            kind: E::TraitMethodPath(TraitMethodPath {
                trait_path: path.clone(),
                arguments: vec![projected],
                target: Some(receiver),
                method: "to_c".to_owned(),
                method_types:Vec::new(),
            }),
            span,
        };
        f.body = Arc::new(Block {
            stmts: vec![],
            tail: Some(Box::new(Expr {
                kind: E::Call(Box::new(encode), vec![invoke], AllocationEffect::Free),
                span,
            })),
            span: original.body.span,
        });
        if let Some(headers) = loader.project.c_header_functions.remove(&original_id) {
            loader
                .project
                .c_header_functions
                .insert(base + adapters.len(), headers);
        }
        adapters.push(adapter);
    }
    functions.extend(adapters);
}
