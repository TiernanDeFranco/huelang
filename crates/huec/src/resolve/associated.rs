//! Specialize associated-output traits to ordinary, concrete Hue trait implementations.
//! The output is a type, not a compiler-known converter. All method bodies
//! still go through trait checking, verification and the usual backends.
use super::{Binding, Loader, Project, RecordEntry, Symbol, Target};
use crate::{
    diag::{Diagnostic, Related, Span},
    syntax::{
        AssociatedDef, AssociatedValue, ExprKind as E, ImplDecl, StructDecl, Type, TypeKind as T, Visibility,
    },
    traits::{self, Node},
};
use std::{collections::{BTreeMap, BTreeSet},path::PathBuf};

type Impl = (usize, Span, Visibility, ImplDecl);
// Caller input identities precede the receiver; outputs never select a witness.
type Application = (usize, Vec<String>, String);
type Origin = (usize, usize, usize, usize);
type Key = (Application, Origin);
fn origin(item:&Impl)->Origin {(item.0,item.1.file,item.1.start,item.1.end)}
fn has_impl_default(item:&ImplDecl,name:&str)->bool{
    item.generic_parameters.iter().any(|parameter|parameter.name==name&&parameter.default.is_some())
}
fn complete_or_defaulted(item:&ImplDecl,params:&[String],bindings:&Bindings)->bool {
    params.iter().all(|name|bindings.contains_key(name)||has_impl_default(item,name))
}
type Bindings = BTreeMap<String, Type>;
type LocalTypes = BTreeMap<String, Option<Type>>;
type DeclaredBounds=BTreeMap<String,Vec<Type>>;

fn parameter_bounds<'a>(parameters:impl Iterator<Item=&'a crate::syntax::TraitParameter>,predicates:&[crate::syntax::WherePredicate])->DeclaredBounds {
    let mut bounds=DeclaredBounds::new();
    for param in parameters{
        if let Some(bound)=&param.bound{bounds.entry(param.name.clone()).or_default().push(bound.clone());}
    }
    for predicate in predicates{
        if let T::Named(path)=&predicate.subject.kind && let [name]=path.as_slice(){
            bounds.entry(name.clone()).or_default().push(predicate.bound.clone());
        }
    }
    bounds
}

#[derive(Debug,Clone)]
struct BoundOrigin {module:usize,application:Application,conditional:bool}

#[derive(Debug)]
pub(super) struct OutputTraitCheck {
    module:usize, trait_id:usize, receiver:String, inputs:Vec<String>,
    constraints:Vec<(usize,String)>, name:String, span:Span,
    origin:Option<BoundOrigin>,
}

fn bound_origin(project:&Project,module:usize,trait_id:usize,receiver:&Type,inputs:&[Type],conditional:bool)->Option<BoundOrigin>{
    let application=Specializations::application_key(project,module,trait_id,receiver,inputs)?;
    Some(BoundOrigin{module,application,conditional})
}

/// All actual trait-check edges retain their originating concrete witness.
/// An unconditional declaration may have recursive associated obligations,
/// but a conditional impl must never establish itself through a dependency
/// cycle. Use iterative SCCs, avoiding recursion or a per-edge graph search.
fn reject_conditional_cycles(project:&Project,edges:&[(usize,usize,bool)],diagnostics:&mut Vec<Diagnostic>){
    if !edges.iter().any(|edge|edge.2){return;}
    let n=project.scoped.implementations.len();
    let mut forward=vec![Vec::new();n];let mut reverse=vec![Vec::new();n];
    for &(from,to,_) in edges{forward[from].push(to);reverse[to].push(from);}
    let mut visited=vec![false;n];let mut order=Vec::with_capacity(n);
    for root in 0..n {
        if visited[root]{continue;}
        visited[root]=true;let mut stack=vec![(root,0usize)];
        while let Some((node,next))=stack.last_mut(){
            if let Some(&child)=forward[*node].get(*next){
                *next+=1;if !visited[child]{visited[child]=true;stack.push((child,0));}
            }else{let (node,_)=stack.pop().unwrap();order.push(node);}
        }
    }
    let mut component=vec![usize::MAX;n];let mut count=0;
    for root in order.into_iter().rev(){
        if component[root]!=usize::MAX{continue;}
        component[root]=count;let mut stack=vec![root];
        while let Some(node)=stack.pop(){
            for &parent in &reverse[node]{if component[parent]==usize::MAX{component[parent]=count;stack.push(parent);}}
        }
        count+=1;
    }
    let mut reported=BTreeSet::new();
    for &(from,to,conditional) in edges {
        if !conditional||component[from]!=component[to]||!reported.insert(component[from]){continue;}
        let mut diagnostic=Diagnostic::error("HUE-R009","cyclic implementation where or parameter trait constraints cannot establish their own witness",project.scoped.implementations[from].span);
        for (id,item) in project.scoped.implementations.iter().enumerate(){
            if component[id]==component[from]&&id!=from{
                diagnostic.related.push(Related{span:item.span,message:format!("dependent implementation of {} for {}",project.qualified_trait(item.key.trait_id),item.key.receiver)});
            }
        }
        diagnostics.push(diagnostic);
    }
}

fn copy_bound(ty:&Type)->bool {matches!(&ty.kind,T::Named(path) if path.as_slice()==["Copy"])}

fn named_enum(project:&Project,module:usize,ty:&Type)->bool {
    let path=match &ty.kind{T::Named(path)|T::Generic(path,_)=>Some(path),_=>None};
    path.and_then(|path|project.lookup_record(module,path).ok()).is_some_and(|id|project.enums.contains_key(&id))
}

/// All concrete witnesses are validated, including unused declarations.
/// Output constraints never choose an implementation.
pub(super) fn verify_output_trait_checks(project:&Project,diagnostics:&mut Vec<Diagnostic>) {
    let mut edges=Vec::new();
    for check in &project.associated_trait_checks {
        let candidates=project.scoped.implementations.iter().enumerate().filter(|(id,item)|
            item.key.trait_id==check.trait_id && item.key.receiver==check.receiver &&
            item.key.arguments==check.inputs && project.implementation_visible(check.module,*id,None)).collect::<Vec<_>>();
        if candidates.len()>1 {
            diagnostics.push(project.trait_error(project.ambiguous(&format!("{} bound",check.name),candidates.iter().map(|(id,_)|*id).collect()),check.span));
            continue;
        }
        if !candidates.first().is_some_and(|(_,item)|check.constraints.iter().all(|(index,key)|item.full_arguments.get(check.inputs.len()+*index)==Some(key))) {
            diagnostics.push(Diagnostic::error("HUE-R009",format!("{} ({}) violates declared bound {}",check.name,check.receiver,project.qualified_trait(check.trait_id)),check.span));
            continue;
        }
        if let Some(origin)=&check.origin {
            let (trait_id,inputs,receiver)=&origin.application;
            let from=project.scoped.implementations.iter().position(|item|item.module==origin.module&&item.key.trait_id==*trait_id&&item.key.arguments==*inputs&&item.key.receiver==*receiver);
            if let Some(from)=from {
                edges.push((from,candidates[0].0,origin.conditional));
            }else if origin.conditional {
                diagnostics.push(Diagnostic::error("HUE-R009","implementation constraint has no materialized originating witness",check.span));
            }
        }
    }
    reject_conditional_cycles(project,&edges,diagnostics);
}

/// Validate the declaration's type namespace before rebinding. A missing
/// type must never become a different same-named caller/implementor type.
fn validate_declared_parameter_type(project:&Project,module:usize,ty:&Type,allowed:&BTreeSet<String>,
    subject:&str,diagnostics:&mut Vec<Diagnostic>) {
    let mut ty=ty.clone();
    traits::visit_type(&mut ty,&mut |node|if let Node::Ty(t)=node{
        if let T::Projection(base,member)=&t.kind {
            let parameter=matches!(&base.kind,T::Named(path) if matches!(path.as_slice(),[name] if allowed.contains(name)));
            let visible=project.modules[module].names.keys().any(|name|
                matches!(project.lookup(module,&[name.clone()]),Ok((Target::Trait(id),_)) if associated_index(project,id,member).is_some()));
            if !parameter&&!visible&&!named_enum(project,module,base) {
                diagnostics.push(Diagnostic::error("HUE-R009",format!("{subject} projection '{member}' has no in-scope trait in its declaration scope"),t.span));
            }
        }
        let path=match &t.kind {
            T::Named(path)|T::Generic(path,_)=>path.clone(),
            T::CapacityGeneric(path,_,n)=>{let mut path=path.clone();path.push(crate::syntax::value_member(&[*n]));path},
            T::CapacityExpression(path,..)=>path.clone(),
            _=>return,
        };
        let lexical=matches!(&t.kind,T::Named(path) if matches!(path.as_slice(),[name] if allowed.contains(name)||traits::is_named_concrete(name)));
        let resolved=project.record_key(module,&path).is_some()||project.lookup_alias(module,&path).is_some();
        if !lexical&&!resolved {
            diagnostics.push(Diagnostic::error("HUE-R009",format!("{subject} contains unknown type '{}' in its declaration scope",path.join("::")),t.span));
        }
    });
}

fn validate_output_declarations(loader:&mut Loader<'_>) {
    for trait_entry in &loader.project.traits {
        if trait_entry.declaration.where_predicates.is_empty()&&trait_entry.declaration.input_parameters.iter().chain(&trait_entry.declaration.associated_parameters).all(|param|param.bound.is_none()&&param.default.is_none()){continue;}
        let inputs=trait_entry.declaration.input_generics().iter().cloned().collect::<BTreeSet<_>>();
        let mut all=inputs.clone();
        all.extend(trait_entry.declaration.associated_names().cloned());all.insert("Self".into());
        for (spec,subject) in trait_entry.declaration.input_parameters.iter().map(|spec|(spec,"caller input"))
            .chain(trait_entry.declaration.associated_parameters.iter().map(|spec|(spec,"associated output"))) {
            if let Some(default)=&spec.default {
                let allowed=if subject=="caller input"{&inputs}else{&all};
                // Caller input defaults cannot depend on an implementor's
                // output selection, even when explicitly overridden.
                let mut default_check=default.clone();
                traits::visit_type(&mut default_check,&mut |node|if let Node::Ty(t)=node {
                    if subject=="caller input"&&matches!(&t.kind,T::Named(path) if path.len()==1&&all.contains(&path[0])&&!inputs.contains(&path[0])){
                        loader.diagnostics.push(Diagnostic::error("HUE-R009","caller input default cannot depend on Self or an associated output",t.span));
                    }
                    if subject=="caller input"&&matches!(&t.kind,T::Projection(..)){
                        loader.diagnostics.push(Diagnostic::error("HUE-R009","caller input default cannot yet project an associated output before witness discovery; specify the caller input explicitly",t.span));
                    }
                });
                validate_declared_parameter_type(&loader.project,trait_entry.module,default,allowed,&format!("{subject} '{}' default",spec.name),&mut loader.diagnostics);
            }
            if let Some(bound)=&spec.bound {
                validate_declared_bound(&loader.project,trait_entry.module,bound,&all,&format!("{subject} '{}'",spec.name),&mut loader.diagnostics);
            }
        }
        for predicate in &trait_entry.declaration.where_predicates {
            validate_declared_parameter_type(&loader.project,trait_entry.module,&predicate.subject,&all,"trait where subject",&mut loader.diagnostics);
            validate_declared_bound(&loader.project,trait_entry.module,&predicate.bound,&all,"trait where predicate",&mut loader.diagnostics);
        }
    }
}

fn validate_declared_bound(project:&Project,module:usize,bound:&Type,allowed:&BTreeSet<String>,subject:&str,diagnostics:&mut Vec<Diagnostic>){
    if copy_bound(bound){return;}
    let Some((path,args))=traits::trait_reference(bound) else {
        diagnostics.push(Diagnostic::error("HUE-R009",format!("{subject} bound must name Copy or a visible trait"),bound.span));return;
    };
    let Ok((Target::Trait(id),_))=project.lookup(module,path) else {
        diagnostics.push(Diagnostic::error("HUE-R009",format!("{subject} bound is not a visible trait"),bound.span));return;
    };
    let expected=project.traits[id].declaration.input_generics().len();
    for ty in args {
        validate_declared_parameter_type(project,module,ty,allowed,&format!("{subject} bound"),diagnostics);
    }
    if let T::AssociatedRef{outputs,..}=&bound.kind {
        for arg in outputs {
            if !matches!(&arg.value.kind,T::Named(path) if path.as_slice()==["_"]){
                validate_declared_parameter_type(project,module,&arg.value,allowed,&format!("{subject} bound"),diagnostics);
            }
        }
    }
    if args.len()!=expected {
        diagnostics.push(Diagnostic::error("HUE-R009",format!("{subject} bound needs {expected} caller input arguments"),bound.span));return;
    }
    if matches!(&bound.kind,T::AssociatedRef{..}) {
        match declared_output_arguments(project,id,bound) {
            Err(message)=>diagnostics.push(Diagnostic::error("HUE-R009",message,bound.span)),
            Ok(args) if args.iter().flatten().any(|ty|matches!(&ty.kind,T::Named(path) if path.as_slice()==["_"]))=>
                diagnostics.push(Diagnostic::error("HUE-R009","'_' is not an associated output bound constraint",bound.span)),
            _=>{}
        }
    }
}

fn validate_impl_constraints(loader:&mut Loader<'_>){
    for (module,_,_,item) in &loader.impls {
        if item.generic_parameters.iter().all(|param|param.bound.is_none()&&param.default.is_none())&&item.where_predicates.is_empty(){continue;}
        let mut names=item.generic_parameters.iter().map(|param|param.name.clone()).collect::<BTreeSet<_>>();
        names.insert("Self".into());
        let mut all=names.clone();
        if let Some((path,_))=traits::trait_reference(&item.trait_ty){
            if let Ok((Target::Trait(id),_))=loader.project.lookup(*module,path){
                all.extend(loader.project.traits[id].declaration.generics.iter().cloned());
            }
        }
        for param in &item.generic_parameters{
            if let Some(default)=&param.default{
                validate_declared_parameter_type(&loader.project,*module,default,&names,&format!("implementation parameter '{}' default",param.name),&mut loader.diagnostics);
                let mut check=default.clone();
                traits::visit_type(&mut check,&mut |node|if let Node::Ty(t)=node{
                    if matches!(&t.kind,T::Projection(..)){
                        loader.diagnostics.push(Diagnostic::error("HUE-R009","implementation parameter default cannot yet project associated outputs before witness materialization",t.span));
                    }
                });
            }
            if let Some(bound)=&param.bound{
                validate_declared_bound(&loader.project,*module,bound,&all,&format!("implementation parameter '{}'",param.name),&mut loader.diagnostics);
            }
        }
        for predicate in &item.where_predicates{
            validate_declared_parameter_type(&loader.project,*module,&predicate.subject,&all,"implementation where subject",&mut loader.diagnostics);
            validate_declared_bound(&loader.project,*module,&predicate.bound,&all,"implementation where predicate",&mut loader.diagnostics);
        }
    }
}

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
        let Some((at,bt))=template.pair_traits.as_ref() else{return;};let from=self.functions[caller].module;
        // Missing exact type pairs only. Input application identity is part
        // of the request's authority; invisible witnesses do not become visible.
        let possible=|(trait_id,inputs):&(usize,Vec<String>),receiver:&str|self.open_bound_traits.contains(trait_id)||self.scoped.implementations.iter().enumerate().any(|(id,imp)|imp.key.trait_id==*trait_id&&imp.key.arguments==*inputs&&imp.key.receiver==receiver&&self.implementation_visible(from,id,None));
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

/// Validate named and positional outputs against the resolved declaration.
/// Keep missing entries explicit: omitted bound outputs are unconstrained,
/// whereas an implementation must provide every declared output.
fn declared_output_arguments(
    project: &Project, id: usize, ty: &Type,
) -> Result<Vec<Option<Type>>, String> {
    let T::AssociatedRef { inputs, outputs, .. } = &ty.kind else {
        return Err("expected bracketed associated output arguments".into());
    };
    let declaration=&project.traits[id].declaration;
    let names=declaration.associated_names().collect::<Vec<_>>();
    if names.is_empty() {
        return Err(format!("trait '{}' declares no associated outputs",declaration.name));
    }
    if inputs.len()!=declaration.input_generics().len() {
        return Err(format!("trait '{}' needs {} caller input arguments before its associated outputs",declaration.name,declaration.input_generics().len()));
    }
    let mut assigned=vec![None;names.len()];
    for arg in outputs {
        let index=if let Some(name)=&arg.name {
            names.iter().position(|member| *member==name)
                .ok_or_else(||format!("unknown associated output '{name}' on trait '{}'",declaration.name))?
        } else {
            assigned.iter().position(Option::is_none)
                .ok_or_else(||format!("too many associated outputs for trait '{}'",declaration.name))?
        };
        if assigned[index].is_some() {
            return Err(format!("associated output '{}' is specified more than once",names[index]));
        }
        assigned[index]=Some(arg.value.clone());
    }
    Ok(assigned)
}

pub(super) fn bound_output_constraints(project:&Project,module:usize,id:usize,bound:&Type,parameter:&str)
    -> Result<Vec<(usize,String)>,String> {
    if !matches!(&bound.kind,T::AssociatedRef { .. }) { return Ok(Vec::new()); }
    declared_output_arguments(project,id,bound)?.into_iter().enumerate().filter_map(|(index,ty)|ty.map(|ty|(index,ty)))
        .map(|(index,ty)| {
            if matches!(&ty.kind,T::Named(path) if path.as_slice()==["_"]){return Err("'_' infers an implementation output, not a bound constraint".into());}
            project.trait_argument_keys(module,&[ty],1,Some(parameter))
                .and_then(|mut keys|keys.pop()).map(|key|(index,key))
                .ok_or_else(||"associated output constraint needs a supported concrete type".into())
        })
        .collect()
}

fn normalize_header_impl(loader:&mut Loader<'_>,module:usize,span:Span,item:&mut ImplDecl)->bool {
    // An omitted output header is an inference/default request only for
    // a resolved associated trait. Legacy body definitions stay unchanged.
    if item.associated.is_none() && !matches!(&item.trait_ty.kind,T::AssociatedRef { .. }) {
        if let Some((path,inputs))=traits::trait_reference(&item.trait_ty) {
            if associated(&loader.project,module,path).is_some(){
                item.trait_ty.kind=T::AssociatedRef{path:path.to_vec(),inputs:inputs.to_vec(),input_names:Vec::new(),outputs:Vec::new()};
            }
        }
    }
    let T::AssociatedRef {path,inputs,..}=&item.trait_ty.kind else{return true;};
    let (path,inputs)=(path.clone(),inputs.clone());
    let result=(||{
        let (Target::Trait(id),_)=loader.project.lookup(module,&path)? else {
            return Err("associated output arguments require a resolved trait".into());
        };
        if item.associated.is_some() {
            return Err("specify associated outputs in the impl header or legacy body types, not both".into());
        }
        let names=loader.project.traits[id].declaration.associated_names().cloned().collect::<Vec<_>>();
        let assigned=declared_output_arguments(&loader.project,id,&item.trait_ty)?;
        let specs=&loader.project.traits[id].declaration.associated_parameters;
        let mut values=names.into_iter().zip(assigned).map(|(name,value)|{
            let value=match value {
                Some(ty) if matches!(&ty.kind,T::Named(path) if path.as_slice()==["_"])=>AssociatedValue::Infer,
                Some(ty)=>AssociatedValue::Type(ty),
                None if specs.iter().any(|spec|spec.name==name&&spec.default.is_some())=>AssociatedValue::Default,
                None=>AssociatedValue::Infer,
            };
            (name,value)
        }).collect::<Vec<_>>().into_iter();
        let (name,value)=values.next().expect("validated nonempty output declaration");
        item.associated=Some(Box::new(AssociatedDef {
            capacity:item.plain_capacity.take(),name,generics:std::mem::take(&mut item.plain_generics),
            value,additional:values.collect(),
        }));
        item.trait_ty.kind=if inputs.is_empty(){T::Named(path)}else{T::Generic(path,inputs)};
        Ok::<(),String>(())
    })();
    match result {
        Ok(())=>true,
        Err(message)=>{
            loader.diagnostics.push(Diagnostic::error("HUE-R009",message,span));
            false
        }
    }
}

/// Resolve the declaration lane before interpreting named/default caller
/// inputs. These values are never inferred from associated output types.
fn normalize_input_application(loader:&mut Loader<'_>,module:usize,id:usize,ty:&mut Type) {
    let Some((path,args))=traits::trait_reference(ty) else{return;};
    let input_arity=loader.project.traits[id].declaration.input_parameters.len();
    let named=matches!(&ty.kind,T::AssociatedRef{input_names,..} if input_names.iter().any(Option::is_some));
    // Ordinary exact positional applications need no clone or normalization.
    // An output-only trait's old explicit angle arguments remain supported
    // legacy output constraints. Only actual caller inputs are normalized.
    if !named&&(input_arity==0||args.len()==input_arity){return;}
    let path=path.to_vec();let args=args.to_vec();
    let declaration=loader.project.traits[id].declaration.clone();
    let owner=loader.project.traits[id].module;
    let params=&declaration.input_parameters;
    let input_names=match &ty.kind {T::AssociatedRef{input_names,..}=>input_names.clone(),_=>Vec::new()};
    let mut slots=vec![None;params.len()];
    for (i,arg) in args.into_iter().enumerate(){
        let index=if let Some(name)=input_names.get(i).and_then(|name|name.as_ref()){
            params.iter().position(|param|param.name==*name)
        }else{slots.iter().position(Option::is_none)};
        let Some(index)=index else{
            loader.diagnostics.push(Diagnostic::error("HUE-R009",format!("trait '{}' needs {} caller input arguments; unknown named or excessive caller input",declaration.name,params.len()),ty.span));return;
        };
        if slots[index].is_some(){
            loader.diagnostics.push(Diagnostic::error("HUE-R009",format!("caller input '{}' is specified more than once",params[index].name),ty.span));return;
        }
        slots[index]=Some(arg);
    }
    let mut bindings=Bindings::new();
    for (param,slot) in params.iter().zip(&slots){if let Some(actual)=slot{bindings.insert(param.name.clone(),actual.clone());}}
    loop {
        let ready=slots.iter().enumerate().filter_map(|(index,slot)| {
            if slot.is_some(){return None;}
            let mut default=params[index].default.clone()?;
            let mut missing=false;
            traits::visit_type(&mut default,&mut |node|if let Node::Ty(t)=node{
                if let T::Named(path)=&t.kind && let [name]=path.as_slice() {
                    if params.iter().any(|p|p.name==*name)&&!bindings.contains_key(name){missing=true;}
                    if name=="Self"||declaration.associated_names().any(|output|output==name){missing=true;}
                }
            });
            (!missing).then_some((index,default))
        }).collect::<Vec<_>>();
        if ready.is_empty(){break;}
        for (index,default) in ready {
            let actual=rebind_parameters(&mut loader.project,owner,module,default,&bindings);
            bindings.insert(params[index].name.clone(),actual.clone());slots[index]=Some(actual);
        }
    }
    let Some(inputs)=slots.into_iter().collect::<Option<Vec<_>>>() else{
        loader.diagnostics.push(Diagnostic::error("HUE-R009",format!("trait '{}' needs {} caller input arguments (missing input or cyclic/unresolved default)",declaration.name,params.len()),ty.span));return;
    };
    let outputs=match &mut ty.kind{T::AssociatedRef{outputs,..}=>std::mem::take(outputs),_=>Vec::new()};
    ty.kind=if outputs.is_empty(){
        if inputs.is_empty(){T::Named(path)}else{T::Generic(path,inputs)}
    }else{T::AssociatedRef{path,inputs,input_names:Vec::new(),outputs}};
}

fn trait_reference_id(loader:&Loader<'_>,module:usize,ty:&Type,provider_selection:bool)->Option<usize>{
    let (path,_)=traits::trait_reference(ty)?;
    let declared=match loader.project.lookup(module,path){Ok((Target::Trait(id),_))=>Some(id),_=>None};
    if provider_selection {
        let (name,provider_path)=path.split_last()?;
        if !provider_path.is_empty() {
            if let Ok((Target::Module(provider),_))=loader.project.lookup(module,provider_path) {
                if declared.is_none_or(|id|loader.project.traits[id].module!=provider){
                    let candidates=loader.impls.iter().filter_map(|(owner,_,visibility,item)|{
                        if *owner!=provider||visibility.is_private()||!loader.project.visible(module,provider,*visibility){return None;}
                        let (path,_)=traits::trait_reference(&item.trait_ty)?;
                        let Ok((Target::Trait(id),_))=loader.project.lookup(provider,path) else{return None;};
                        declared.map_or_else(||loader.project.traits[id].declaration.name==*name,|declared|declared==id).then_some(id)
                    }).collect::<BTreeSet<_>>();
                    if candidates.len()==1{return candidates.first().copied();}
                }
            }
        }
    }
    declared
}

fn normalize_trait_input_applications(loader:&mut Loader<'_>){
    // General record generic arguments remain untouched; only actual trait
    // reference positions are processed after nominal import resolution.
    for index in 0..loader.impls.len(){
        let (module,_,_,item)=&loader.impls[index];let module=*module;
        let mut ty=item.trait_ty.clone();
        let mut parameters=item.generic_parameters.clone();let mut predicates=item.where_predicates.clone();
        if let Some(id)=trait_reference_id(loader,module,&ty,false){normalize_input_application(loader,module,id,&mut ty);}
        for bound in parameters.iter_mut().filter_map(|param|param.bound.as_mut()).chain(predicates.iter_mut().map(|predicate|&mut predicate.bound)){
            if let Some(id)=trait_reference_id(loader,module,bound,false){normalize_input_application(loader,module,id,bound);}
        }
        loader.impls[index].3.trait_ty=ty;
        loader.impls[index].3.generic_parameters=parameters;loader.impls[index].3.where_predicates=predicates;
    }
    for index in 0..loader.impl_uses.len(){
        let (module,_,ty,_)=&loader.impl_uses[index];let module=*module;let mut ty=ty.clone();
        if let Some(id)=trait_reference_id(loader,module,&ty,true){normalize_input_application(loader,module,id,&mut ty);loader.impl_uses[index].2=ty;}
    }
    for index in 0..loader.project.bound_functions.len(){
        let entry=&loader.project.bound_functions[index];let module=entry.module;
        let mut first=entry.function.trait_bound.clone();let mut second=entry.function.second_trait_bound.clone();
        for ty in first.iter_mut().chain(second.iter_mut()){
            if let Some(id)=trait_reference_id(loader,module,ty,false){normalize_input_application(loader,module,id,ty);}
        }
        loader.project.bound_functions[index].function.trait_bound=first;
        loader.project.bound_functions[index].function.second_trait_bound=second;
    }
    for index in 0..loader.project.traits.len(){
        let entry=&loader.project.traits[index];let module=entry.module;
        let mut inputs=entry.declaration.input_parameters.clone();let mut outputs=entry.declaration.associated_parameters.clone();
        let mut predicates=entry.declaration.where_predicates.clone();
        for bound in inputs.iter_mut().chain(outputs.iter_mut()).filter_map(|parameter|parameter.bound.as_mut())
            .chain(predicates.iter_mut().map(|predicate|&mut predicate.bound)){
            if let Some(id)=trait_reference_id(loader,module,bound,false){normalize_input_application(loader,module,id,bound);}
        }
        loader.project.traits[index].declaration.input_parameters=inputs;
        loader.project.traits[index].declaration.associated_parameters=outputs;
        loader.project.traits[index].declaration.where_predicates=predicates;
    }
}

pub(super) fn lower(loader: &mut Loader<'_>,requests:Option<&BTreeSet<super::ValueRequest>>) {
    normalize_trait_input_applications(loader);
    validate_output_declarations(loader);
    validate_impl_constraints(loader);
    if !loader
        .impls
        .iter()
        .any(|(_, _, _, i)| i.associated.is_some() || i.is_open_pattern() || !i.where_predicates.is_empty() || matches!(&i.trait_ty.kind,T::AssociatedRef { .. }))
        && !loader
            .project
            .traits
            .iter()
            .any(|t| t.declaration.associated.is_some()||!t.declaration.where_predicates.is_empty()||t.declaration.input_parameters.iter().any(|parameter|parameter.bound.is_some()))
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
    for (module, span, visibility, mut item) in std::mem::take(&mut loader.impls) {
        if !normalize_header_impl(loader,module,span,&mut item) { continue; }
        if let Some((path,_))=traits::trait_reference(&item.trait_ty)
            && let Ok((Target::Trait(id),_))=loader.project.lookup(module,path)
        {
            let declaration=&loader.project.traits[id].declaration;
            let mut invalid=false;
            for method in &item.methods {
                let f=&method.function;
                let required=declaration.methods.iter().find(|m|m.function.name==f.name);
                let declared_empty=required.is_some_and(|m|traits::empty_trait_memory_clause(&m.function));
                let explicit_empty=traits::empty_trait_memory_clause(f);
                if explicit_empty&&!declared_empty
                    || declared_empty && (!traits::empty_trait_memory_projection_shape(f)
                        || f.permissions.is_some()&&!explicit_empty)
                {
                    loader.diagnostics.push(Diagnostic::error("HUE-R009",
                        "A trait projection implementation must preserve its explicitly declared empty memory effects",method.span));
                    invalid=true;
                }
            }
            for required in &declaration.methods {
                if traits::empty_trait_memory_clause(&required.function)
                    && !item.methods.iter().any(|method|method.function.name==required.function.name)
                {
                    loader.diagnostics.push(Diagnostic::error("HUE-R009",
                        "A declared empty-effect trait projection must have an implementation",span));
                    invalid=true;
                }
            }
            if invalid {continue;}
        }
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
                let valid=types.iter().all(|n| n!="Self" && !traits::is_named_concrete(n) && (used.contains(n)||has_impl_default(&item,n)) && names.insert(n))
                    && valid_capacity_pattern(&item.target,capacity)
                    && capacity.is_none_or(|n| n!="Self" && !names.iter().any(|t| t.as_str()==n) && has_extent(&item.target,n));
                if !valid || !visibility.is_private() || !matches!(&item.trait_ty.kind,T::Named(_)) {
                    loader.diagnostics.push(Diagnostic::error("HUE-R009","open ordinary trait impl requires a private, parameter-free interface and distinct receiver parameters",span));
                    continue;
                }
                if !item.is_open_pattern(){concrete.push((id,module,item.target.clone(),Vec::new(),span,(module,span.file,span.start,span.end)));}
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
            || !traits::trait_reference(&item.trait_ty).is_some_and(|(_,inputs)|inputs.len()==decl.input_generics().len())
            || (!visibility.is_private() && item.is_open_pattern())
        {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                format!(
                    "define exactly the associated types '{}' for '{}' (open associated impls remain unscoped)",
                    decl.associated_names().cloned().collect::<Vec<_>>().join(", "),
                    decl.name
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
            let inputs=traits::trait_reference(&item.trait_ty).expect("validated trait application").1.to_vec();
            concrete.push((id, module, item.target.clone(), inputs, span,(module,span.file,span.start,span.end)));
        }
        state
            .patterns
            .entry(id)
            .or_default()
            .push((module, span, visibility, item));
    }
    // Ordinary concrete traits do not pass through associated specialization.
    // Validate any declared caller input bounds on those exact impls too.
    let ordinary_checks=loader.impls.iter().filter_map(|(module,span,_,item)|{
        let (path,args)=traits::trait_reference(&item.trait_ty)?;
        let Ok((Target::Trait(id),_))=loader.project.lookup(*module,path) else{return None;};
        let decl=&loader.project.traits[id].declaration;
        ((decl.input_parameters.iter().any(|param|param.bound.is_some())||!decl.where_predicates.is_empty()||!item.where_predicates.is_empty())&&args.len()==decl.input_generics().len())
            .then(||(*module,*span,id,item.clone(),args.to_vec()))
    }).collect::<Vec<_>>();
    for (module,span,id,item,inputs) in ordinary_checks {
        state.register_parameter_checks(loader,id,module,&item,&inputs,&[],&[],span);
        let bindings=loader.project.traits[id].declaration.input_generics().iter().cloned().zip(inputs).collect::<Bindings>();
        state.register_impl_checks(loader,module,&item,&bindings,span);
    }
    for (id, module, ty, inputs, span, witness) in concrete {
        state.materialize_application(loader, module, id, ty, inputs, span, Some(witness));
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
                    let resolve=|bound:&Type|pair_application(&loader.project,module,bound);
                    let (Some((at,ai)),Some((bt,bi)))=(f.trait_bound.as_ref().and_then(resolve),f.second_trait_bound.as_ref().and_then(resolve)) else{continue;};
                    let (Some(a),Some(b))=(a.syntax(&mut loader.project,module,span),b.syntax(&mut loader.project,module,span)) else{continue;};
                    let (Some(ak),Some(bk))=(self::key(&loader.project,module,&a),self::key(&loader.project,module,&b)) else{continue;};
                    loader.project.bound_functions[index].pair_demands.insert((ak,bk));
                    state.demand_application(loader,module,at,a,ai,span);state.demand_application(loader,module,bt,b,bi,span);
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

// The generic template's resolved declaration fixes caller inputs for each
// independent side. Legacy output-only angle arguments remain constraints;
// they never become caller input demands.
fn pair_application(project:&Project,module:usize,bound:&Type)->Option<(usize,Vec<Type>)>{
    let (path,args)=traits::trait_reference(bound)?;
    let (Target::Trait(id),_)=project.lookup(module,path).ok()?else{return None;};
    let declaration=&project.traits[id].declaration;
    let arity=declaration.input_generics().len();
    if args.len()!=arity&&!(declaration.associated.is_some()&&arity==0&&args.len()==declaration.generics.len()){return None;}
    Some((id,args[..arity].to_vec()))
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
        T::Projection(base,member) if parameter_type(base)=>Some(member),
        _=>None,
    }?;
    associated_index(project,trait_id,member)
}

impl Project {
    /// Declaration-only type validation for an interface-bounded template with
    /// no concrete specialization demand. An abstract output is a parameter,
    /// NOT a concrete layout, selected implementation, or executable proof.
    /// Keep these synthetic parameter identities local to signature checking.
    pub(crate) fn abstract_bound_signature_type(
        &self, template: &super::BoundFunction, mut ty: Type,
        params: &mut Vec<String>, diagnostics: &mut Vec<Diagnostic>,
    ) -> Type {
        let function = &template.function;
        let bounds = [function.trait_bound.as_ref(), function.second_trait_bound.as_ref()]
            .into_iter().enumerate().filter_map(|(index,bound)| {
                let parameter = function.generics.get(index)?;
                let (path,_) = traits::trait_reference(bound?)?;
                let (Target::Trait(id),_) = self.lookup(template.module,path).ok()? else {return None};
                Some((index,parameter,id))
            }).collect::<Vec<_>>();
        let is_parameter = |ty: &Type| matches!(&ty.kind,T::Named(path)
            if matches!(path.as_slice(),[name] if function.generics.contains(name)));
        traits::visit_type(&mut ty,&mut |node| {
            let Node::Ty(t)=node else {return};
            let candidates=bounds.iter().filter_map(|(index,parameter,id)| {
                bound_member(self,template.module,*id,parameter,t)
                    .map(|member|(*index,*id,member))
            }).collect::<Vec<_>>();
            match candidates.as_slice() {
                [(index,id,member)] => {
                    let name=format!("<abstract associated output {index}:{id}:{member}>");
                    if !params.contains(&name) {params.push(name.clone());}
                    t.kind=T::Named(vec![name]);
                    return;
                }
                [] => {}
                _ => {
                    diagnostics.push(Diagnostic::error("HUE-R009",
                        "ambiguous associated output across declared parameter bounds",t.span));
                    t.kind=T::Error;return;
                }
            }
            // Do not let an unrecognized dependent member fall through to a
            // same-spelled module, nominal enum, or unrelated trait lookup.
            // Ordinary generic record applications are not projections.
            let dependent_projection=match &t.kind {
                T::Projection(base,_)=>is_parameter(base),
                T::Named(path)=>matches!(path.as_slice(),[parameter,_]
                    if function.generics.contains(parameter)),
                T::Generic(path,args) if args.len()==1&&is_parameter(&args[0]) =>
                    path.split_last().is_some_and(|(_,owner)|associated(self,template.module,owner).is_some()),
                _=>false,
            };
            if dependent_projection {
                diagnostics.push(Diagnostic::error("HUE-R009",
                    "associated output is not declared by a matching bound on this type parameter",t.span));
                t.kind=T::Error;
            }
        });
        ty
    }
}

/// Replace only projections of the bound receiver and its selected trait.
/// The concrete implementing type and associated layout already went through
/// ordinary coherence and associated-implementation validation. Preserve the
/// method witness and let the normal type checker/verifier check each body.
pub(super) fn lower_bound_projection(
    project: &mut Project, module: usize, function: &mut crate::syntax::Function,
    trait_id: usize, parameter: &str, receiver_module: usize, receiver_key: &str, inputs:&[Type], outputs: &[Type],
) {
    let names=project.traits[trait_id].declaration.associated_names().cloned().collect::<Vec<_>>();
    if names.is_empty() || names.len()!=outputs.len() { return; }
    let legacy_receiver_argument=inputs.is_empty();
    let outputs=outputs.iter().cloned().map(|output| rebind(project, receiver_module, module, output)).collect::<Vec<_>>();
    let mut full_arguments=inputs.iter().cloned().map(|input|rebind(project,receiver_module,module,input)).collect::<Vec<_>>();
    full_arguments.extend(outputs.iter().cloned());
    let parameter_type = |t: &Type| matches!(&t.kind, T::Named(path) if path.as_slice() == [parameter]);
    traits::visit_function(function, |node| match node {
        Node::Ty(ty) => {
            if let Some(index)=bound_member(project,module,trait_id,parameter,ty) { ty.kind=outputs[index].kind.clone(); }
        }
        Node::Expr(e) => {
            if let E::TraitMethodPath(call) = &mut e.kind
                && legacy_receiver_argument && call.target.is_none() && call.arguments.len() == 1 && parameter_type(&call.arguments[0])
                && associated(project, module, &call.trait_path) == Some(trait_id) {
                call.target = Some(receiver_key.to_owned());
                call.arguments = full_arguments.clone();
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
                    let (index,id,receiver,inputs)=self.bound_receiver(loader,module,expr,locals)?;
                    let application=Self::application_key(&loader.project,module,id,&receiver,&inputs)?;
                    let witness=self.selected_pattern(loader,module,&application,&receiver,&inputs).ok()?;
                    let (selected,outputs)=self.outputs.get(&(application,witness))?.clone();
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

    fn bound_receiver(&self,loader:&mut Loader<'_>,module:usize,expr:&crate::syntax::Expr,locals:&LocalTypes)->Option<(usize,usize,Type,Vec<Type>)> {
        let E::Call(callee,args,_) = &expr.kind else { return None; };
        let E::Path(path) = &callee.kind else { return None; };
        if path.len()==1 && locals.contains_key(&path[0]) { return None; }
        let (Target::BoundFunction(index),_) = loader.project.lookup(module,path).ok()? else { return None; };
        let bound = &loader.project.bound_functions[index];
        if args.len()!=bound.function.params.len() || !bound.function.value_params.is_empty(){return None;}
        let (trait_path,type_args) = bound.function.trait_bound.as_ref().and_then(traits::trait_reference)?;
        let (Target::Trait(id),_)=loader.project.lookup(bound.module,trait_path).ok()? else{return None;};
        let input_count=loader.project.traits[id].declaration.input_generics().len();
        if type_args.len()!=input_count { return None; }
        let (bound_owner,raw_inputs)=(bound.module,type_args.to_vec());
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
        let inputs=raw_inputs.into_iter().map(|input|rebind(&mut loader.project,bound_owner,module,input)).collect::<Vec<_>>();
        Self::application_key(&loader.project,module,id,&ty,&inputs)?;
        Some((index,id,ty,inputs))
    }

    fn application_key(project:&Project,module:usize,id:usize,ty:&Type,inputs:&[Type])->Option<Application>{
        if inputs.len()!=project.traits[id].declaration.input_generics().len(){return None;}
        Some((id,inputs.iter().map(|input|key(project,module,input)).collect::<Option<Vec<_>>>()?,key(project,module,ty)?))
    }

    fn demand_trait(&mut self,loader:&mut Loader<'_>,module:usize,id:usize,ty:Type,span:Span) {
        self.demand_application(loader,module,id,ty,Vec::new(),span);
    }

    fn demand_application(&mut self,loader:&mut Loader<'_>,module:usize,id:usize,ty:Type,inputs:Vec<Type>,span:Span) {
        let ty=rebind(&mut loader.project,module,module,ty);
        let Some(application)=Self::application_key(&loader.project,module,id,&ty,&inputs) else{return;};
        let witnesses=self.visible_patterns(loader,module,&application,&ty,&inputs);
        for witness in witnesses {
            if self.outputs.contains_key(&(application.clone(),witness)){continue;}
            self.materialize_application(loader,module,id,ty.clone(),inputs.clone(),span,Some(witness));
        }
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
        let Some((_,id,ty,inputs))=self.bound_receiver(loader,module,expr,locals) else{return;};
        self.demand_application(loader,module,id,ty,inputs,expr.span);
    }

    fn discover_pair_call(&mut self,loader:&mut Loader<'_>,module:usize,expr:&crate::syntax::Expr,locals:&LocalTypes)->bool {
        let E::Call(callee,args,_)=&expr.kind else{return false;};let E::Path(path)=&callee.kind else{return false;};
        if path.len()==1 && locals.contains_key(&path[0]){return false;}
        let Ok((Target::BoundFunction(index),_))=loader.project.lookup(module,path) else{return false;};
        let template=&loader.project.bound_functions[index];let f=&template.function;
        if f.second_trait_bound.is_none(){return false;}
        let Some(slot)=template.pair_input else{return true;};
        let owner=template.module;
        let resolve=|ty:&Type|pair_application(&loader.project,owner,ty);
        let Some((first,first_inputs))=f.trait_bound.as_ref().and_then(resolve) else{return true;};
        let Some((second,second_inputs))=f.second_trait_bound.as_ref().and_then(resolve) else{return true;};
        let first_inputs=first_inputs.into_iter().map(|ty|rebind(&mut loader.project,owner,module,ty)).collect::<Vec<_>>();
        let second_inputs=second_inputs.into_iter().map(|ty|rebind(&mut loader.project,owner,module,ty)).collect::<Vec<_>>();
        let known=[args.first().and_then(|a|self.local_type(loader,module,a,locals)),args.get(slot).and_then(|a| self.local_type(loader,module,a,locals))];
        let [a,b]=known;
        let a=a.map(|ty|rebind(&mut loader.project,module,module,ty));let b=b.map(|ty|rebind(&mut loader.project,module,module,ty));
        if let Some(ty)=a.clone(){self.demand_application(loader,module,first,ty,first_inputs,expr.span);}
        if let Some(ty)=b.clone(){self.demand_application(loader,module,second,ty,second_inputs,expr.span);}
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
        if key(&loader.project,module,&ty).is_none(){return;}
        let ids=self.patterns.iter().filter_map(|(id,patterns)| {
            // Without a selected input application an open mixed trait
            // cannot be materialized by method name alone.
            if !loader.project.traits[*id].declaration.input_generics().is_empty(){return None;}
            if !loader.project.traits[*id].declaration.methods.iter().any(|method|method.function.name==name && method.function.params.len()==arity+1){return None;}
            patterns.iter().any(|item|{
                let (params,capacity)=item.3.pattern_params();
                let mut args=Bindings::new();
                item.3.is_open_pattern() && unify(&loader.project,item.0,&item.3.target,module,&ty,params,&mut args) && complete_or_defaulted(&item.3,params,&args) && capacity_matches(&loader.project,module,&item.3.target,&ty,capacity)
            }).then_some(*id)
        }).collect::<Vec<_>>();
        for id in ids {self.demand_trait(loader,module,id,ty.clone(),span);}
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

    fn concrete_projection(&mut self,loader:&mut Loader<'_>,module:usize,base:&Type,member:&str,span:Span)->T {
        let Some(receiver)=key(&loader.project,module,base) else {
            loader.diagnostics.push(Diagnostic::error("HUE-R009",
                format!("associated output '{member}' requires a concrete receiver or a selected trait bound"),span));
            return T::Error;
        };
        // Only traits available under an ordinary name in this scope can
        // supply an unqualified projection. Aliases resolve to the same ID.
        let visible=loader.project.modules[module].names.keys().filter_map(|name|
            match loader.project.lookup(module,&[name.clone()]).ok()?.0 {
                Target::Trait(id)=>Some(id),_=>None
            }).collect::<BTreeSet<_>>();
        let mut candidates:BTreeMap<(usize,Vec<String>),(usize,Vec<Type>)>=BTreeMap::new();
        let mut undetermined=false;
        for id in visible {
            let Some(index)=associated_index(&loader.project,id,member) else{continue;};
            let patterns=self.patterns.get(&id).cloned().unwrap_or_default();
            for item in &patterns {
                let (params,capacity)=item.3.pattern_params();
                let mut args=Bindings::new();
                if !unify(&loader.project,item.0,&item.3.target,module,base,params,&mut args)
                    || !capacity_matches(&loader.project,module,&item.3.target,base,capacity){continue;}
                // Receiver-derived input substitutions only. A parameter
                // bound exclusively by a caller input is not inferable from
                // a bare concrete projection.
                if !complete_or_defaulted(&item.3,params,&args){
                    if !loader.project.traits[id].declaration.input_generics().is_empty(){undetermined=true;}
                    continue;
                }
                let Some((_,pattern_inputs))=traits::trait_reference(&item.3.trait_ty) else{continue;};
                let inputs=pattern_inputs.iter().cloned().map(|ty|rebind_parameters(&mut loader.project,item.0,module,ty,&args)).collect::<Vec<_>>();
                let Some(application)=Self::application_key(&loader.project,module,id,base,&inputs) else{undetermined=true;continue;};
                if !self.visible_patterns(loader,module,&application,base,&inputs).contains(&origin(item)){continue;}
                candidates.entry((id,application.1)).or_insert((index,inputs));
            }
        }
        if undetermined {
            loader.diagnostics.push(Diagnostic::error("HUE-R009",
                format!("associated output '{member}' for {receiver} requires a trait bound specifying the caller input arguments"),span));
            return T::Error;
        }
        if candidates.len()==1 {
            let ((id,_),(index,inputs))=candidates.into_iter().next().unwrap();
            return self.project_application(loader,module,id,base.clone(),inputs,span).get(index)
                .map_or(T::Error,|ty|ty.kind.clone());
        }
        if candidates.is_empty() {
            let mut diagnostic=Diagnostic::error("HUE-R009",
                format!("no in-scope trait witness defines associated output '{member}' for {receiver}"),span);
            diagnostic.help.push("Import the trait defining this output, or constrain the receiver with its trait bound.".into());
            loader.diagnostics.push(diagnostic);
        } else {
            let mut diagnostic=Diagnostic::error("HUE-R009",
                format!("ambiguous associated output '{member}' for {receiver}"),span);
            for ((id,inputs),_) in candidates {
                let entry=&loader.project.traits[id];
                diagnostic.related.push(Related{span:entry.span,message:format!("{} defines this output for caller inputs {:?}",loader.project.qualified_trait(id),inputs)});
            }
            diagnostic.help.push("Use a receiver bound selecting one trait application and its caller input arguments.".into());
            loader.diagnostics.push(diagnostic);
        }
        T::Error
    }

    fn rewrite(&mut self, loader: &mut Loader<'_>, module: usize, node: Node<'_>) {
        match node {
            Node::Ty(t) => {
                if let T::Projection(base,member)=&t.kind {
                    // An actual named enum wins over the associated-witness
                    // interpretation. Type parameters and traits retain the
                    // original projection path.
                    if named_enum(&loader.project,module,base){
                        t.kind=T::EnumSubset(base.clone(),vec![member.clone()]);
                    }else{
                        t.kind=self.concrete_projection(loader,module,base,member,t.span);
                    }
                    return;
                }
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
                    && loader.project.traits[id].declaration.input_generics().is_empty()
                {
                    call.target = key(&loader.project, module, arg);
                    call.arguments = self.project(loader, module, id, arg.clone(), e.span);
                }
            }
        }
    }

    // Input and receiver patterns share one substitution environment.
    // The caller's concrete input application is chosen before the output
    // types are evaluated or constrained.
    fn match_application(
        loader:&Loader<'_>, source:usize, item:&Impl, ty:&Type, inputs:&[Type]
    )->Option<Bindings> {
        let (params,capacity)=item.3.pattern_params();
        let (_,pattern_inputs)=traits::trait_reference(&item.3.trait_ty)?;
        if pattern_inputs.len()!=inputs.len(){return None;}
        let mut args=Bindings::new();
        if !unify(&loader.project,item.0,&item.3.target,source,ty,params,&mut args)
            || !pattern_inputs.iter().zip(inputs).all(|(pattern,actual)|
                unify(&loader.project,item.0,pattern,source,actual,params,&mut args))
            || !complete_or_defaulted(&item.3,params,&args)
            || !capacity_matches(&loader.project,source,&item.3.target,ty,capacity) {return None;}
        Some(args)
    }

    fn project(&mut self,loader:&mut Loader<'_>,source:usize,id:usize,ty:Type,span:Span)->Vec<Type> {
        self.project_application(loader,source,id,ty,Vec::new(),span)
    }

    // Selection is based only on caller inputs, receiver, and the existing
    // module visibility/explicit use-impl authority, never on output values.
    fn visible_patterns(&self,loader:&Loader<'_>,source:usize,application:&Application,ty:&Type,inputs:&[Type])->Vec<Origin> {
        let p=&loader.project;
        let (id,input_keys,receiver)=application;
        let mut matched=self.patterns.get(id).into_iter().flatten().filter(|item|
            Self::match_application(loader,source,item,ty,inputs).is_some()).collect::<Vec<_>>();
        let mut selected=BTreeSet::new();
        for (module,_,trait_ty,target) in &loader.impl_uses {
            if *module!=source || key(p,source,target).as_ref()!=Some(receiver){continue;}
            let Some((path,args))=traits::trait_reference(trait_ty) else{continue;};
            let Some((name,provider_path))=path.split_last() else{continue;};
            if provider_path.is_empty(){continue;}
            let Ok((Target::Module(provider),_))=p.lookup(source,provider_path) else{continue;};
            let declared=match p.lookup(source,path) {Ok((Target::Trait(id),_))=>Some(id),_=>None};
            // Match provider identity using the same visible trait naming
            // rule as provider_trait. A conflicting name must not select.
            let provider_traits=self.patterns.iter().filter_map(|(&other,items)| {
                if !declared.map_or_else(||p.traits[other].declaration.name==*name,|declared|declared==other){return None;}
                items.iter().any(|item|item.0==provider&&!item.2.is_private()&&p.visible(source,provider,item.2)).then_some(other)
            }).collect::<BTreeSet<_>>();
            if provider_traits.len()!=1||!provider_traits.contains(id){continue;}
            let Some(keys)=p.trait_argument_keys(source,args,input_keys.len(),None) else{continue;};
            if keys!=*input_keys{continue;}
            for item in &matched {
                if item.0==provider&&!item.2.is_private()&&p.visible(source,provider,item.2){selected.insert(origin(item));}
            }
        }
        matched.retain(|item|p.source_implementation_visible(source,item.0,item.2,None,
            (!selected.is_empty()).then(||selected.contains(&origin(item)))));
        matched.into_iter().map(origin).collect()
    }

    fn selected_pattern(&self,loader:&Loader<'_>,source:usize,application:&Application,ty:&Type,inputs:&[Type])->Result<Origin,usize> {
        let candidates=self.visible_patterns(loader,source,application,ty,inputs);
        if candidates.len()==1{Ok(candidates[0])}else{Err(candidates.len())}
    }

    fn project_application(&mut self,loader:&mut Loader<'_>,source:usize,id:usize,ty:Type,inputs:Vec<Type>,span:Span)->Vec<Type> {
        self.materialize_application(loader,source,id,ty,inputs,span,None)
    }

    /// Resolve a declaration-authored type, including projections, with
    /// explicit lexical authority. Concrete projections keep the authoring
    /// module's trait and implementation scope. A direct bound parameter
    /// projects from that declared trait's actual selected implementation.
    fn declaration_type(&mut self,loader:&mut Loader<'_>,owner:usize,module:usize,mut ty:Type,
        bindings:&Bindings,bounds:&DeclaredBounds)->Type {
        let mut resolved=bindings.clone();
        let mut index=0usize;
        traits::visit_type(&mut ty,&mut |node|if let Node::Ty(t)=node {
            let T::Projection(base,member)=&t.kind else{return;};
            let base=base.as_ref().clone();let member=member.clone();let span=t.span;
            let direct=match &base.kind{
                T::Named(path) if path.len()==1=>bounds.get(&path[0]).into_iter().flatten().filter(|bound|!copy_bound(bound)).cloned().collect::<Vec<_>>(),
                _=>Vec::new(),
            };
            let actual_base=rebind_parameters(&mut loader.project,owner,module,base,&resolved);
            let output=if !direct.is_empty(){
                let mut candidates=BTreeMap::<Application,(usize,Vec<Type>)>::new();
                for bound in direct {
                    let Some((path,args))=traits::trait_reference(&bound) else{continue;};
                    let Ok((Target::Trait(id),_))=loader.project.lookup(owner,path) else{continue;};
                    let Some(output)=associated_index(&loader.project,id,&member) else{continue;};
                    let inputs=args.iter().cloned().map(|arg|rebind_parameters(&mut loader.project,owner,module,arg,&resolved)).collect::<Vec<_>>();
                    if let Some(application)=Self::application_key(&loader.project,module,id,&actual_base,&inputs){candidates.entry(application).or_insert((output,inputs));}
                }
                if candidates.len()==1{
                    let ((id,_,_),(output,inputs))=candidates.into_iter().next().unwrap();
                    self.project_application(loader,module,id,actual_base,inputs,span).get(output).cloned().unwrap_or(Type{kind:T::Error,span})
                }else{
                    let message=if candidates.is_empty(){format!("declared parameter bound does not supply associated output '{member}'")}else{format!("ambiguous associated output '{member}' across declared parameter bounds")};
                    loader.diagnostics.push(Diagnostic::error("HUE-R009",message,span));Type{kind:T::Error,span}
                }
            }else{
                let base=rebind(&mut loader.project,module,owner,actual_base);
                let kind=if named_enum(&loader.project,owner,&base){T::EnumSubset(Box::new(base),vec![member])}
                    else{self.concrete_projection(loader,owner,&base,&member,span)};
                rebind(&mut loader.project,owner,module,Type{kind,span})
            };
            // The result already belongs to the destination module. Preserve
            // its exact identity while rebinding the enclosing declaration.
            let marker=format!("<declared projection result {index}>");index+=1;
            resolved.insert(marker.clone(),output);
            t.kind=T::Named(vec![marker]);
        });
        rebind_parameters(&mut loader.project,owner,module,ty,&resolved)
    }

    /// Resolve only declared type evidence. Inference never examines or
    /// evaluates a method body. All instantiated signatures still pass the
    /// ordinary trait checker, and output defaults retain declaration scope.
    fn finish_outputs(&mut self,loader:&mut Loader<'_>,id:usize,module:usize,item:&ImplDecl,
        inputs:&[Type],impl_args:&Bindings,names:&[String],slots:&mut [Option<Type>],
        defaults:&BTreeSet<usize>,inferred:&BTreeSet<usize>,span:Span) {
        let owner=loader.project.traits[id].module;
        let declaration=loader.project.traits[id].declaration.clone();
        let bounds=parameter_bounds(declaration.input_parameters.iter().chain(&declaration.associated_parameters),&declaration.where_predicates);
        let mut bindings=declaration.input_generics().iter().cloned().zip(inputs.iter().cloned()).collect::<Bindings>();
        bindings.insert("Self".into(),item.target.clone());
        let refresh=|bindings:&mut Bindings,slots:&[Option<Type>]|{
            for (name,slot) in names.iter().zip(slots){
                if let Some(ty)=slot{bindings.insert(name.clone(),ty.clone());}
            }
        };
        refresh(&mut bindings,slots);
        // Resolve a default only after all of its named output dependencies
        // are available, irrespective of declaration order.
        let mut remaining=defaults.clone();
        let resolve_defaults=|this:&mut Self,loader:&mut Loader<'_>,slots:&mut [Option<Type>],
            bindings:&mut Bindings,remaining:&mut BTreeSet<usize>|{
            loop {
                let ready=remaining.iter().copied().filter(|&index|{
                    let Some(spec)=declaration.associated_parameters.iter().find(|spec|spec.name==names[index])else{return false;};
                    let Some(mut ty)=spec.default.clone() else{return false;};
                    let mut missing=false;
                    traits::visit_type(&mut ty,&mut |node|if let Node::Ty(t)=node {
                        if let T::Named(path)=&t.kind && let [name]=path.as_slice() && names.contains(name)&&!bindings.contains_key(name){missing=true;}
                    });
                    !missing
                }).collect::<Vec<_>>();
                if ready.is_empty(){break;}
                for index in ready {
                    let default=declaration.associated_parameters.iter().find(|spec|spec.name==names[index]).and_then(|spec|spec.default.clone()).expect("validated default");
                    let actual=this.declaration_type(loader,owner,module,default,bindings,&bounds);
                    slots[index]=Some(actual.clone());bindings.insert(names[index].clone(),actual);remaining.remove(&index);
                }
            }
        };
        resolve_defaults(self,loader,slots,&mut bindings,&mut remaining);
        if !inferred.is_empty(){
            let missing=slots.iter().enumerate().filter_map(|(index,slot)|slot.is_none().then_some(index)).collect::<Vec<_>>();
            let placeholders=missing.iter().map(|index|format!("<associated inference {index}>")).collect::<Vec<_>>();
            let mut pattern_bindings=bindings.clone();
            for (&index,name) in missing.iter().zip(&placeholders){
                pattern_bindings.insert(names[index].clone(),Type{kind:T::Named(vec![name.clone()]),span});
            }
            let mut actual_bindings=impl_args.clone();actual_bindings.insert("Self".into(),item.target.clone());
            let mut evidence=Bindings::new();
            let mut compatible=true;
            for method in &declaration.methods {
                let Some(actual)=item.methods.iter().find(|other|other.function.name==method.function.name) else{continue;};
                // Method-generic types are not evidence for a concrete output.
                if !method.function.generics.is_empty()||!actual.function.generics.is_empty(){continue;}
                let expected=method.function.params.iter().map(|param|param.ty.clone()).chain(method.function.ret.iter().cloned());
                let actual=actual.function.params.iter().map(|param|param.ty.clone()).chain(actual.function.ret.iter().cloned());
                for (pattern,ty) in expected.zip(actual){
                    let mut pattern=rebind_parameters(&mut loader.project,owner,module,pattern,&pattern_bindings);
                    let mut contains=false;
                    traits::visit_type(&mut pattern,&mut |node|if let Node::Ty(t)=node {
                        if let T::Named(path)=&t.kind && let [name]=path.as_slice() && placeholders.contains(name){contains=true;}
                    });
                    if !contains{continue;}
                    let actual=rebind_parameters(&mut loader.project,module,module,ty,&actual_bindings);
                    if !unify(&loader.project,module,&pattern,module,&actual,&placeholders,&mut evidence){compatible=false;break;}
                }
                if !compatible{break;}
            }
            if !compatible {
                loader.diagnostics.push(Diagnostic::error("HUE-R009","conflicting associated output types inferred from implementation method signatures",span));
                return;
            }
            for &index in inferred {
                let name=format!("<associated inference {index}>");
                if let Some(actual)=evidence.get(&name).filter(|actual|key(&loader.project,module,actual).is_some()).cloned(){
                    slots[index]=Some(actual.clone());bindings.insert(names[index].clone(),actual);
                }else{
                    loader.diagnostics.push(Diagnostic::error("HUE-R009",format!("cannot infer associated output '{}' from implementation method signatures; specify its type",names[index]),span));
                }
            }
            resolve_defaults(self,loader,slots,&mut bindings,&mut remaining);
        }
        for index in remaining {
            loader.diagnostics.push(Diagnostic::error("HUE-R009",format!("cyclic or unresolved default for associated output '{}'",names[index]),span));
        }
    }

    fn register_parameter_checks(&mut self,loader:&mut Loader<'_>,id:usize,module:usize,item:&ImplDecl,
        inputs:&[Type],names:&[String],outputs:&[Type],span:Span) {
        let owner=loader.project.traits[id].module;
        let declaration=loader.project.traits[id].declaration.clone();
        let mut bindings=declaration.input_generics().iter().cloned().zip(inputs.iter().cloned()).collect::<Bindings>();
        bindings.extend(names.iter().cloned().zip(outputs.iter().cloned()));
        bindings.insert("Self".into(),item.target.clone());
        let bounds=parameter_bounds(declaration.input_parameters.iter().chain(&declaration.associated_parameters),&declaration.where_predicates);
        let origin=bound_origin(&loader.project,module,id,&item.target,inputs,false);
        let parameters=declaration.input_parameters.iter().zip(inputs).map(|(spec,actual)|(spec,actual,"caller input"))
            .chain(declaration.associated_parameters.iter().filter_map(|spec|{
                let index=names.iter().position(|name|name==&spec.name)?;
                outputs.get(index).map(|actual|(spec,actual,"associated output"))
            }));
        for (spec,output,subject) in parameters {
            let Some(bound)=spec.bound.as_ref() else{continue;};
            self.register_bound_check(loader,owner,module,output,bound,&bindings,&bounds,format!("{subject} '{}'",spec.name),origin.clone(),span);
        }
        for predicate in &declaration.where_predicates{
            let subject=self.declaration_type(loader,owner,module,predicate.subject.clone(),&bindings,&bounds);
            self.register_bound_check(loader,owner,module,&subject,&predicate.bound,&bindings,&bounds,"trait where predicate".into(),origin.clone(),span);
        }
    }

    fn register_bound_check(&mut self,loader:&mut Loader<'_>,owner:usize,module:usize,subject:&Type,bound:&Type,
        bindings:&Bindings,bounds:&DeclaredBounds,name:String,origin:Option<BoundOrigin>,span:Span) {
        if copy_bound(bound) {
            loader.project.associated_copy_checks.push((module,subject.clone(),name,span));
            return;
        }
        let Some((path,args))=traits::trait_reference(bound) else{return;};
        let Ok((Target::Trait(trait_id),_))=loader.project.lookup(owner,path) else{return;};
        if args.len()!=loader.project.traits[trait_id].declaration.input_generics().len(){return;}
        let input_types=args.iter().cloned().map(|ty|self.declaration_type(loader,owner,module,ty,bindings,bounds)).collect::<Vec<_>>();
        let Some(application)=Self::application_key(&loader.project,module,trait_id,subject,&input_types) else{
            loader.diagnostics.push(Diagnostic::error("HUE-R009",format!("{name} bound requires supported concrete types"),span));return;
        };
        let mut constraints=Vec::new();
        if matches!(&bound.kind,T::AssociatedRef{..}) {
            let Ok(assigned)=declared_output_arguments(&loader.project,trait_id,bound) else{return;};
            for (index,ty) in assigned.into_iter().enumerate() {
                let Some(ty)=ty else{continue;};
                let actual=self.declaration_type(loader,owner,module,ty,bindings,bounds);
                if let Some(key)=key(&loader.project,module,&actual){constraints.push((index,key));}
                else{loader.diagnostics.push(Diagnostic::error("HUE-R009","associated output bound constraint requires a supported concrete type",span));}
            }
        }
        loader.project.associated_trait_checks.push(OutputTraitCheck{module,trait_id,receiver:application.2,inputs:application.1,constraints,name,span,origin});
        self.demand_application(loader,module,trait_id,subject.clone(),input_types,span);
    }

    fn register_impl_checks(&mut self,loader:&mut Loader<'_>,module:usize,item:&ImplDecl,bindings:&Bindings,span:Span){
        if item.generic_parameters.iter().all(|param|param.bound.is_none())&&item.where_predicates.is_empty(){return;}
        let mut bindings=bindings.clone();bindings.insert("Self".into(),item.target.clone());
        let bounds=parameter_bounds(item.generic_parameters.iter(),&item.where_predicates);
        let origin=(||{
            let (path,args)=traits::trait_reference(&item.trait_ty)?;
            let (Target::Trait(id),_)=loader.project.lookup(module,path).ok()? else{return None;};
            let inputs=args.get(..loader.project.traits[id].declaration.input_generics().len())?;
            bound_origin(&loader.project,module,id,&item.target,inputs,true)
        })();
        if origin.is_none(){
            loader.diagnostics.push(Diagnostic::error("HUE-R009","implementation constraints need a concrete originating witness",span));return;
        }
        for parameter in &item.generic_parameters {
            if let Some(bound)=&parameter.bound {
                if let Some(subject)=bindings.get(&parameter.name){
                    self.register_bound_check(loader,module,module,subject,bound,&bindings,&bounds,format!("implementation parameter '{}'",parameter.name),origin.clone(),span);
                }else{
                    loader.diagnostics.push(Diagnostic::error("HUE-R009",format!("implementation parameter '{}' has no concrete type",parameter.name),span));
                }
            }
        }
        for predicate in &item.where_predicates{
            let subject=self.declaration_type(loader,module,module,predicate.subject.clone(),&bindings,&bounds);
            self.register_bound_check(loader,module,module,&subject,&predicate.bound,&bindings,&bounds,"implementation where predicate".into(),origin.clone(),span);
        }
    }

    fn fill_impl_defaults(&self,loader:&mut Loader<'_>,module:usize,item:&ImplDecl,args:&mut Bindings,span:Span)->bool {
        let mut bindings=args.clone();
        bindings.insert("Self".into(),item.target.clone());
        let mut remaining=item.generic_parameters.iter().filter(|param|!args.contains_key(&param.name)).collect::<Vec<_>>();
        loop {
            let ready=remaining.iter().filter_map(|param|{
                let mut default=param.default.clone()?;
                let mut missing=false;
                traits::visit_type(&mut default,&mut |node|if let Node::Ty(t)=node{
                    if let T::Named(path)=&t.kind && let [name]=path.as_slice() &&
                        item.generic_parameters.iter().any(|other|other.name==*name)&&!bindings.contains_key(name){missing=true;}
                });
                (!missing).then_some((param.name.clone(),default))
            }).collect::<Vec<_>>();
            if ready.is_empty(){break;}
            for (name,default) in ready {
                let actual=rebind_parameters(&mut loader.project,module,module,default,&bindings);
                if key(&loader.project,module,&actual).is_none(){
                    loader.diagnostics.push(Diagnostic::error("HUE-R009",format!("implementation parameter '{name}' default needs a supported concrete type"),span));return false;
                }
                bindings.insert(name.clone(),actual.clone());args.insert(name.clone(),actual);
                remaining.retain(|param|param.name!=name);
            }
        }
        if !remaining.is_empty(){
            loader.diagnostics.push(Diagnostic::error("HUE-R009","cyclic or unresolved implementation parameter default",span));return false;
        }
        true
    }

    fn materialize_application(
        &mut self,
        loader: &mut Loader<'_>,
        source: usize,
        id: usize,
        ty: Type,
        inputs: Vec<Type>,
        span: Span,
        forced:Option<Origin>,
    ) -> Vec<Type> {
        let mut ty = rebind(&mut loader.project, source, source, ty);
        let error = Type {
            kind: T::Error,
            span,
        };
        let name = loader.project.traits[id].declaration.name.clone();
        let names=loader.project.traits[id].declaration.associated_names().cloned().collect::<Vec<_>>();
        let errors=|| vec![error.clone();names.len()];
        let input_names=loader.project.traits[id].declaration.input_generics().to_vec();
        let inputs=inputs.into_iter().map(|ty|rebind(&mut loader.project,source,source,ty)).collect::<Vec<_>>();
        if inputs.len()!=input_names.len() {
            loader.diagnostics.push(Diagnostic::error("HUE-R009",format!("trait {name} needs {} caller input arguments; constrain the receiver with its trait application",input_names.len()),span));
            return errors();
        }
        let Some(input_keys)=inputs.iter().map(|ty|key(&loader.project,source,ty)).collect::<Option<Vec<_>>>() else {
            loader.diagnostics.push(Diagnostic::error("HUE-R009","associated witness needs concrete caller input types",span));
            return errors();
        };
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
        let application = (id, input_keys.clone(), receiver.clone());
        let witness=match forced.map(Ok).unwrap_or_else(||self.selected_pattern(loader,source,&application,&ty,&inputs)) {
            Ok(witness)=>Some(witness),
            Err(0)=>None,
            Err(_)=>{
                loader.diagnostics.push(Diagnostic::error("HUE-R009",format!("ambiguous or overlapping implementations of {name} for {receiver}; select one with use impl"),span));
                return errors();
            }
        };
        if let Some(witness)=witness {
            let k=(application.clone(),witness);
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
        }
        let mut matches = self
            .patterns
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|item|Some(origin(item))==witness)
            .filter_map(|item| Self::match_application(loader,source,item,&ty,&inputs).map(|args|(item,args)));
        let Some((item, mut args)) = matches.next() else {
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
        let k=(application,origin(item));
        let (module, decl_span, visibility, mut item) = item.clone();
        let capacity = item.pattern_params().1.map(str::to_owned);
        let def = item.associated.take();
        item.plain_generics.clear();
        item.plain_capacity=None;
        let path=traits::trait_reference(&item.trait_ty).expect("validated trait application").0.to_vec();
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
        if !self.fill_impl_defaults(loader,module,&item,&mut args,span){
            self.pending.remove(&k);self.outputs.insert(k,(module,errors()));return errors();
        }
        let applied_inputs=inputs.into_iter().map(|ty|rebind(&mut loader.project,source,module,ty)).collect::<Vec<_>>();
        // A declaration input name is usable in outputs unless an explicit
        // implementation parameter already binds that spelling.
        for (name,ty) in input_names.iter().cloned().zip(applied_inputs.iter().cloned()) {
            args.entry(name).or_insert(ty);
        }
        let mut values=def.into_iter().flat_map(|d|d.into_values()).collect::<BTreeMap<_,_>>();
        let mut slots=Vec::with_capacity(names.len());
        let mut defaults=BTreeSet::new();let mut inferred=BTreeSet::new();
        for (index,member) in names.iter().enumerate() {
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
                Some(value)
            }
            AssociatedValue::Default=>{defaults.insert(index);None}
            AssociatedValue::Infer=>{inferred.insert(index);None}
            AssociatedValue::CLayout(mut fields) => {
                for f in &mut fields {
                    substitute(&mut f.ty, Some(&f.name), member);
                }
                let index = loader.project.records.len();
                let mut signature = if input_keys.is_empty() {
                    if names.len()==1 {format!("{}:{receiver}", loader.project.qualified_trait(id))} else {format!("{}:{receiver}:{member}",loader.project.qualified_trait(id))}
                } else {format!("{}:{input_keys:?}:{receiver}:{member}",loader.project.qualified_trait(id))};
                if !visibility.is_private(){signature.push_str(&format!(":provider:{}",loader.project.qualified_module(module)));}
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
                Some(Type {
                    kind: T::Named(vec![bind_record(&mut loader.project, module, index)]),
                    span: decl_span,
                })
            }
        };
            slots.push(output);
        }
        if !defaults.is_empty()||!inferred.is_empty(){
            self.finish_outputs(loader,id,module,&item,&applied_inputs,&args,&names,&mut slots,&defaults,&inferred,span);
        }
        let outputs=slots.into_iter().map(|slot|slot.unwrap_or_else(||error.clone())).collect::<Vec<_>>();
        if loader.diagnostics.len() != initial_errors {
            self.pending.remove(&k);
            self.outputs.insert(k, (module, errors()));
            return errors();
        }
        self.outputs.insert(k.clone(), (module, outputs.clone()));
        self.register_parameter_checks(loader,id,module,&item,&applied_inputs,&names,&outputs,span);
        if !names.is_empty(){
            let mut full=applied_inputs;
            full.extend(outputs.iter().cloned());
            item.trait_ty.kind = T::Generic(path, full);
        }
        args.extend(names.iter().cloned().zip(outputs.iter().cloned()));
        self.register_impl_checks(loader,module,&item,&args,span);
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
