//! Native lowering of a verified straight-line byte-fill loop. The only
//! repeating operation is an append of the same byte; reserve/commit once,
//! fill a contiguous prefix, and publish length and final cursor together.
use crate::{ir::{Expr, ExprKind as E, Function, InstrKind as I, Terminator as T, Type}, syntax::{AssignOp,BinOp}};
pub(super) struct Fill<'a> {
    pub(super) cursor: &'a Expr, pub(super) bound: &'a Expr,
    pub(super) array: &'a Expr, pub(super) value: &'a Expr,
    pub(super) exit: usize,
    pub(super) uniform_byte: bool,
    pub(super) binder: Option<usize>,
}
pub(super) fn recognize(function:&Function,head:usize)->Option<Fill<'_>> {
    let header=&function.blocks[head];
    let T::Branch{condition,yes:body,no:exit}=&header.end else{return None};
    let E::Binary(BinOp::Lt,cursor,bound)=&condition.kind else{return None};
    let E::Local(counter)=cursor.kind else{return None};
    if cursor.ty!=Type::USIZE||bound.ty!=Type::USIZE||!function.locals.get(counter)?.mutable{return None;}
    let binder=match header.instructions.as_slice(){
        []=>None,
        [instruction]=>match &instruction.kind {
            I::Live(id,Some(value)) if matches!(value.kind,E::Local(local) if local==counter)
                && value.ty==Type::USIZE && !function.locals.get(*id)?.mutable=>Some(*id),
            _=>return None,
        },
        _=>return None,
    };
    if !matches!(bound.kind,E::Int(_)) && !matches!(bound.kind,E::Local(id) if id!=counter && !function.locals.get(id)?.mutable){return None;}
    if *body==0||*body==head||*body==*exit{return None;}
    let body_block=&function.blocks[*body];
    let T::Goto(step)=body_block.end else{return None};
    if step==0||step==head||step==*body||step==*exit{return None;}
    let [append]=body_block.instructions.as_slice() else{return None};
    let I::Eval(Expr{kind:E::DataPush{array,item,fallible:false},..})=&append.kind else{return None};
    if !matches!(array.kind,E::Local(_))||!super::virtual_stack_type(&array.ty)
        || !matches!(&array.ty,Type::DataArray(element,_) if matches!(element.as_ref(),Type::Int(_)))
        || !crate::ir::scalar_append_expr(item,&|id|id==counter||function.locals.get(id).is_some_and(|l|!l.mutable)){return None;}
    let uniform_byte=matches!(item.kind,E::Int(_))
        && matches!(item.ty,Type::Int(int) if int.bits==8);
    let step_block=&function.blocks[step];
    let [increment]=step_block.instructions.as_slice() else{return None};
    if step_block.end!=T::Goto(head)||!matches!(&increment.kind,I::Store{place,value,op:AssignOp::Add}
        if matches!(place.kind,E::Local(id) if id==counter)&&matches!(value.kind,E::Int(1))){return None;}
    let mut body_predecessors=0;
    let mut step_predecessors=0;
    for block in &function.blocks {
        for dest in match block.end {T::Goto(n)=>[Some(n),None],T::Branch{yes,no,..}=>[Some(yes),Some(no)],_=>[None,None]}.into_iter().flatten(){
            if dest==*body {body_predecessors+=1;}
            if dest==step {step_predecessors+=1;}
        }
    }
    if body_predecessors!=1||step_predecessors!=1{return None;}
    Some(Fill{cursor,bound,array,value:item,exit:*exit,uniform_byte,binder})
}
