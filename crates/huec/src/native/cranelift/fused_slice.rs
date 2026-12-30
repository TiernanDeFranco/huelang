//! A verified, exact same-slice FMA pipeline can stream its original payload.
//! No unverified alias promise is introduced: we only recognize an identical
//! stable slice local, no effects in the splats, and four single-use Copy values.
use crate::ir::{self, Expr, ExprKind as E, Function, Instr, InstrKind as I, SimdOp, Terminator, Type};
use std::collections::{HashMap,HashSet};

pub(super) struct FmaSlice<'a>{
    pub base:&'a Expr,
    pub multiplier:&'a Expr,
    pub addend:&'a Expr,
    pub vector:&'a Type,
    pub locals:[usize;4],
}

fn local(expr:&Expr)->Option<usize>{
    if let E::Local(id)=expr.kind{Some(id)}else{None}
}
fn slice_local(expr:&Expr)->Option<(usize,bool)>{
    match &expr.kind{
        E::Slice(base)=>Some((local(base)?,!matches!(&base.ty,Type::Ptr{inner,..} if matches!(inner.as_ref(),Type::Slice(_))))),
        E::Local(id)=>Some((*id,false)),
        _=>None,
    }
}
fn live_simd(instruction:&Instr,op:SimdOp)->Option<(usize,&Expr,&[Expr])>{
    let I::Live(id,Some(expr))=&instruction.kind else{return None;};
    let E::Simd(actual,args)=&expr.kind else{return None;};
    (*actual==op).then_some((*id,expr,args.as_slice()))
}
fn candidate(window:&[Instr])->Option<FmaSlice<'_>>{
    let [load,mul,add,fma,store]=window else{return None;};
    let (x,loaded,[base])=live_simd(load,SimdOp::FromSlice)? else{return None;};
    let (m,mv,[multiplier])=live_simd(mul,SimdOp::Splat)? else{return None;};
    let (b,bv,[addend])=live_simd(add,SimdOp::Splat)? else{return None;};
    let (y,fused,[xx,mm,bb])=live_simd(fma,SimdOp::FloatMulAdd)? else{return None;};
    let I::Eval(Expr{kind:E::Simd(SimdOp::CopyToSlice,store),..})=&store.kind else{return None;};
    let [yy,dst]=store.as_slice() else{return None;};
    let Type::Simd(lane,_)=&loaded.ty else{return None;};
    if !matches!(lane.as_ref(),Type::CFloat(32|64)) ||
        mv.ty!=loaded.ty || bv.ty!=loaded.ty || fused.ty!=loaded.ty ||
        local(xx)!=Some(x)||local(mm)!=Some(m)||local(bb)!=Some(b)||local(yy)!=Some(y)||
        slice_local(base)?!=slice_local(dst)?||
        !matches!(multiplier.kind,E::Local(_)|E::Int(_))||
        !matches!(addend.kind,E::Local(_)|E::Int(_))||
        [x,m,b,y].into_iter().collect::<HashSet<_>>().len()!=4
    {return None;}
    Some(FmaSlice{base,multiplier,addend,vector:&loaded.ty,locals:[x,m,b,y]})
}

fn count_expr(expr:&Expr,counts:&mut [usize]){
    fn walk(expr:&Expr,counts:&mut [usize]){
        if let E::Local(id)=expr.kind{counts[id]=counts[id].saturating_add(1);}
        let _=ir::runtime_children(expr,|child|{walk(child,counts);Ok::<(),()>(())});
    }
    walk(expr,counts);
}

pub(super) fn plan(function:&Function)->HashMap<(usize,usize),FmaSlice<'_>>{
    let mut plans=HashMap::new();
    for (block_id,block) in function.blocks.iter().enumerate(){
        for (index,window) in block.instructions.windows(5).enumerate(){
            if let Some(c)=candidate(window){plans.insert((block_id,index),c);}
        }
    }
    if plans.is_empty(){return plans;}
    // Only the rare candidate functions incur whole-function use counting.
    let mut counts=vec![0usize;function.locals.len()];
    let mut defs=vec![0usize;function.locals.len()];
    for block in &function.blocks{
        for instr in &block.instructions{
            match &instr.kind{
                I::Live(id,value)=>{defs[*id]+=1;if let Some(v)=value{count_expr(v,&mut counts);}}
                I::Eval(value)|I::Destroy(value)|I::Assert(value)|I::AssertProof(value)|I::Trust(value,_)=>count_expr(value,&mut counts),
                I::UncheckedRead(id,value,_)=>{defs[*id]+=1;count_expr(value,&mut counts);}
                I::Store{place,value,..}=>{count_expr(place,&mut counts);count_expr(value,&mut counts);}
                I::ApplyContract{arguments,guarantees,..}=>{for value in arguments.iter().chain(guarantees){count_expr(value,&mut counts);}}
                _=>{}
            }
        }
        if let Terminator::Branch{condition:value,..}|Terminator::Return(value)=&block.end{
            count_expr(value,&mut counts);
        }
    }
    plans.retain(|_,c|c.locals.iter().all(|id|*id>=function.signature.params.len()&&counts[*id]==1&&defs[*id]==1&&!function.locals[*id].mutable&&!function.locals[*id].ty.needs_drop()));
    plans
}
