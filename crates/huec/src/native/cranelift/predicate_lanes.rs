//! Automatic packed reduction for the exact verified read-only numeric
//! predicate-count iterator. Never changes the source CFG proof or widens loads.
use super::{Function, FunctionBuilder, InstBuilder, IntCC, MemFlagsData, Program, Type, types};
use crate::ir::{Expr, ExprKind as E, InstrKind as I, Int, Terminator as T};
use crate::syntax::{AssignOp, BinOp};

pub(super) struct Plan { cc: IntCC }

fn local(e: &Expr, id: usize) -> bool { matches!(e.kind, E::Local(found) if found == id) }
fn integer(e: &Expr, n: u128) -> bool { matches!(e.kind,E::Int(value) if value==n) }
fn inc(i: &crate::ir::Instr, id: usize) -> bool {
    matches!(&i.kind,I::Store{place,value,op:AssignOp::Add} if local(place,id)&&integer(value,1))
}

pub(super) fn eligible(program: &Program<'_>, f: &Function) -> Option<Plan> {
    if program.instrument_trust || program.origin(f.id)!=f.id
        || !program.check.summaries.get(f.id).is_some_and(|s|s.independently_verified())
        || f.signature.foreign.is_some() || f.signature.ffi.is_some()
        || f.signature.type_params!=0 || !f.callees.is_empty() || f.signature.ret!=Type::USIZE {
        return None;
    }
    let [view,threshold]=f.signature.params.as_slice() else {return None;};
    let Type::Ptr{mutable:false,inner}=&view.ty else{return None;};
    let Type::Slice(element)=inner.as_ref() else{return None;};
    let Type::Int(Int{signed,bits:64})=element.as_ref() else{return None;};
    if threshold.ty!=**element || f.blocks.len()!=8 {return None;}
    let entry=&f.blocks[0];
    let [init_n,init_i]=entry.instructions.as_slice() else{return None;};
    let I::Live(n,Some(nv))=&init_n.kind else{return None;};
    let I::Live(i,Some(iv))=&init_i.kind else{return None;};
    if n==i || nv.ty!=Type::USIZE || iv.ty!=Type::USIZE || !integer(nv,0)||!integer(iv,0) {return None;}
    let T::Goto(head)=entry.end else{return None;};
    let header=f.blocks.get(head)?;
    if !header.instructions.is_empty(){return None;}
    let T::Branch{condition,yes:body,no:done}=&header.end else{return None;};
    if !matches!(&condition.kind,E::Binary(BinOp::Lt,left,right)
        if local(left,*i) && matches!(&right.kind,E::Len(base) if local(base,0))) {return None;}
    let body_block=f.blocks.get(*body)?;
    let [read]=body_block.instructions.as_slice() else{return None;};
    let I::Live(value,Some(load))=&read.kind else{return None;};
    if load.ty!=**element || !matches!(&load.kind,E::Index(base,index) if local(base,0)&&local(index,*i)) {return None;}
    let T::Branch{condition:predicate,yes:picked,no:skipped}=&body_block.end else{return None;};
    let E::Binary(op,left,right)=&predicate.kind else{return None;};
    if !local(left,*value)||!local(right,1)||predicate.ty!=Type::Bool {return None;}
    let cc=match (op,signed){
        (BinOp::Ge,false)=>IntCC::UnsignedGreaterThanOrEqual,
        (BinOp::Gt,false)=>IntCC::UnsignedGreaterThan,
        (BinOp::Le,false)=>IntCC::UnsignedLessThanOrEqual,
        (BinOp::Lt,false)=>IntCC::UnsignedLessThan,
        (BinOp::Ge,true)=>IntCC::SignedGreaterThanOrEqual,
        (BinOp::Gt,true)=>IntCC::SignedGreaterThan,
        (BinOp::Le,true)=>IntCC::SignedLessThanOrEqual,
        (BinOp::Lt,true)=>IntCC::SignedLessThan,
        (BinOp::Eq,_)=>IntCC::Equal,
        (BinOp::Ne,_)=>IntCC::NotEqual,
        _=>return None,
    };
    let pick=f.blocks.get(*picked)?;
    let [add]=pick.instructions.as_slice() else{return None;};
    if !inc(add,*n){return None;}
    let T::Goto(join)=pick.end else{return None;};
    let skip=f.blocks.get(*skipped)?;
    if !skip.instructions.is_empty()||skip.end!=T::Goto(join){return None;}
    let join_block=f.blocks.get(join)?;
    match join_block.instructions.as_slice() {
        [] => {} // release optimizer removed ordinary End
        [end] if matches!(end.kind,I::End(id) if id==*value) => {}
        _ => return None,
    }

    let T::Goto(step)=join_block.end else{return None;};
    let step_block=f.blocks.get(step)?;
    let [advance]=step_block.instructions.as_slice() else{return None;};
    if !inc(advance,*i)||step_block.end!=T::Goto(head){return None;}
    let blocks=[0,head,*body,*done,*picked,*skipped,join,step];
    if blocks.iter().enumerate().any(|(j,b)|blocks[..j].contains(b)){return None;}
    let done=f.blocks.get(*done)?;
    let T::Return(ret)=&done.end else{return None;};
    // Exit may only end ordinary scalar/shared locals and materialize the
    // exact accumulator. No callbacks, writes, destructor or other result.
    let mut output=*n;
    let mut copied=false;
    for instruction in &done.instructions {
        match &instruction.kind {
            I::End(id) if [0,1,*i,*n,*value].contains(id) => {}
            I::Live(id,Some(v)) if !copied && local(v,*n) && v.ty==Type::USIZE => {
                copied=true;
                output=*id;
            }
            _=>return None,
        }
    }
    if !local(ret,output){return None;}
    Some(Plan{cc})
}

pub(super) fn lower(builder:&mut FunctionBuilder<'_>,plan:Plan,native_sse42:bool){
    let entry=builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);
    let [base,len,threshold]=<[_;3]>::try_from(builder.block_params(entry)).expect("checked slice count ABI");
    let zero=builder.ins().iconst(types::I64,0);
    let packed_zero=builder.ins().splat(types::I64X2,zero);
    let threshold_vector=builder.ins().splat(types::I64X2,threshold);
    // On baseline SSE2 a packed unsigned qword compare has a long
    // legalization sequence. Extract the subtraction borrow bit directly:
    // borrow(a-b) = ((~a & b) | ((~a | b) & (a-b))) >> 63.
    // For signed ordering bias both sign bits. For non-strict comparisons
    // accumulate failing lanes and subtract once from the bulk length.
    let signed=matches!(plan.cc,IntCC::SignedGreaterThanOrEqual|IntCC::SignedGreaterThan|IntCC::SignedLessThanOrEqual|IntCC::SignedLessThan);
    let borrow_compare=!native_sse42 && !matches!(plan.cc,IntCC::Equal|IntCC::NotEqual);
    let reverse=matches!(plan.cc,IntCC::UnsignedGreaterThan|IntCC::UnsignedLessThanOrEqual|IntCC::SignedGreaterThan|IntCC::SignedLessThanOrEqual);
    let inverse=matches!(plan.cc,IntCC::UnsignedGreaterThanOrEqual|IntCC::UnsignedLessThanOrEqual|IntCC::SignedGreaterThanOrEqual|IntCC::SignedLessThanOrEqual);
    let sign_mask=if borrow_compare && signed {
        let sign=builder.ins().iconst(types::I64,i64::MIN);
        Some(builder.ins().splat(types::I64X2,sign))
    } else {None};
    let biased_threshold=if let Some(mask)=sign_mask {builder.ins().bxor(threshold_vector,mask)}else{threshold_vector};
    let bulk_end=builder.ins().band_imm_s(len,-8);
    let bulk=builder.create_block();
    let body=builder.create_block();
    let done=builder.create_block();
    let cursor=builder.append_block_param(bulk,types::I64);
    let sums:Vec<_>=(0..4).map(|_|builder.append_block_param(bulk,types::I64X2)).collect();
    builder.ins().jump(bulk,&[zero.into(),packed_zero.into(),packed_zero.into(),packed_zero.into(),packed_zero.into()]);
    builder.switch_to_block(bulk);
    let active=builder.ins().icmp(IntCC::UnsignedLessThan,cursor,bulk_end);
    builder.ins().brif(active,body,&[],done,&[]);
    builder.switch_to_block(body);
    builder.seal_block(body);
    let byte_index=builder.ins().ishl_imm_u(cursor,3);
    let address=builder.ins().iadd(base,byte_index);
    let mut next=Vec::with_capacity(5);
    let advanced=builder.ins().iadd_imm_s(cursor,8);
    next.push(advanced.into());
    for (group,sum) in sums.iter().enumerate(){
        let data=builder.ins().load(types::I64X2,MemFlagsData::new(),address,(group*16) as i32);
        let count=if borrow_compare {
            let data=if let Some(mask)=sign_mask {builder.ins().bxor(data,mask)}else{data};
            let (a,b)=if reverse {(biased_threshold,data)}else{(data,biased_threshold)};
            let diff=builder.ins().isub(a,b);
            let na=builder.ins().bnot(a);
            let first=builder.ins().band(na,b);
            let carry=builder.ins().bor(na,b);
            let second=builder.ins().band(carry,diff);
            let bits=builder.ins().bor(first,second);
            let borrow=builder.ins().ushr_imm_u(bits,63);
            builder.ins().iadd(*sum,borrow)
        } else {
            let passing=builder.ins().icmp(plan.cc,data,threshold_vector);
            builder.ins().isub(*sum,passing)
        };
        next.push(count.into());
    }
    builder.ins().jump(bulk,&next);
    builder.seal_block(bulk);
    builder.switch_to_block(done);
    builder.seal_block(done);
    let pair_a=builder.ins().iadd(sums[0],sums[1]);
    let pair_b=builder.ins().iadd(sums[2],sums[3]);
    let both=builder.ins().iadd(pair_a,pair_b);
    let lo=builder.ins().extractlane(both,0);
    let hi=builder.ins().extractlane(both,1);
    let total=builder.ins().iadd(lo,hi);
    let total=if borrow_compare && inverse {builder.ins().isub(bulk_end,total)}else{total};
    // Scalar remainder is at most seven elements; no out-of-range vector loads.
    let tail=builder.create_block();
    let tail_body=builder.create_block();
    let exit=builder.create_block();
    let i=builder.append_block_param(tail,types::I64);
    let n=builder.append_block_param(tail,types::I64);
    builder.ins().jump(tail,&[cursor.into(),total.into()]);
    builder.switch_to_block(tail);
    let more=builder.ins().icmp(IntCC::UnsignedLessThan,i,len);
    builder.ins().brif(more,tail_body,&[],exit,&[]);
    builder.switch_to_block(tail_body);
    builder.seal_block(tail_body);
    let byte_index=builder.ins().ishl_imm_u(i,3);
    let addr=builder.ins().iadd(base,byte_index);
    let value=builder.ins().load(types::I64,MemFlagsData::new(),addr,0);
    let hit=builder.ins().icmp(plan.cc,value,threshold);
    let hit=builder.ins().uextend(types::I64,hit);
    let next_n=builder.ins().iadd(n,hit);
    let next_i=builder.ins().iadd_imm_s(i,1);
    builder.ins().jump(tail,&[next_i.into(),next_n.into()]);
    builder.seal_block(tail);
    builder.switch_to_block(exit);
    builder.seal_block(exit);
    builder.ins().return_(&[n]);
}
