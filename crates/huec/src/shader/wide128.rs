//! Exact nominal C-ABI u128/i128 transported as two u64 GPU lanes.
//! No native 128-bit arithmetic, arbitrary records or method calls.
use crate::{ir::{Int,Type},resolve::Project};
pub(super) struct Wide {
    pub root:Type,
    pub unsigned:Type,
    pub signed:bool,
}
fn clean(p:&Project,r:&crate::ir::Record,name:&str)->bool {
    p.is_std_module(r.module)&&p.qualified_module(r.module)=="std::num"&&r.name==name&&
        r.invariants.is_empty()&&r.prefix.is_none()&&r.enum_payloads.is_none()&&r.enum_variant.is_none()&&!r.unit_enum&&!r.tuple&&
        r.type_args.is_empty()&&!r.scheduled_task
}
fn unsigned(p:&Project,t:&Type)->bool{
    let Type::Record(r)=t else{return false;};
    clean(p,r,"std::num::U128")&&r.fields.len()==2&&
        r.fields[0].name=="lo"&&r.fields[1].name=="hi"&&
        r.fields.iter().all(|f|f.ty==Type::Int(Int{signed:false,bits:64}))&&
        r.c_layout.as_ref().is_some_and(|l|l.size==16&&l.align==8&&l.offsets==[0,8])
}
impl Wide {
    pub(super) fn new(p:&Project,t:&Type)->Option<Self>{
        if unsigned(p,t){return Some(Self{root:t.clone(),unsigned:t.clone(),signed:false});}
        let Type::Record(r)=t else{return None;};
        if !clean(p,r,"std::num::I128")||r.fields.len()!=1||r.fields[0].name!="bits"||
          !unsigned(p,&r.fields[0].ty)||!r.c_layout.as_ref().is_some_and(|l|l.size==16&&l.align==8&&l.offsets==[0]){return None;}
        Some(Self{root:t.clone(),unsigned:r.fields[0].ty.clone(),signed:true})
    }
    pub(super) fn accepts(&self,t:&Type)->bool{t==&self.root||t==&self.unsigned}
}
