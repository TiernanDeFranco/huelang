//! Narrow authority for exact nominal F16 raw transport and sign-bit flip.
//! Not a general user-call inliner and not floating-point arithmetic.
use crate::{ir::{self,Expr,ExprKind as E,Function,InstrKind,Int,IntBitsOp,Signature,Terminator,Type},
    resolve::Project,syntax::AllocationEffect,verify::{self,HeapPolicy,Report}};
use std::sync::Arc;

const DENY:&str="F16 raw-bit GPU profile requires the exact independently verified std::num::F16 negation operator/helper; no other calls or F16 arithmetic are supported";
pub(super) struct Authority {
    pub ty:Type,
    pub neg:Option<usize>,
    pub signatures:Option<Vec<Signature>>,
    pub verified:Vec<bool>,
}

fn u16_ty(ty:&Type)->bool{matches!(ty,Type::Int(Int{signed:false,bits:16}))}

/// Refuse width-equivalent user records, noncanonical layouts and altered
/// representations. A nominal standard-module identity is required.
pub(super) fn nominal(project:&Project,ty:&Type)->bool{
    let Type::Record(r)=ty else{return false;};
    project.is_std_module(r.module)&&project.qualified_module(r.module)=="std::num"&&
        r.name=="std::num::F16"&&r.fields.len()==1&&r.fields[0].name=="raw"&&u16_ty(&r.fields[0].ty)&&
        r.invariants.is_empty()&&r.prefix.is_none()&&r.enum_payloads.is_none()&&r.enum_variant.is_none()&&!r.unit_enum&&!r.tuple&&
        r.type_args.is_empty()&&!r.scheduled_task&&
        r.c_layout.as_ref().is_some_and(|l|l.size==2&&l.align==2&&l.offsets==[0])
}

fn reference(ty:&Type,base:&Type)->bool{
    matches!(ty,Type::Ptr{mutable:false,inner} if inner.as_ref()==base)
}

// These are deliberately rigid, exact current-body structural recognizers.
// An equivalent altered body must be reviewed before changing this boundary.
fn single_return<'a>(f:&'a Function,arg:&Type,ret:&Type)->Option<&'a Expr>{
    let s=&f.signature;
    if s.type_params!=0||s.foreign.is_some()||s.ffi.is_some()||s.allocation!=AllocationEffect::Free||
        s.body_allocation!=AllocationEffect::Free||s.params.len()!=1||s.params[0].mutable||
        &s.params[0].ty!=arg||&s.ret!=ret||!s.requires.is_empty()||!s.ensures.is_empty()||
        s.inferred_requirement||s.permission_frame.is_some()||s.mutable_statics||
        f.trait_contract.is_some()||!f.address_taken.is_empty()||f.has_staging||f.iteration_bound.is_some()||
        f.locals.len()!=2||&f.locals[0].ty!=arg||&f.locals[1].ty!=ret||f.locals.iter().any(|l|l.mutable)
        ||f.blocks.len()!=1 {return None;}
    let b=&f.blocks[0];
    let [live,end]=b.instructions.as_slice() else{return None;};
    let InstrKind::Live(1,Some(value))=&live.kind else{return None;};
    if !matches!(end.kind,InstrKind::End(0))||&value.ty!=ret||
        !matches!(&b.end,Terminator::Return(v) if matches!(v.kind,E::Local(1))&&&v.ty==ret){return None;}
    Some(value)
}

fn helper_shape(f:&Function,ty:&Type)->bool{
    let ptr=Type::Ptr{mutable:false,inner:Box::new(ty.clone())};
    if !f.callees.is_empty()||f.effects!=(ir::Effects{may_read_pointee:true,..Default::default()}){return false;}
    let Some(v)=single_return(f,&ptr,ty) else{return false;};
    let E::Record(fields)=&v.kind else{return false;};
    let [(0,raw)]=fields.as_slice() else{return false;};
    let E::IntBits(IntBitsOp::Xor,left,right)=&raw.kind else{return false;};
    if !u16_ty(&raw.ty)||!u16_ty(&left.ty)||!u16_ty(&right.ty)||!matches!(right.kind,E::Int(32768)){return false;}
    let E::Field(base,0)=&left.kind else{return false;};
    let E::Deref(p)=&base.kind else{return false;};
    &base.ty==ty&&reference(&p.ty,ty)&&matches!(p.kind,E::Local(0))
}

fn operator_shape(f:&Function,ty:&Type,helper:usize)->bool{
    if f.callees!=[helper]||f.effects!=ir::Effects::default(){return false;}
    let Some(v)=single_return(f,ty,ty) else{return false;};
    let E::Call(id,args,AllocationEffect::Free,types)=&v.kind else{return false;};
    let [arg]=args.as_slice() else{return false;};
    let E::Borrow{mutable:false,raw:false,place}=&arg.kind else{return false;};
    *id==helper&&types.is_empty()&&reference(&arg.ty,ty)&&&place.ty==ty&&matches!(place.kind,E::Local(0))
}

fn standard_method(project:&Project,from:usize,name:&str)->Result<usize,String>{
    let id=if name=="neg"{
        // Receiver methods are not associated function paths. Resolve
        // through the exact nominal F16 inherent-method registry, not a
        // global search by spelling. There must be one canonical method.
        let mut ids=project.inherent_methods("std::num::F16",name);
        let id=ids.next().ok_or_else(||format!("{DENY}: standard receiver helper missing"))?;
        if ids.next().is_some(){return Err(format!("{DENY}: ambiguous standard receiver helper"));}
        id
    }else{
        let path=["std","num","F16",name].map(str::to_owned);
        project.lookup_function(from,&path).map_err(|msg|format!("{DENY}: standard {name} resolution failed ({msg})"))?
    };
    let entry=project.functions.get(id).ok_or(DENY)?;
    if !project.is_std_module(entry.module)||project.qualified_module(entry.module)!="std::num"||
        entry.function.name!=format!("impl(std::num::F16)::{name}")||entry.trait_contract.is_some()||entry.bound_instance.is_some(){
        return Err(format!("{DENY}: standard {name} identity did not match"));
    }
    Ok(id)
}

fn publish(s:&mut Signature,r:&Report){
    // Only real independently verified reports enter this authority. Same
    // call effect data used by ordinary session verification; no invented
    // result facts, preconditions, or postconditions.
    s.call_write_footprint=Some(Arc::new(r.write_footprint.clone()));
    s.call_permissions=Some(Arc::new(ir::CallPermissions{reads:r.read_footprint.clone(),deallocates:false}));
    s.static_effects=Some(Arc::new(r.static_effects.clone()));
}

impl Authority {
    pub(super) fn new(f:&Function,functions:&[Arc<Function>],signatures:&[Signature],project:&Project)->Result<Self,String>{
        let ty=f.signature.ret.clone();
        if !nominal(project,&ty){return Err("F16 raw-bit GPU profile requires exact nominal std::num::F16 repr(C) raw:u16, not a user lookalike".into());}
        if f.callees.is_empty(){return Ok(Self{ty,neg:None,signatures:None,verified:Vec::new()});}
        let from=project.functions.get(f.id).ok_or(DENY)?.module;
        let neg=standard_method(project,from,"__op_neg")?;
        if f.callees.iter().any(|id|*id!=neg){return Err(format!("{DENY}: non-negation call"));}
        let helper=standard_method(project,from,"neg")?;
        let op=functions.get(neg).filter(|f|f.id==neg).ok_or_else(||format!("{DENY}: operator body missing"))?;
        let leaf=functions.get(helper).filter(|f|f.id==helper).ok_or_else(||format!("{DENY}: helper body missing"))?;
        if !helper_shape(leaf,&ty){return Err(format!("{DENY}: helper body shape differs"));}
        if !operator_shape(op,&ty,helper){return Err(format!("{DENY}: operator body shape differs"));}
        let mut sig=signatures.to_vec();
        let mut verified=vec![false;signatures.len()];
        for (target,allowed) in [(leaf.as_ref(),None),(op.as_ref(),Some(helper))]{
            let report=verify::verify_in_project(target,&sig,false,&verified,HeapPolicy::Missing,true);
            if !super::hue_map_ir::clean_report(&report,allowed)||report.read_footprint.unknown||
                report.write_footprint.unknown||!report.write_footprint.is_empty(){
                return Err(format!("{DENY}: {}",report.diagnostics.first().map_or("effect proof unavailable",|d|d.message.as_str())));
            }
            // The helper has exactly one statically validated local read;
            // the wrapper has no externally writable or unknown effects.
            publish(&mut sig[target.id],&report);
            verified[target.id]=true;
        }
        Ok(Self{ty,neg:Some(neg),signatures:Some(sig),verified})
    }
}
