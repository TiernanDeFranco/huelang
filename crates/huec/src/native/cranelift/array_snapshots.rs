//! Replace an initialized by-value fixed-array snapshot by the
//! scalar elements actually used. All selected elements are read at the
//! original binding, even when the source is mutated later. Direct local
//! element writes remain scalar writes. Dynamic indices, address-taking,
//! entire-array uses and effectful source expressions reject.
use super::{E,Expr,Function,I,Terminator,Type};
use crate::ir::{self,Instr,Local};
use std::collections::{BTreeMap,BTreeSet};
#[derive(Default)]
struct Use{defs:u32,indices:BTreeSet<usize>,invalid:bool}
fn candidate(ty:&Type)->Option<usize>{
    let Type::Inline(inner,n)=ty else{return None};
    (ty.is_copy()&&*n>=8&&matches!(inner.as_ref(),Type::Int(_)|Type::Bool|Type::Char|Type::CFloat(32|64))).then_some(*n)
}
fn stable_place(e:&Expr)->bool{
    match &e.kind{
        E::Local(_)=>true,
        E::Deref(p)=>matches!(p.kind,E::Local(_))&&matches!(p.ty,Type::Ptr{..}),
        E::Field(b,_)=>stable_place(b),
        E::Index(b,at)=>stable_place(b)&&matches!(at.kind,E::Local(_)|E::Int(_)),
        _=>false,
    }
}
fn index(at:&Expr)->Option<usize>{if let E::Int(i)=at.kind{usize::try_from(i).ok()}else{None}}
fn inspect(e:&Expr,eligible:&[Option<usize>],uses:&mut[Use],allowed:bool){
    if let E::Index(base,at)=&e.kind && let E::Local(id)=base.kind && let Some(n)=eligible[id]{
        if allowed&&let Some(index)=index(at)&&index<n{
            uses[id].indices.insert(index);
            if uses[id].indices.len()>16{uses[id].invalid=true;}
        }else{uses[id].invalid=true;}
        // A rejected dynamic index can still read another eligible snapshot.
        // Account for that nested use before removing any candidate storage.
        inspect(at,eligible,uses,allowed);
        return;
    }
    if let E::Local(id)=e.kind&&eligible[id].is_some(){uses[id].invalid=true;return;}
    let allowed=allowed&&!matches!(e.kind,E::Borrow{..});
    let _=ir::runtime_children(e,|c|{inspect(c,eligible,uses,allowed);Ok::<(),()>(())});
}
fn rewrite_expr(e:&mut Expr,map:&[BTreeMap<usize,usize>]){
    if let E::Index(base,at)=&e.kind&&let E::Local(id)=base.kind&&let Some(i)=index(at)&&let Some(new)=map.get(id).and_then(|m|m.get(&i)){
        e.kind=E::Local(*new);return;
    }
    let _=ir::runtime_children_mut(e,|c|{rewrite_expr(c,map);Ok::<(),()>(())});
}
pub(super) fn rewrite(function:&Function)->Option<Function>{
    let eligible=function.locals.iter().enumerate().map(|(i,l)|{
        if i<function.signature.params.len(){None}else{candidate(&l.ty)}
    }).collect::<Vec<_>>();
    if !eligible.iter().any(Option::is_some){return None;}
    let mut uses=(0..eligible.len()).map(|_|Use::default()).collect::<Vec<_>>();
    for block in &function.blocks{
        for instr in &block.instructions{
            match &instr.kind{
                I::Live(id,init)=>{
                    if eligible[*id].is_some(){
                        uses[*id].defs+=1;
                        if !init.as_ref().is_some_and(|e|stable_place(e)&&!matches!(e.kind,E::Local(_))){uses[*id].invalid=true;}
                    }
                    if let Some(e)=init{inspect(e,&eligible,&mut uses,true);}
                }
                I::Store{place,value,..}=>{
                    // An exact element assignment updates only the selected local,
                    // not the original array or another alias. A whole-array store
                    // or a nested/dynamic destination remains conservatively invalid.
                    let direct=matches!(&place.kind,E::Index(base,_) if matches!(base.kind,E::Local(id) if eligible[id].is_some()&&function.locals[id].mutable));
                    inspect(place,&eligible,&mut uses,direct);inspect(value,&eligible,&mut uses,true);
                }
                I::Eval(e)|I::Assert(e)|I::AssertProof(e)|I::Trust(e,_)=>inspect(e,&eligible,&mut uses,true),
                I::Destroy(e)=>inspect(e,&eligible,&mut uses,false),
                I::UncheckedRead(id,e,_)=>{uses[*id].invalid=true;inspect(e,&eligible,&mut uses,false);}
                I::ApplyContract{arguments,guarantees,..}=>for e in arguments.iter().chain(guarantees){inspect(e,&eligible,&mut uses,false);},
                _=>{}
            }
        }
        if let Terminator::Branch{condition:e,..}|Terminator::Return(e)=&block.end{inspect(e,&eligible,&mut uses,true);}
    }
    let selected=uses.iter().enumerate().filter_map(|(id,u)|{
        let n=eligible[id]?;
        (u.defs==1&&!u.invalid&&!u.indices.is_empty()&&u.indices.len()<=n/2).then_some(id)
    }).collect::<Vec<_>>();
    if selected.is_empty(){return None;}
    let mut result=function.clone();let mut map=vec![BTreeMap::new();eligible.len()];
    for id in selected{
        let Type::Inline(inner,_)=&function.locals[id].ty else{unreachable!()};
        for &at in &uses[id].indices{
            map[id].insert(at,result.locals.len());
            result.locals.push(Local{name:format!("{}${at}",function.locals[id].name),ty:inner.as_ref().clone(),mutable:function.locals[id].mutable,span:function.locals[id].span});
        }
        result.locals[id].ty=Type::Unit;
    }
    for block in &mut result.blocks{
        let mut rewritten=Vec::with_capacity(block.instructions.len());
        for mut instr in std::mem::take(&mut block.instructions){
            match &mut instr.kind{
                I::Live(id,Some(value)) if !map[*id].is_empty()=>{
                    rewrite_expr(value,&map);
                    for (&at,&new) in &map[*id]{
                        let at=Expr{kind:E::Int(at as u128),ty:Type::USIZE,span:value.span};
                        let projection=Expr{kind:E::Index(Box::new(value.clone()),Box::new(at)),ty:result.locals[new].ty.clone(),span:value.span};
                        rewritten.push(Instr{kind:I::Live(new,Some(projection)),span:instr.span});
                    }
                    continue;
                }
                I::End(id) if !map[*id].is_empty()=>continue,
                I::Live(_,Some(value))|I::Eval(value)|I::Destroy(value)|I::Assert(value)|I::AssertProof(value)|I::Trust(value,_)|I::UncheckedRead(_,value,_)=>rewrite_expr(value,&map),
                I::Store{place,value,..}=>{rewrite_expr(place,&map);rewrite_expr(value,&map);}
                I::ApplyContract{arguments,guarantees,..}=>for e in arguments.iter_mut().chain(guarantees){rewrite_expr(e,&map);},
                _=>{}
            }
            rewritten.push(instr);
        }
        block.instructions=rewritten;
        if let Terminator::Branch{condition:e,..}|Terminator::Return(e)=&mut block.end{rewrite_expr(e,&map);}
    }
    Some(result)
}
