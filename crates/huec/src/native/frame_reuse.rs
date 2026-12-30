//! Conservative interference coloring for independently verified frame storage.
//! Only equal-layout, non-address-exposed local Copy scratch regions qualify.
//! Lexical Live/End transfer and union at CFG joins provide a may-live proof;
//! the verifier's storage rules, not a guessed last-use position, govern lifetime.
use crate::ir::{Expr,ExprKind as E,Function,InstrKind as I,Terminator,Type,runtime_children,runtime_children_mut};
use std::collections::{BTreeMap,BTreeSet,VecDeque};

fn block_locals(expr:&Expr,eligible:&BTreeSet<usize>,blocked:&mut BTreeSet<usize>){
    if let E::Local(id)=expr.kind && eligible.contains(&id){blocked.insert(id);}
    let _:Result<(),()>=runtime_children(expr,|child|{block_locals(child,eligible,blocked);Ok(())});
}
fn scan(expr:&Expr,direct:bool,eligible:&BTreeSet<usize>,blocked:&mut BTreeSet<usize>){
    match &expr.kind {
        E::Local(id)=>{if !direct&&eligible.contains(id){blocked.insert(*id);}}
        E::Field(base,_)=>scan(base,true,eligible,blocked),
        E::Index(base,index)=>{scan(base,true,eligible,blocked);scan(index,false,eligible,blocked);}
        E::DataTruncate(array,len)|E::DataRemove(array,len)=>{scan(array,true,eligible,blocked);scan(len,false,eligible,blocked);}
        E::DataPush{array,item,..}=>{scan(array,true,eligible,blocked);scan(item,false,eligible,blocked);}
        E::Len(value)|E::DataCapacity(value)|E::DataPop(value)|E::DataClear(value)=>scan(value,true,eligible,blocked),
        // A local whose address can be observed, including subprojections,
        // is not colored. Preserve conservative distinct native storage.
        E::Borrow{..}|E::Subslice{..}|E::Slice(_)|E::RawToRef{..}|E::CopySlice(_)=>block_locals(expr,eligible,blocked),
        E::InlineC(_)=>blocked.extend(eligible),
        _=>{let _:Result<(),()>=runtime_children(expr,|child|{scan(child,false,eligible,blocked);Ok(())});}
    }
}
fn conflicts(live:&BTreeSet<usize>,edges:&mut BTreeMap<usize,BTreeSet<usize>>){
    for &a in live {edges.entry(a).or_default().extend(live.iter().copied().filter(|b|*b!=a));}
}
/// Map each reusable frame region to an earlier representative or itself.
/// Identity fallback bounds compile-time cost and rejects uncertain cases.
pub(super) fn colors(f:&Function,frames:&BTreeSet<usize>)->BTreeMap<usize,usize>{
    color(f,frames,crate::layout::activation_data_stack)
}
fn color(f:&Function,frames:&BTreeSet<usize>,layout:impl Fn(&Type)->Option<crate::layout::Layout>)->BTreeMap<usize,usize>{
    if frames.len()<2||frames.len()>128||f.blocks.is_empty()||f.blocks.len()>2048{return BTreeMap::new();}
    let mut blocked=BTreeSet::new();
    for block in &f.blocks{
        for ins in &block.instructions{
            match &ins.kind{
                I::Live(_,Some(e))|I::Eval(e)|I::Assert(e)|I::AssertProof(e)|I::Destroy(e)=>scan(e,false,frames,&mut blocked),
                I::ApplyContract{arguments,guarantees,..}=>for e in arguments.iter().chain(guarantees){scan(e,false,frames,&mut blocked);},
                I::Store{place,value,..}=>{scan(place,false,frames,&mut blocked);scan(value,false,frames,&mut blocked);}
                I::Trust(..)|I::UncheckedRead(..)=>return BTreeMap::new(),
                _=>{}
            }
        }
        match &block.end{Terminator::Branch{condition,..}|Terminator::Return(condition)=>scan(condition,false,frames,&mut blocked),_=>{}}
    }
    let eligible: BTreeSet<_>=frames.difference(&blocked).copied().collect();
    if eligible.len()<2{return BTreeMap::new();}
    let mut incoming=vec![None;f.blocks.len()];incoming[0]=Some(BTreeSet::new());
    let mut queue=VecDeque::from([0usize]);let mut queued=BTreeSet::from([0usize]);let mut edges=BTreeMap::new();let mut steps=0usize;
    while let Some(id)=queue.pop_front(){
        queued.remove(&id);steps+=1;if steps>8192{return BTreeMap::new();}
        let mut live=incoming[id].as_ref().expect("queued reachable block").clone();conflicts(&live,&mut edges);
        for ins in &f.blocks[id].instructions {
            match ins.kind{
                I::Live(local,_) if eligible.contains(&local)=>{live.insert(local);conflicts(&live,&mut edges);}
                I::End(local)=>{live.remove(&local);}
                _=>{}
            }
        }
        let successors:Vec<_>=match f.blocks[id].end{Terminator::Goto(next)=>vec![next],Terminator::Branch{yes,no,..}=>vec![yes,no],_=>vec![]};
        for next in successors {let mut merged=incoming[next].clone().unwrap_or_default();merged.extend(&live);if incoming[next].as_ref()!=Some(&merged){incoming[next]=Some(merged);if queued.insert(next){queue.push_back(next);}}}
    }
    let mut groups:Vec<((u64,u64),Vec<usize>)>=Vec::new();let mut colors=BTreeMap::new();
    for id in eligible{
        let Some(layout)=layout(&f.locals[id].ty) else{continue;};
        let shape=(layout.size,layout.align);
        if let Some((_,members))=groups.iter_mut().find(|(key,ids)|*key==shape && f.locals[ids[0]].ty==f.locals[id].ty && ids.iter().all(|other|!edges.get(&id).is_some_and(|e|e.contains(other)))) {
            colors.insert(id,members[0]);members.push(id);
        }else{groups.push((shape,vec![id]));}
    }
    colors
}

// Only initialized, self-contained ordinary arrays and records with a concrete
// fixed layout. References, enums, data stacks and prefix-initialized storage
// need separate lifetime/initialization reasoning; do not color them here.
fn plain(ty:&Type)->bool {
    match ty {
        Type::Bool|Type::Char|Type::Int(_)|Type::CFloat(32|64)=>true,
        Type::Inline(item,_)=>plain(item),
        Type::Record(r)=>!r.in_place()&&!r.is_enum_type()&&r.fields.iter().all(|f|plain(&f.ty)),
        _=>false
    }
}
fn remap_expr(e:&mut Expr,colors:&BTreeMap<usize,usize>){
    if let E::Local(id)=&mut e.kind{if let Some(rep)=colors.get(id){*id=*rep;}}
    let _:Result<(),()>=runtime_children_mut(e,|child|{remap_expr(child,colors);Ok(())});
}
/// Post-verification lowering only. Each reused typed slot is reinitialized
/// at its own Live edge; the lexical may-live proof prohibits overlap.
pub(super) fn ordinary(f:&Function)->Option<Function>{
    let mut candidates=f.locals.iter().enumerate().skip(f.signature.params.len()).filter_map(|(id,l)|{
        (matches!(l.ty,Type::Inline(..)|Type::Record(_))&&plain(&l.ty)&&l.ty.is_copy()&&
         crate::layout::value(&l.ty).is_some_and(|v|(32..=16384).contains(&v.size))).then_some(id)
    }).collect::<BTreeSet<_>>();
    if candidates.len()<2{return None;}
    let mut initialized=BTreeSet::new();
    for block in &f.blocks{for ins in &block.instructions{
        if let I::Live(id,init)=&ins.kind{
            if init.is_none(){candidates.remove(id);}
            else if !initialized.insert(*id){candidates.remove(id);}
        }
    }}
    candidates.retain(|id|initialized.contains(id));
    let colors=color(f,&candidates,crate::layout::value);
    if colors.is_empty(){return None;}
    let mut result=f.clone();
    for (&id,&rep) in &colors{
        result.locals[rep].mutable|=result.locals[id].mutable;
        result.locals[id].ty=Type::Unit;
    }
    for block in &mut result.blocks{
        for instr in &mut block.instructions{
            match &mut instr.kind{
                I::Live(id,init)=>{if let Some(rep)=colors.get(id){*id=*rep;}if let Some(e)=init{remap_expr(e,&colors);}},
                I::End(id)=>if let Some(rep)=colors.get(id){*id=*rep;},
                I::Store{place,value,..}=>{remap_expr(place,&colors);remap_expr(value,&colors);},
                I::Eval(e)|I::Assert(e)|I::AssertProof(e)|I::Destroy(e)=>remap_expr(e,&colors),
                I::ApplyContract{arguments,guarantees,..}=>for e in arguments.iter_mut().chain(guarantees){remap_expr(e,&colors);},
                _=>{}
            }
        }
        if let Terminator::Branch{condition:e,..}|Terminator::Return(e)=&mut block.end{remap_expr(e,&colors);}
    }
    Some(result)
}
