//! Verified ordinary Hue scalar IR to the existing GPU fixed-map ABI.
//! The only parsed shader text is the compiler-owned ABI shell. Typed GPU
//! preparation emits native shader code, never a generated CPU fallback.
#[cfg(test)]
use crate::Check;
use crate::{ir::{Expr, ExprKind, InstrKind, IntBitsOp, Terminator, Type, Int},
    syntax::{AllocationEffect, BinOp}};
use naga::{BinaryOperator as Op, Block, Expression as E, Handle, Literal, Range,
    ScalarKind, Span, Statement as S, UnaryOperator};
use super::{compute, f16_bits::Authority, wide128::Wide, text::Source};
fn checked_profile(module:&naga::Module,source:&Source,element:Element)->Result<naga::valid::ModuleInfo,super::ShaderError>{
    let caps=if element.native16(){naga::valid::Capabilities::SHADER_INT16}else if element.native64()||element.wide128(){naga::valid::Capabilities::SHADER_INT64}else{naga::valid::Capabilities::empty()};
    super::checked_profile(module,source,caps)
}
use std::path::PathBuf;

const MAX_NODES:usize=4096;
fn is_u32(ty:&Type)->bool {matches!(ty,Type::Int(Int{signed:false,bits:32}))}
fn is_i32(ty:&Type)->bool {matches!(ty,Type::Int(Int{signed:true,bits:32}))}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum Element {U32=1,I32=2,F32=3,U16=4,I16=5,U64=6,I64=7,U8=8,I8=9,F16Bits=10,U128=11,I128=12}
impl Element {
    fn of(ty:&Type)->Option<Self>{
        if is_u32(ty){Some(Self::U32)}
        else if is_i32(ty){Some(Self::I32)}
        else if *ty==Type::CFloat(32){Some(Self::F32)}
        else if matches!(ty,Type::Int(Int{signed:false,bits:16})){Some(Self::U16)}
        else if matches!(ty,Type::Int(Int{signed:true,bits:16})){Some(Self::I16)}
        else if matches!(ty,Type::Int(Int{signed:false,bits:64})){Some(Self::U64)}
        else if matches!(ty,Type::Int(Int{signed:true,bits:64})){Some(Self::I64)}
        else if matches!(ty,Type::Int(Int{signed:false,bits:8})){Some(Self::U8)}
        else if matches!(ty,Type::Int(Int{signed:true,bits:8})){Some(Self::I8)}
        else{None}
    }
    fn wgsl(self)->&'static str {match self{Self::U32=>"u32",Self::I32=>"i32",Self::F32=>"f32",Self::U16=>"u16",Self::I16=>"i16",Self::U64=>"u64",Self::I64=>"i64",Self::U8=>"u32",Self::I8=>"i32",Self::F16Bits=>"u16",Self::U128|Self::I128=>"vec2<u64>"}}
    fn native16(self)->bool{matches!(self,Self::U16|Self::I16|Self::F16Bits)}
    fn native64(self)->bool{matches!(self,Self::U64|Self::I64)}
    fn wide128(self)->bool{matches!(self,Self::U128|Self::I128)}
    fn packed8(self)->bool{matches!(self,Self::U8|Self::I8)}
    fn unsigned(self)->bool{matches!(self,Self::U16|Self::U32|Self::U64|Self::U8|Self::F16Bits)}
}

struct TypedKernel {
    module:naga::Module,
    source:Source,
    width:u32,
}
fn element_for(ty:&Type,authority:Option<&Authority>,wide:Option<&Wide>)->Option<Element>{
    if let Some(w)=wide{if ty==&w.root{return Some(if w.signed{Element::I128}else{Element::U128});}}
    if authority.is_some_and(|a|&a.ty==ty){Some(Element::F16Bits)}else{Element::of(ty)}
}
fn scalar(ty:&Type,authority:Option<&Authority>,wide:Option<&Wide>)->bool {
    if let Some(w)=wide{return w.accepts(ty)||*ty==Type::Bool||matches!(Element::of(ty),Some(Element::U32|Element::I32|Element::U64|Element::I64));}
    if let Some(a)=authority{
        // Narrow raw F16 profile, no arbitrary record/memory or
        // floating-point/extended-width intermediates.
        return ty==&a.ty||*ty==Type::Bool||is_u32(ty)||is_i32(ty);
    }
    Element::of(ty).is_some()||*ty==Type::Bool
}

struct Builder<'a> {
    function:&'a mut naga::Function,
    locals:Vec<Option<Handle<E>>>,
    remaining:usize,
    element:Element,
    authority:Option<&'a Authority>,
    wide:Option<&'a Wide>,
    wide_vector:Option<Handle<naga::Type>>,
}
impl Builder<'_> {
    fn spend(&mut self)->Result<(),String>{
        self.remaining=self.remaining.checked_sub(1).ok_or("GPU scalar kernel too large")?;
        Ok(())
    }
    fn expr(&mut self,out:&mut Block,value:&Expr,depth:usize)->Result<Handle<E>,String>{
        self.spend()?;
        if depth>64||!scalar(&value.ty,self.authority,self.wide){return Err("GPU scalar kernel only accepts supported scalar and boolean values".into());}
        if Element::of(&value.ty).is_some_and(Element::packed8)&&!self.element.packed8(){
            return Err("8-bit intermediates require an explicit packed8 resident GPU map".into());
        }
        if Element::of(&value.ty).is_some_and(Element::native16)&&!self.element.native16(){
            return Err("16-bit intermediates require a native16 GPU map".into());
        }
        if Element::of(&value.ty).is_some_and(Element::native64)&&!self.element.native64()&&!self.element.wide128(){
            return Err("64-bit intermediates require a native64 resident GPU map".into());
        }
        if value.ty==Type::CFloat(32)&&self.element!=Element::F32{
            return Err("Floating intermediates require an f32 GPU map".into());
        }
        match &value.kind {
            ExprKind::Call(id,args,AllocationEffect::Free,types) if self.authority.is_some_and(|a|a.neg==Some(*id)&&value.ty==a.ty)=>{
                let [arg]=args.as_slice() else{return Err("F16 raw negation requires one nominal value".into());};
                if !types.is_empty()||arg.ty!=value.ty{return Err("Invalid F16 raw negation call".into());}
                let raw=self.expr(out,arg,depth+1)?;
                let sign=self.function.expressions.append(E::Literal(Literal::U16(32768)),Span::UNDEFINED);
                Ok(self.emit(out,E::Binary{op:Op::ExclusiveOr,left:raw,right:sign}))
            }
            ExprKind::Field(base,field) if self.wide.is_some_and(|w|w.accepts(&base.ty))=>{
                let w=self.wide.unwrap();
                if w.signed&&base.ty==w.root&&*field==0&&value.ty==w.unsigned {
                    return self.expr(out,base,depth+1);
                }
                if base.ty!=w.unsigned||*field>=2||Element::of(&value.ty)!=Some(Element::U64){return Err("Invalid wide128 nominal limb field".into());}
                let base=self.expr(out,base,depth+1)?;
                Ok(self.emit(out,E::AccessIndex{base,index:*field as u32}))
            }
            ExprKind::Record(fields) if self.wide.is_some_and(|w|w.accepts(&value.ty))=>{
                let w=self.wide.unwrap();
                if w.signed&&value.ty==w.root {
                    let [(0,payload)]=fields.as_slice() else{return Err("Invalid nominal I128 bits record".into());};
                    if payload.ty!=w.unsigned{return Err("Invalid nominal I128 payload".into());}
                    return self.expr(out,payload,depth+1);
                }
                if value.ty!=w.unsigned||fields.len()!=2{return Err("Invalid nominal U128 record".into());}
                let mut limbs=[None;2];
                // Preserve authored evaluation order; all expressions remain pure.
                for (i,limb) in fields {
                    if *i>=2||limbs[*i].is_some()||Element::of(&limb.ty)!=Some(Element::U64){return Err("Invalid nominal U128 limb".into());}
                    limbs[*i]=Some(self.expr(out,limb,depth+1)?);
                }
                let [Some(lo),Some(hi)]=limbs else{return Err("Missing nominal U128 limb".into());};
                let ty=self.wide_vector.ok_or("Missing wide128 GPU vector type")?;
                Ok(self.emit(out,E::Compose{ty,components:vec![lo,hi]}))
            }
            ExprKind::Local(id)=>self.locals.get(*id).and_then(|x|*x)
                .ok_or_else(||"GPU scalar local is not initialized".into()),
            ExprKind::Int(n) if is_u32(&value.ty)=>Ok(self.function.expressions.append(
                E::Literal(Literal::U32(u32::try_from(*n).map_err(|_|"GPU literal outside u32")?)),Span::UNDEFINED)),
            ExprKind::Int(n) if is_i32(&value.ty)=>Ok(self.function.expressions.append(
                E::Literal(Literal::I32(i32::try_from(*n).map_err(|_|"GPU literal outside i32")?)),Span::UNDEFINED)),
            ExprKind::Int(n) if Element::of(&value.ty)==Some(Element::U16)=>Ok(self.function.expressions.append(
                E::Literal(Literal::U16(u16::try_from(*n).map_err(|_|"GPU literal outside u16")?)),Span::UNDEFINED)),
            ExprKind::Int(n) if Element::of(&value.ty)==Some(Element::I16)=>Ok(self.function.expressions.append(
                E::Literal(Literal::I16(i16::try_from(*n).map_err(|_|"GPU literal outside i16")?)),Span::UNDEFINED)),
            ExprKind::Int(n) if Element::of(&value.ty)==Some(Element::U64)=>Ok(self.function.expressions.append(
                E::Literal(Literal::U64(u64::try_from(*n).map_err(|_|"GPU literal outside u64")?)),Span::UNDEFINED)),
            ExprKind::Int(n) if Element::of(&value.ty)==Some(Element::I64)=>Ok(self.function.expressions.append(
                E::Literal(Literal::I64(i64::try_from(*n).map_err(|_|"GPU literal outside i64")?)),Span::UNDEFINED)),
            ExprKind::Int(n) if Element::of(&value.ty)==Some(Element::U8)=>Ok(self.function.expressions.append(
                E::Literal(Literal::U32(u32::from(u8::try_from(*n).map_err(|_|"GPU literal outside u8")?))),Span::UNDEFINED)),
            ExprKind::Int(n) if Element::of(&value.ty)==Some(Element::I8)=>Ok(self.function.expressions.append(
                E::Literal(Literal::I32(i32::from(i8::try_from(*n).map_err(|_|"GPU literal outside i8")?))),Span::UNDEFINED)),
            ExprKind::Int(n) if value.ty==Type::CFloat(32)=>{
                let bits=u32::try_from(*n).map_err(|_|"GPU invalid f32 literal")?;
                let f=f32::from_bits(bits);
                if !f.is_finite(){return Err("GPU nonfinite literal unsupported".into());}
                Ok(self.function.expressions.append(E::Literal(Literal::F32(f)),Span::UNDEFINED))
            }
            ExprKind::Bool(n) if value.ty==Type::Bool=>Ok(self.function.expressions.append(
                E::Literal(Literal::Bool(*n)),Span::UNDEFINED)),
            ExprKind::Neg(inner) if inner.ty==value.ty&&(is_i32(&value.ty)||matches!(Element::of(&value.ty),Some(Element::I16|Element::I64|Element::I8))||value.ty==Type::CFloat(32))=>{
                // Hue represents the signed minimum as the magnitude followed
                // by unary negation. Emit that valid constant directly instead
                // of manufacturing an out-of-range positive i32 literal.
                if is_i32(&value.ty)&&matches!(inner.kind,ExprKind::Int(2147483648)){
                    return Ok(self.function.expressions.append(E::Literal(Literal::I32(i32::MIN)),Span::UNDEFINED));
                }
                if Element::of(&value.ty)==Some(Element::I8)&&matches!(inner.kind,ExprKind::Int(128)){
                    return Ok(self.function.expressions.append(E::Literal(Literal::I32(-128)),Span::UNDEFINED));
                }
                if Element::of(&value.ty)==Some(Element::I16)&&matches!(inner.kind,ExprKind::Int(32768)){
                    return Ok(self.function.expressions.append(E::Literal(Literal::I16(i16::MIN)),Span::UNDEFINED));
                }
                if Element::of(&value.ty)==Some(Element::I64)&&matches!(inner.kind,ExprKind::Int(9223372036854775808)){
                    return Ok(self.function.expressions.append(E::Literal(Literal::I64(i64::MIN)),Span::UNDEFINED));
                }
                let expr=self.expr(out,inner,depth+1)?;
                Ok(self.emit(out,E::Unary{op:UnaryOperator::Negate,expr}))
            }
            ExprKind::Not(inner) if inner.ty==Type::Bool&&value.ty==Type::Bool=>{
                let expr=self.expr(out,inner,depth+1)?;
                Ok(self.emit(out,E::Unary{op:UnaryOperator::LogicalNot,expr}))
            }
            ExprKind::IntCast(inner) if (is_u32(&inner.ty)&&is_i32(&value.ty))||(is_i32(&inner.ty)&&is_u32(&value.ty))
                || (self.element.native16()&&matches!((&inner.ty,&value.ty),(Type::Int(Int{bits:16|32,..}),Type::Int(Int{bits:16|32,..}))))
                || ((self.element.native64()||self.element.wide128())&&matches!((&inner.ty,&value.ty),(Type::Int(Int{bits:32|64,..}),Type::Int(Int{bits:32|64,..}))))
                || (self.element.packed8()&&matches!((&inner.ty,&value.ty),(Type::Int(Int{bits:8|32,..}),Type::Int(Int{bits:8|32,..}))))=>{
                // The ordinary independent verifier proves representability
                // before this cast is ever lowered; no truncation or wrapping.
                let expr=self.expr(out,inner,depth+1)?;
                let Type::Int(int)=value.ty else {unreachable!()};
                let kind=if int.signed{ScalarKind::Sint}else{ScalarKind::Uint};
                let width=if self.element.packed8()&&int.bits==8{4}else{int.bits/8};
                if self.element.packed8()&&matches!(inner.ty,Type::Int(src) if src.signed==int.signed&&matches!(src.bits,8|32)) {
                    // Same widened representation. The ordinary Hue verifier
                    // has already established checked narrowing is lossless.
                    return Ok(expr);
                }
                Ok(self.emit(out,E::As{expr,kind,convert:Some(width)}))
            }
            ExprKind::Binary(op,left,right) if left.ty==right.ty&&Element::of(&left.ty).is_some()=>{
                // The ordinary whole-input proof is still required for checked
                // arithmetic, including arithmetic guarded by an earlier branch.
                // Never lower short-circuit operators to eager GPU expressions.
                let op=match op {
                    BinOp::Add if value.ty==left.ty=>Op::Add,
                    BinOp::Sub if value.ty==left.ty=>Op::Subtract,
                    BinOp::Mul if value.ty==left.ty=>Op::Multiply,
                    BinOp::Eq if value.ty==Type::Bool=>Op::Equal,
                    BinOp::Ne if value.ty==Type::Bool=>Op::NotEqual,
                    BinOp::Lt if value.ty==Type::Bool=>Op::Less,
                    BinOp::Le if value.ty==Type::Bool=>Op::LessEqual,
                    BinOp::Gt if value.ty==Type::Bool=>Op::Greater,
                    BinOp::Ge if value.ty==Type::Bool=>Op::GreaterEqual,
                    _=>return Err("GPU scalar operation unsupported".into()),
                };
                if op==Op::Multiply&&Element::of(&left.ty).is_some_and(Element::native16){
                    return self.multiply16(out,left,right,depth);
                }
                self.binary(out,op,left,right,depth)
            }
            ExprKind::IntBits(op,left,right) if Element::of(&value.ty)==Some(Element::U8)&&left.ty==value.ty&&right.ty==Type::USIZE&&matches!(op,IntBitsOp::Shl|IntBitsOp::Shr)=>{
                // Only a literal or exact u8/u32-to-usize widening is lowered
                // without 64-bit shader intermediates. The ordinary proof
                // establishes count < 8 and no lost bits for left shift.
                let a=self.expr(out,left,depth+1)?;
                let b=match &right.kind{
                    ExprKind::Int(n) if *n<8=>self.function.expressions.append(E::Literal(Literal::U32(*n as u32)),Span::UNDEFINED),
                    ExprKind::IntCast(inner) if matches!(Element::of(&inner.ty),Some(Element::U8|Element::U32))=>self.expr(out,inner,depth+1)?,
                    _=>return Err("Packed8 GPU shift count requires a literal or exact u8/u32 widening".into()),
                };
                let op=if *op==IntBitsOp::Shl{Op::ShiftLeft}else{Op::ShiftRight};
                Ok(self.emit(out,E::Binary{op,left:a,right:b}))
            }
            ExprKind::IntBits(op,left,right) if Element::of(&value.ty)==Some(Element::U64)&&left.ty==value.ty&&right.ty==Type::USIZE&&matches!(op,IntBitsOp::Shl|IntBitsOp::Shr)=>{
                // Hue's independent proof establishes both the count < 64 and
                // (for left shift) no lost bits, so this narrowing is exact.
                let a=self.expr(out,left,depth+1)?;
                let b=self.expr(out,right,depth+1)?;
                let b=self.emit(out,E::As{expr:b,kind:ScalarKind::Uint,convert:Some(4)});
                let op=if *op==IntBitsOp::Shl{Op::ShiftLeft}else{Op::ShiftRight};
                Ok(self.emit(out,E::Binary{op,left:a,right:b}))
            }
            ExprKind::IntBits(op,left,right) if left.ty==value.ty&&right.ty==value.ty&&Element::of(&value.ty).is_some_and(Element::unsigned)=>{
                let op=match op {IntBitsOp::WrapAdd=>Op::Add,IntBitsOp::WrapSub=>Op::Subtract,
                    IntBitsOp::WrapMul=>Op::Multiply,IntBitsOp::And=>Op::And,
                    IntBitsOp::Or=>Op::InclusiveOr,IntBitsOp::Xor=>Op::ExclusiveOr,
                    _=>return Err("GPU scalar bit operation unsupported".into())};
                if Element::of(&value.ty)==Some(Element::U8){
                    let result=self.binary(out,op,left,right,depth)?;
                    if matches!(op,Op::Add|Op::Subtract|Op::Multiply){
                        let mask=self.function.expressions.append(E::Literal(Literal::U32(255)),Span::UNDEFINED);
                        return Ok(self.emit(out,E::Binary{op:Op::And,left:result,right:mask}));
                    }
                    return Ok(result);
                }
                if Element::of(&value.ty)==Some(Element::U16){
                    if op==Op::Multiply{return self.multiply16(out,left,right,depth);}
                    let result=self.binary(out,op,left,right,depth)?;
                    if matches!(op,Op::Add|Op::Subtract){
                        // MSL promotes ushort additions/subtractions to int.
                        // Explicitly normalize even a one-use result before
                        // a downstream comparison, not only on final store.
                        return Ok(self.emit(out,E::As{expr:result,kind:ScalarKind::Uint,convert:Some(2)}));
                    }
                    return Ok(result);
                }
                self.binary(out,op,left,right,depth)
            }
            _=>Err("GPU scalar kernel rejects host memory, calls, effects or unsupported expressions".into()),
        }
    }
    // MSL may promote short multiplication to signed int even when the
    // original operands are unsigned, and the Naga signed writer bitcasts
    // through unsigned short. Two u16 operands can exceed INT32_MAX. Widen
    // the actual operands to i32/u32 before multiplication; exact i16/u16
    // products fit their respective 32-bit type. Narrow after the ordinary
    // checked proof, or modulo 2^16 for an explicit unsigned wrapping op.
    fn multiply16(&mut self,out:&mut Block,left:&Expr,right:&Expr,depth:usize)->Result<Handle<E>,String>{
        let kind=if Element::of(&left.ty)==Some(Element::U16){ScalarKind::Uint}else{ScalarKind::Sint};
        let a=self.expr(out,left,depth+1)?;
        let b=self.expr(out,right,depth+1)?;
        let a=self.emit(out,E::As{expr:a,kind,convert:Some(4)});
        let b=self.emit(out,E::As{expr:b,kind,convert:Some(4)});
        let v=self.emit(out,E::Binary{op:Op::Multiply,left:a,right:b});
        Ok(self.emit(out,E::As{expr:v,kind,convert:Some(2)}))
    }
    fn binary(&mut self,out:&mut Block,op:Op,left:&Expr,right:&Expr,depth:usize)->Result<Handle<E>,String>{
        let left=self.expr(out,left,depth+1)?;
        let right=self.expr(out,right,depth+1)?;
        Ok(self.emit(out,E::Binary{op,left,right}))
    }
    fn emit(&mut self,out:&mut Block,expression:E)->Handle<E>{
        let h=self.function.expressions.append(expression,Span::UNDEFINED);
        // Literals/arguments are pre-emitted; computed expressions are visible
        // only in their actual Naga block and its descendants.
        out.push(S::Emit(Range::new_from_bounds(h,h)),Span::UNDEFINED);
        h
    }
    fn returning_path(&mut self,f:&crate::ir::Function,mut index:usize,
        mut visited:Vec<bool>,depth:usize)->Result<Block,String>{
        if depth>64{return Err("GPU scalar branch nesting exceeds 64".into());}
        let mut out=Block::new();
        loop {
            self.spend()?;
            let block=f.blocks.get(index).ok_or("GPU scalar block missing")?;
            if visited[index]{return Err("GPU scalar kernel rejects loops".into());}
            visited[index]=true;
            for ins in &block.instructions {
                self.spend()?;
                match &ins.kind {
                    InstrKind::Live(slot,Some(value))=>{
                        let value=self.expr(&mut out,value,0)?;
                        let local=self.locals.get_mut(*slot).ok_or("GPU local outside frame")?;
                        if local.is_some(){return Err("GPU scalar local reinitialized".into());}
                        *local=Some(value);
                    }
                    InstrKind::End(slot)=>{*self.locals.get_mut(*slot).ok_or("GPU local outside frame")?=None;}
                    _=>return Err("GPU scalar kernel rejects store, unchecked, host effects or uninitialized locals".into()),
                }
            }
            match &block.end {
                Terminator::Goto(next)=>index=*next,
                Terminator::Return(value) if element_for(&value.ty,self.authority,self.wide)==Some(self.element)=>{
                    let result=self.expr(&mut out,value,0)?;
                    out.push(S::Return{value:Some(result)},Span::UNDEFINED);
                    return Ok(out);
                }
                Terminator::Branch{condition,yes,no} if condition.ty==Type::Bool=>{
                    let condition=self.expr(&mut out,condition,0)?;
                    // Each path must return independently. Duplicate a shared
                    // tail only under the same global node budget; never merge
                    // branch-local handles or speculate a skipped operation.
                    let incoming=self.locals.clone();
                    let accept=self.returning_path(f,*yes,visited.clone(),depth+1)?;
                    self.locals=incoming;
                    let reject=self.returning_path(f,*no,visited,depth+1)?;
                    out.push(S::If{condition,accept,reject},Span::UNDEFINED);
                    return Ok(out);
                }
                _=>return Err("GPU scalar kernel requires acyclic returning control flow".into()),
            }
        }
    }
}

fn admit(f:&crate::ir::Function,width:u32,authority:Option<&Authority>,wide:Option<&Wide>)->Result<Element,String>{
    if !(1..=256).contains(&width){return Err("GPU workgroup size must be 1..256".into());}
    let sig=&f.signature;
    let element=element_for(&sig.ret,authority,wide);
    if sig.type_params!=0||sig.foreign.is_some()||sig.ffi.is_some()
        ||sig.allocation!=AllocationEffect::Free||sig.body_allocation!=AllocationEffect::Free
        ||!sig.requires.is_empty()||sig.inferred_requirement||!sig.ensures.is_empty()
        ||sig.mutable_statics||f.has_staging||f.callees.iter().any(|id|authority.and_then(|a|a.neg)!=Some(*id))||!f.address_taken.is_empty()
        ||sig.params.len()!=2||sig.params.iter().any(|p|p.mutable)
        ||element.is_none()||sig.params[0].ty!=sig.ret||!is_u32(&sig.params[1].ty)
        ||f.locals.len()>MAX_NODES||f.blocks.len()>MAX_NODES
        ||!f.locals.iter().all(|p|scalar(&p.ty,authority,wide)&&!p.mutable)
        ||f.effects!=crate::ir::Effects::default()||f.trait_contract.is_some()
    {return Err("GPU scalar kernel requires independent effect-free (T,u32)->T proof without contracts or calls, where T is u32, i32, f32, u16, i16, native resident u64/i64, explicit packed8 u8/i8, explicit nominal F16 raw bits, or explicit nominal wide128 two-limb values".into());}
    Ok(element.unwrap())
}

#[cfg(test)]
fn lower(check:&Check,id:usize,width:u32)->Result<compute::LoweredKernel,String>{
    if !check.diagnostics.is_empty(){return Err("GPU kernel requires successful ordinary Hue verification".into());}
    let f=check.functions.get(id).filter(|f|f.id==id).ok_or("GPU kernel function not found")?;
    let summary=*check.summaries.get(id).ok_or("GPU kernel proof summary missing")?;
    if !summary.independently_verified()||summary.effects!=crate::ir::Effects::default(){
        return Err("GPU kernel requires independent verification".into());
    }
    let mut k=lower_body(f,width)?;
    // Preserve the original straight-line P1 export witness. The production
    // typed GPU route never asks for a generated CPU implementation.
    let cpu=compute::host(&k.module,"hue_gpu_kernel").ok_or("GPU scalar CPU oracle unsupported")?;
    super::optimize::specialize(&mut k.module);
    Ok(compute::LoweredKernel{module:k.module,source:k.source,width:k.width,cpu})
}

#[cfg(test)]
fn lower_body(f:&crate::ir::Function,width:u32)->Result<TypedKernel,String>{
    lower_body_profile(f,width,false,None,None)
}
fn lower_body_profile(f:&crate::ir::Function,width:u32,packed:bool,authority:Option<&Authority>,wide:Option<&Wide>)->Result<TypedKernel,String>{
    let element=admit(f,width,authority,wide)?;
    if packed&&!(element.native16()||element.native64()||element.wide128()){return Err("Packed GPU storage requires native 16- or 64-bit integer elements".into());}
    if element.native64()&&!packed{return Err("Native64 GPU maps require resident prepare_fn and an independently verified effect-free kernel".into());}

    // This is a compiler-owned ABI shell. Element and width are closed
    // enums/ranges of the checked signature, never authored source text.
    // Preserve the P3 u32 lowering and old HueSL path exactly.
    let mut kernel=if element==Element::U32{
        let shell=Source::file(PathBuf::from("<hue-gpu-map-abi>"),format!(
            "@compute @workgroup_size({width}) fn hue_gpu_kernel(value:u32,index:u32)->u32 {{ return value; }}"));
        let Some(compute::LoweredCompute::Map(kernel))=compute::lower(&shell).map_err(|e|e.to_string())?
        else{return Err("internal GPU map ABI shell missing".into());};
        TypedKernel{module:kernel.module,source:kernel.source,width:kernel.width}
    }else if element.packed8(){
        // This closed shell has one invocation per u32 storage word. Each
        // lane uses its original logical index; the tail performs a masked
        // write preserving bytes beyond count in that same, exclusively
        // owned word. All native buffers including padding are initialized.
        let ty=element.wgsl();
        let mut lanes=String::new();
        for lane in 0..4u32{
            let shift=lane*8;
            let value=if element==Element::U8{"raw".to_owned()}else{"i32(raw)-i32((raw & 128u) << 1u)".to_owned()};
            let result=if element==Element::U8{format!("hue_gpu_kernel({value},base+{lane}u)")}else{format!("bitcast<u32>(hue_gpu_kernel({value},base+{lane}u))")};
            lanes.push_str(&format!(r#"
        if base+{lane}u < count {{
            let raw = (word >> {shift}u) & 255u;
            let result = ({result}) & 255u;
            accum = (accum & ~(255u << {shift}u)) | (result << {shift}u);
        }}"#));
        }
        let shell=Source::file(PathBuf::from("<hue-gpu-packed8-abi>"),format!(r#"
fn hue_gpu_kernel(value:{ty},index:u32)->{ty} {{ return value; }}
@group(0) @binding(0) var<storage,read> _huesl_input: array<u32>;
@group(0) @binding(1) var<storage,read_write> _huesl_output: array<u32>;
struct _huesl_range {{ count: u32 }}
var<immediate> _huesl_count: _huesl_range;
@compute @workgroup_size({width})
fn _huesl_dispatch(@builtin(global_invocation_id) id: vec3u) {{
    let count = _huesl_count.count;
    let base = id.x * 4u;
    if base < count {{
        let word = _huesl_input[id.x];
        var accum = 0u;
        if count-base < 4u {{ accum = _huesl_output[id.x]; }}
{lanes}
        _huesl_output[id.x] = accum;
    }}
}}"#));
        let module=naga::front::wgsl::parse_str(&shell.text).map_err(|e|e.to_string())?;
        checked_profile(&module,&shell,element).map_err(|e|e.to_string())?;
        let mut slots=0u8;
        for(_,var)in module.global_variables.iter(){
            let Some(binding)=var.binding else{continue};
            let naga::TypeInner::Array{base,stride,size:naga::ArraySize::Dynamic}=&module.types[var.ty].inner
                else{return Err("Invalid packed8 storage array".into());};
            if binding.group!=0||binding.binding>1||*stride!=4||
                !matches!(module.types[*base].inner,naga::TypeInner::Scalar(s) if s.kind==ScalarKind::Uint&&s.width==4){
                return Err("Invalid packed8 physical word layout".into());
            }
            slots|=1<<binding.binding;
        }
        if slots!=3{return Err("Missing packed8 GPU storage bindings".into());}
        TypedKernel{module,source:shell,width}
    }else{
        let ty=element.wgsl();
        let enable=if element.native16(){"enable wgpu_int16;\n"}else{""};
        let carrier=if packed{ty}else{match element{Element::U16=>"u32",Element::I16=>"i32",_=>ty}};
        let expand=element.native16()&&!packed;
        let value=if expand{format!("{ty}(_huesl_input[id.x])")}else{"_huesl_input[id.x]".into()};
        let result=if expand{format!("{carrier}(hue_gpu_kernel({value}, id.x))")}else{format!("hue_gpu_kernel({value}, id.x)")};
        let shell=Source::file(PathBuf::from("<hue-gpu-map-abi>"),format!(r#"
{enable}fn hue_gpu_kernel(value:{ty},index:u32)->{ty} {{ return value; }}
@group(0) @binding(0) var<storage,read> _huesl_input: array<{carrier}>;
@group(0) @binding(1) var<storage,read_write> _huesl_output: array<{carrier}>;
struct _huesl_range {{ count: u32 }}
var<immediate> _huesl_count: _huesl_range;
@compute @workgroup_size({width})
fn _huesl_dispatch(@builtin(global_invocation_id) id: vec3u) {{
    if id.x < _huesl_count.count {{
        _huesl_output[id.x] = {result};
    }}
}}"#));
        let module=naga::front::wgsl::parse_str(&shell.text).map_err(|e|e.to_string())?;
        checked_profile(&module,&shell,element).map_err(|e|e.to_string())?;
        if packed{
            // Exact Naga native layout: each distinct invocation touches an
            // independent native-width scalar element, never a shared packed word.
            let mut slots=0u8;
            for(_,var)in module.global_variables.iter(){
                let Some(binding)=var.binding else {continue};
                let naga::TypeInner::Array{base,stride,size:naga::ArraySize::Dynamic}=&module.types[var.ty].inner
                    else{return Err("Invalid packed scalar storage array".into());};
                let expected=if element.unsigned(){ScalarKind::Uint}else{ScalarKind::Sint};
                let bytes=if element.wide128(){16}else if element.native64(){8}else{2};
                let layout=if element.wide128(){matches!(module.types[*base].inner,naga::TypeInner::Vector{size:naga::VectorSize::Bi,scalar:naga::Scalar{kind:ScalarKind::Uint,width:8}})}else{matches!(module.types[*base].inner,naga::TypeInner::Scalar(s) if s.kind==expected&&s.width==bytes)};
                if binding.group!=0||binding.binding>1||*stride!=u32::from(bytes)||
                    !layout{
                    return Err("Invalid native 2-/8-byte or emulated 16-byte GPU storage stride".into());
                }
                slots|=1<<binding.binding;
            }
            if slots!=3{return Err("Missing native packed GPU storage bindings".into());}
        }
        TypedKernel{module,source:shell,width}
    };
    let (_,target)=kernel.module.functions.iter_mut().find(|(_,fun)|fun.name.as_deref()==Some("hue_gpu_kernel"))
        .ok_or("internal GPU scalar function missing")?;
    target.expressions=Default::default();
    target.local_variables=Default::default();
    target.named_expressions.clear();
    target.body=Block::new();
    let wide_vector=element.wide128().then(||target.arguments[0].ty);
    let mut b=Builder{function:target,locals:vec![None;f.locals.len()],remaining:MAX_NODES,element,authority,wide,wide_vector};
    for i in 0..2 {
        let h=b.function.expressions.append(E::FunctionArgument(i as u32),Span::UNDEFINED);
        *b.locals.get_mut(i).ok_or("GPU parameter local missing")?=Some(h);
    }
    let body=b.returning_path(f,0,vec![false;f.blocks.len()],0)?;
    b.function.body=body;
    checked_profile(&kernel.module,&kernel.source,element).map_err(|e|e.to_string())?;
    Ok(TypedKernel{module:kernel.module,source:kernel.source,width:kernel.width})
}

/// Independent report must be free of trust, unchecked operations, allocation
/// and unknown static effects. The only allowed direct call is a previously
/// structurally authenticated and independently verified F16 operator/helper.
pub(super) fn clean_report(report:&crate::verify::Report,allowed:Option<usize>)->bool{
    report.diagnostics.is_empty()&&report.allocation_assumptions.is_empty()&&
    report.local_trust.is_empty()&&report.unchecked_bounds.is_empty()&&
    !report.reached_allocating_call&&!report.assumes_foreign_contracts&&report.trusted_c.is_empty()&&
    !report.reached_resize&&!report.reached_deallocation&&report.reached_calls.iter().all(|c|Some(c.callee)==allowed)&&
    report.requirement_gaps.is_empty()&&report.static_reads().next().is_none()&&
    report.static_writes().next().is_none()&&!report.unknown_static_effects()
}

/// Called only during the existing staged fold, before the complete normal
/// project verification. Kernels are closed no-call bodies, so a strict local
/// verifier with current signatures needs no callee authority or assumptions.
pub(crate) fn artifact(f:&crate::ir::Function,signatures:&[crate::ir::Signature],
    width:u32,backend:&super::ShaderBackend,packed:bool,packed8:bool,f16_bits:bool,wide128:bool,
    functions:&[std::sync::Arc<crate::ir::Function>],project:&crate::resolve::Project)->Result<Vec<u8>,String>{
    if f16_bits&&(!matches!(backend,super::ShaderBackend::Metal)||packed8){
        return Err("F16 raw-bit GPU profile requires explicit Metal resident prepare_f16_bits_fn".into());
    }
    if !f16_bits&&super::f16_bits::nominal(project,&f.signature.ret){
        return Err("Nominal F16 storage and raw negation require explicit #resident::prepare_f16_bits_fn; F16 arithmetic is not supported".into());
    }
    let nominal_wide=Wide::new(project,&f.signature.ret);
    if wide128&&(!matches!(backend,super::ShaderBackend::Metal)||packed8||f16_bits||nominal_wide.is_none()){
        return Err("Wide128 GPU profile requires exact nominal std::num::U128/I128 and explicit Metal resident #resident::prepare_wide128_fn".into());
    }
    if !wide128&&nominal_wide.is_some(){return Err("Nominal wide128 requires explicit #resident::prepare_wide128_fn; native 128-bit arithmetic is not supported".into());}
    let wide=if wide128{nominal_wide.as_ref()}else{None};
    let auth=if f16_bits{Some(Authority::new(f,functions,signatures,project)?)}else{None};
    let authority=auth.as_ref();
    let packed=packed||f16_bits||wide128;
    let element=admit(f,width,authority,wide)?;
    if packed8!=element.packed8() || (packed8&&!matches!(backend,super::ShaderBackend::Metal)){
        return Err("Packed8 u8/i8 maps require explicit #resident::prepare_packed8_fn on Metal, with widened 32-bit arithmetic".into());
    }
    // Metal typed f32 uses the strict native compiler path. Vulkan floating
    // arithmetic needs its own verified FP contract (including contraction
    // and denormals) before admission.
    if element==Element::F32&&!matches!(backend,super::ShaderBackend::Metal){
        return Err("Typed f32 GPU maps currently require the verified Metal floating-point profile".into());
    }
    if element.native16()&&!matches!(backend,super::ShaderBackend::Metal){
        return Err("Typed 16-bit GPU maps currently require the native Metal integer profile".into());
    }
    if element.native64()&&(!packed||!matches!(backend,super::ShaderBackend::Metal)){
        return Err("Native64 GPU maps require the native Metal resident effect-free kernel profile".into());
    }
    let proof_sigs=authority.and_then(|a|a.signatures.as_deref()).unwrap_or(signatures);
    let verified=authority.map_or(&[][..],|a|a.verified.as_slice());
    let report=crate::verify::verify_in_project(f,proof_sigs,false,verified,crate::verify::HeapPolicy::Missing,true);
    if !clean_report(&report,authority.and_then(|a|a.neg)){
        return Err(format!("GPU kernel must independently verify for every input: {}",
            report.diagnostics.first().map_or("unsupported proof",|d|d.message.as_str())));
    }
    let mut k=lower_body_profile(f,width,packed,authority,wide)?;
    if element!=Element::F32&&!element.native16()&&!element.native64()&&!element.packed8()&&!element.wide128() {
        super::optimize::specialize(&mut k.module);
    }
    let words=match backend{
        super::ShaderBackend::Vulkan=>super::write_stage(k.module,&k.source,naga::ShaderStage::Compute).map_err(|e|e.to_string())?,
        super::ShaderBackend::Metal=>{
            // Preserve prior identity for all old profiles; a packed layout
            // is a distinct native resource contract and cache identity.
            let typed=if packed8{bincode::serialize(&(f.id,&f.locals,&f.blocks,width,element as u32,4u32,1u32))}else if packed{bincode::serialize(&(f.id,&f.locals,&f.blocks,width,element as u32,if element.wide128(){16u32}else if element.native64(){8u32}else{2u32}))}
                else{bincode::serialize(&(f.id,&f.locals,&f.blocks,width,element as u32))}.map_err(|e|e.to_string())?;
            let mut hash=blake3::Hasher::new();
            hash.update(b"hue-typed-gpu-map-v2\0");hash.update(env!("HUE_PROOF_BUILD").as_bytes());hash.update(&typed);
            let graph=hash.finalize().to_hex().to_string();
            super::metal::typed_compute_words(&k.module,&k.source,k.width,&graph,element==Element::F32,element.native16(),element.native64()||element.wide128())?
        },
        _=>return Err("Typed Hue GPU kernel backend is unsupported".into()),
    };
    if words.len()<5||words.len()>4*1024*1024-4{return Err("GPU kernel artifact exceeds 16 MiB or is malformed".into());}
    // HGM1 is consumed only by the typed map adapter. It binds exact
    // compiler-derived scalar kind and width to the unchanged native payload.
    let magic=if wide128{0x374d4748u32}else if f16_bits{0x364d4748u32}else if packed8{0x354d4748u32}else if element.native64(){0x344d4748u32}else if packed{0x334d4748u32}else if element.native16(){0x324d4748u32}else{0x314d4748u32};
    let header=[magic,element as u32,(words.len()*4) as u32,width];
    Ok(header.into_iter().chain(words).flat_map(u32::to_le_bytes).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Session,Settings};
    use std::{fs,time::SystemTime};
    fn source(text:&str,check:impl FnOnce(Check)){
        let t=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root=std::env::temp_dir().join(format!("hue-gpu-typed-map-{}-{t}",std::process::id()));
        fs::create_dir(&root).unwrap();
        let p=root.join("main.hue");fs::write(&p,text).unwrap();
        let result=Session::one_shot().check(&p,Settings::default());
        check(result);fs::remove_dir_all(root).unwrap();
    }
    fn id(c:&Check)->usize{c.functions.iter().find(|f|f.signature.name=="kernel").unwrap().id}
    #[test]
    fn native16_profile_uses_real_short_types_and_word_buffers(){
        use naga::back::msl;
        use naga::proc::{BoundsCheckPolicies,BoundsCheckPolicy::ReadZeroSkipWrite};
        for (text,ty,carrier,spelling) in [
            ("fn kernel(value:u16,index:u32)->u16{let m=value.wrapping_mul(65535);m.wrapping_add(7)} fn main()->i32{0}",Element::U16,ScalarKind::Uint,"ushort"),
            ("fn kernel(value:i16,index:u32)->i16{if value>=-100{if value<=100{return value * -1;}}value} fn main()->i32{0}",Element::I16,ScalarKind::Sint,"short"),
            ("fn kernel(value:u16,index:u32)->u16{if value.wrapping_add(1)==0{return 17;}if value.wrapping_sub(1)==65535{return 19;}if value.wrapping_mul(2)==0{return 23;}value} fn main()->i32{0}",Element::U16,ScalarKind::Uint,"ushort"),
        ]{
            source(text,|c|{
                assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
                let k=lower_body(&c.functions[id(&c)],7).unwrap();
                assert!(super::super::checked(&k.module,&k.source).is_err());
                let info=checked_profile(&k.module,&k.source,ty).unwrap();
                let f=k.module.functions.iter().find(|(_,f)|f.name.as_deref()==Some("hue_gpu_kernel")).unwrap().1;
                let naga::TypeInner::Scalar(s)=k.module.types[f.arguments[0].ty].inner else{panic!("not scalar")};
                assert_eq!(s.width,2);
                assert_eq!(s.kind,carrier);
                let mut resources=msl::BindingMap::new();
                for (_,v) in k.module.global_variables.iter(){
                    let Some(rb)=v.binding else{continue};
                    let naga::TypeInner::Array{base,stride,..}=k.module.types[v.ty].inner else{panic!("not carrier array")};
                    let naga::TypeInner::Scalar(s)=k.module.types[base].inner else{panic!("not word")};
                    assert_eq!((s.width,s.kind,stride),(4,carrier,4));
                    resources.insert(rb,msl::BindTarget{buffer:Some(rb.binding as u8),mutable:rb.binding==1,..Default::default()});
                }
                let mut opts=msl::Options{lang_version:(2,4),fake_missing_bindings:false,
                    bounds_check_policies:BoundsCheckPolicies{index:ReadZeroSkipWrite,buffer:ReadZeroSkipWrite,
                        image_load:ReadZeroSkipWrite,binding_array:ReadZeroSkipWrite},..Default::default()};
                opts.per_entry_point_map.insert(k.module.entry_points[0].name.clone(),msl::EntryPointResources{
                    resources,immediates_buffer:Some(29),sizes_buffer:Some(30)});
                let (msl,_)=msl::write_string(&k.module,&info,&opts,&msl::PipelineOptions{vertex_pulling_transform:false,..Default::default()}).unwrap();
                assert!(msl.contains(spelling),"{msl}");
                assert!(msl.contains("uint")&&msl.contains(" * "),"{msl}");
                assert!(msl.contains(if ty==Element::U16{"static_cast<ushort>"}else{"static_cast<short>"}),"{msl}");
                println!("Native16 profile {ty:?} MSL:\n{msl}");
            });
        }
    }
    #[test]
    fn verified_hue_wrap_map_lowers_to_real_shader_ir(){
        source("fn kernel(value:u32,index:u32)->u32{let s=value.wrapping_mul(value);s.wrapping_add(index)} fn main()->i32{let v=kernel(2,1);if v==5{0}else{1}}",|c|{
            assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
            let k=lower(&c,id(&c),7).unwrap();
            assert!(k.cpu.contains(" * ")&&k.cpu.contains(" + "));
            let words=super::super::write_stage(k.module,&k.source,naga::ShaderStage::Compute).unwrap();
            assert!(words.len()>5&&words[0]==0x07230203);
        });
    }
    #[test]
    fn ordinary_verified_host_call_and_pointer_are_not_gpu_admitted(){
        for text in [
            "fn helper(x:u32)->u32{x} fn kernel(value:u32,index:u32)->u32{helper(value)} fn main()->i32{let v=kernel(2,1);if v==2{0}else{1}}",
            "fn kernel(value:u32,index:u32)->u32{let x=&value;*x} fn main()->i32{let v=kernel(2,1);if v==2{0}else{1}}",
            "fn kernel(value:u32,index:u32)->u32 req:[value<10]{value+1} fn main()->i32{let v=kernel(2,1);if v==3{0}else{1}}",
            "fn kernel(value:u32,index:u32)->u32{let mut v=value;if value==0{v=index;}v} fn main()->i32{let v=kernel(2,1);if v==2{0}else{1}}",
        ]{
            source(text,|c|{assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);assert!(lower(&c,id(&c),7).is_err());});
        }
    }
    #[test]
    fn verified_guarded_increment_has_real_gpu_branch(){
        source("fn kernel(value:u32,index:u32)->u32{if value<4294967295{return value+1;}value} fn main()->i32{if kernel(4294967295,0)==4294967295{0}else{1}}",|c|{
            assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
            let f=&c.functions[id(&c)];
            assert!(c.summaries[f.id].independently_verified());
            let k=lower_body(f,7).unwrap();
            let kernel=k.module.functions.iter().find(|(_,f)|f.name.as_deref()==Some("hue_gpu_kernel")).unwrap().1;
            assert!(kernel.body.iter().any(|s|matches!(s,S::If{..})));
            // The generated C oracle remains intentionally unavailable for
            // branches; the ordinary Hue function is the CPU implementation.
            assert!(compute::host(&k.module,"hue_gpu_kernel").is_none());
            let words=super::super::write_stage(k.module,&k.source,naga::ShaderStage::Compute).unwrap();
            assert_eq!(words[0],0x07230203);
        });
    }
    /// Explicit opt-in artifact for a real GPU/CPU comparison. The caller
    /// provides an existing owned scratch directory and native target. No
    /// production module/import syntax yet; no output replacement allowed.
    #[test]
    #[ignore="explicit GPU artifact export; requires an owned directory and real native backend"]
    fn export_verified_hue_map_for_native_gpu(){
        use std::io::Write;
        let out=PathBuf::from(std::env::var_os("HUE_TEST_TYPED_GPU_EXPORT_DIR").expect("owned output directory"));
        assert!(out.is_absolute()&&out.is_dir());
        let backend=std::env::var("HUE_TEST_TYPED_GPU_BACKEND").expect("vulkan or metal");
        let authored="fn kernel(value:u32,index:u32)->u32{let s=value.wrapping_mul(value);s.wrapping_add(index)}";
        let input=format!("{authored} fn main()->i32{{let v=kernel(2,1);if v==5{{0}}else{{1}}}}");
        source(&input,|c|{
            assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
            let k=lower(&c,id(&c),7).unwrap();
            let words=match backend.as_str(){
                "vulkan"=>super::super::write_stage(k.module,&k.source,naga::ShaderStage::Compute).unwrap(),
                "metal"=>{
                    let lib=out.join("typed.metallib");assert!(!lib.exists());
                    let graph=blake3::hash(authored.as_bytes()).to_hex().to_string();
                    let report=super::super::metal::compute_artifact(&k,&graph,&lib).unwrap();
                    super::super::metal::compute_packet(&report,&fs::read(lib).unwrap()).unwrap()
                },
                _=>panic!("unsupported typed GPU test backend"),
            };
            let generated=compute::generated(k.cpu,k.width,&words);
            fs::OpenOptions::new().write(true).create_new(true).open(out.join("generated.hue"))
                .unwrap().write_all(generated.as_bytes()).unwrap();
            let fixture=format!(r#"
use std::gpu;
use pkg::generated;
{authored}
@fn main()->i32{{
    let mut status:i32=0;
    let k=#gpu::prepare[generated,8,&mut status];
    if k.is_null(){{return status;}}
    let input:[u32;8]=[0,1,2,3,65535,65536,4294967295,123456789];
    let mut output:[u32;8]=[0,0,0,0,0,0,0,0];
    for repeat in 0..3{{
        status=gpu::map(k,&input,&mut output);
        if status!=gpu::ok(){{gpu::close(k);return status;}}
        for i in 0..8{{if output[i]!=kernel(input[i],u32(i)){{gpu::close(k);return 1;}}}}
    }}
    gpu::close(k);
    0
}}
"#);
            fs::OpenOptions::new().write(true).create_new(true).open(out.join("main.hue"))
                .unwrap().write_all(fixture.as_bytes()).unwrap();
        });
    }

}
