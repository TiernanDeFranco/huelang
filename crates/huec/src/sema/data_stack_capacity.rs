use crate::syntax::{BinOp, Block, Expr, ExprKind as E, Stmt, StmtKind as S};
use std::collections::{BTreeMap,BTreeSet};

/// A conservative source-level reservation hint. The ordinary verifier still
/// checks every actual append against the chosen capacity. We count possible
/// appends (not live length) so ignoring pops and early exits is safe.
/// Unknown iteration, closure execution, and observable capacity (including
/// try_push) select the target's default; explicit data_stack(N) is never changed.
pub(super) fn inferred_capacity(name:&str,initial:usize,remaining:&[Stmt],tail:Option<&Expr>,bounds:&BTreeMap<String,usize>)->Option<usize> {
    // A top-level shadow would invalidate the parameter-bound hint. Do not
    // infer from the procedure's original parameter where a new binding is used.
    let mut bounds=bounds.clone();
    for stmt in remaining {
        match &stmt.kind {
            S::Let{name,..}=>{bounds.remove(name);}
            S::LetDestructure{..}=>bounds.clear(),
            _=>{}
        }
    }
    let mut peak=Peak{len:initial,max:initial};
    for stmt in remaining {peak.statement(stmt,name,&bounds)?;}
    peak.append(optional(tail,name)?)?;
    Some(peak.max.max(1))
}

/// The source hint recognizes only immutable parameter bounds already stated
/// in a contract or a dominating simple return guard. The Memory Checker
/// verifies the real path and capacity without trusting this hint.
pub(super) fn parameter_bounds(immutable:&BTreeSet<String>,requires:&[Expr],prefix:&[Stmt])->BTreeMap<String,usize>{
    let mut result=BTreeMap::new();
    let mut insert=|name:&str,value:u128|{
        if immutable.contains(name) {
            if let Ok(n)=usize::try_from(value) {
                result.entry(name.to_owned()).and_modify(|v:&mut usize|*v=(*v).min(n)).or_insert(n);
            }
        }
    };
    fn bound<'a>(expr:&'a Expr,guard:bool)->Option<(&'a str,u128)>{
        let E::Binary(op,left,right)=&expr.kind else{return None};
        let (E::Path(path), E::Int(n))=(&left.kind,&right.kind)else{return None};
        let [name]=path.as_slice()else{return None};
        let max=match (guard,op){
            (false,BinOp::Le)|(true,BinOp::Gt)=>*n,
            (false,BinOp::Lt)|(true,BinOp::Ge)=>n.checked_sub(1)?,
            _=>return None,
        };
        Some((name,max))
    }
    for req in requires {if let Some((name,n))=bound(req,false){insert(name,n);}}
    for stmt in prefix{
        if let S::Expr(e)=&stmt.kind
            && let E::If{staged:false,condition,then_block,else_expr:None}=&e.kind
            && then_block.tail.is_none()
            && matches!(then_block.stmts.as_slice(),[Stmt{kind:S::Return(_),..}])
            && let Some((name,n))=bound(condition,true)
        {insert(name,n);}
    }
    result
}
#[derive(Clone,Copy)]
struct Peak{len:usize,max:usize}
impl Peak{
    fn append(&mut self,n:usize)->Option<()>{
        self.len=add(self.len,n)?;
        self.max=self.max.max(self.len);
        Some(())
    }
    fn pop(&mut self){self.len=self.len.saturating_sub(1);}
    fn truncate(&mut self,n:usize){self.len=self.len.min(n);}
    fn apply_linear(&mut self,ops:&[Linear])->Option<()>{
        for op in ops {match op{Linear::Push(n)=>self.append(*n)?,Linear::Pop=>self.pop(),Linear::Truncate(n)=>self.truncate(*n)}}
        Some(())
    }
    /// A sequence of pushes and saturating pops transfers length as
    /// max(x + net, floor), where floor is the exit length from zero.
    /// The transfer is monotone, so iteration starts form a monotone
    /// sequence. Only its endpoints are needed to compute the peak.
    fn repeat_linear(&mut self,ops:&[Linear],n:usize,exact:bool)->Option<()>{
        if n==0{return Some(());}
        let start=self.len;
        let mut first=Peak{len:start,max:start};
        first.apply_linear(ops)?;
        // A literal truncation makes the exit of every iteration bounded by
        // the last truncate followed by its suffix. Starting later iterations
        // at that upper bound is safe by the monotonicity of pushes/pops/min.
        if let Some((index,&Linear::Truncate(limit)))=ops.iter().enumerate().rev().find(|(_,op)|matches!(op,Linear::Truncate(_))){
            self.max=self.max.max(first.max);
            let mut exit=first.len;
            if n>1{
                let mut bound=Peak{len:limit,max:limit};
                bound.apply_linear(&ops[index+1..])?;
                let pushes=ops.iter().fold(0usize,|n,op|match op{Linear::Push(k)=>n.saturating_add(*k),_=>n});
                let naive=start.saturating_add(pushes.saturating_mul(n-1));
                let entry=bound.len.min(naive);
                let mut steady=Peak{len:entry,max:entry};
                steady.apply_linear(ops)?;
                self.max=self.max.max(steady.max);
                exit=steady.len;
            }
            self.len=if exact{exit}else{start.max(first.len).max(exit)};
            return Some(());
        }
        let mut zero=Peak{len:0,max:0};
        zero.apply_linear(ops)?;
        let (pushes,pops)=ops.iter().try_fold((0usize,0usize),|(pushes,pops),op|match op{
            Linear::Push(k)=>Some((pushes.checked_add(*k)?,pops)),Linear::Pop=>Some((pushes,pops.checked_add(1)?)),Linear::Truncate(_)=>unreachable!("handled bounded sequence")
        })?;
        self.max=self.max.max(first.max);
        self.len=if n==1{first.len}
        else if first.len>=start {
            let advance=pushes.saturating_sub(pops);
            let last_start=first.len.checked_add(advance.checked_mul(n-2)?)?;
            let mut last=Peak{len:last_start,max:last_start};
            last.apply_linear(ops)?;
            self.max=self.max.max(last.max);
            last.len
        }else{
            debug_assert!(pops>pushes);
            start.saturating_sub((pops-pushes).saturating_mul(n)).max(zero.len)
        };
        if !exact {self.len=self.len.max(start);}
        Some(())
    }
    fn statement(&mut self,stmt:&Stmt,name:&str,bounds:&BTreeMap<String,usize>)->Option<()>{
        if direct_pop(stmt,name){self.pop();return Some(());}
        if let Some(n)=direct_truncate(stmt,name){self.truncate(n);return Some(());}
        if let S::ForRange{start,end,invariants,body,..}=&stmt.kind{
            if let E::Int(lo)=start.kind{
                let (hi,exact)=match &end.kind {
                    E::Int(hi)=>(*hi,true),
                    E::Path(path) if path.len()==1=> (*bounds.get(&path[0])? as u128,false),
                    _=>return self.append(statement(stmt,name)?),
                };
                let n=usize::try_from(hi.saturating_sub(lo)).ok()?;
                if expressions(invariants,name)?==0
                    && let Some(ops)=linear_operations(body,name) {
                    return self.repeat_linear(&ops,n,exact);
                }
                // For a known bound but non-linear body, total appends remain
                // a safe upper bound; no credit for conditional pops.
                let count=block(body,name)?.checked_mul(n)?;
                return self.append(add(count,expressions(invariants,name)?.checked_mul(n)?)?);
            }
        }
        self.append(statement(stmt,name)?)
    }
}
enum Linear{Push(usize),Pop,Truncate(usize)}
fn direct_pop(stmt:&Stmt,name:&str)->bool{
    let expr=match &stmt.kind {
        S::Expr(e)|S::Let{init:Some(e),..}=>e,
        _=>return false,
    };
    matches!(&expr.kind,E::Method(receiver,method,args,_) if direct(receiver,name)&&method=="pop"&&args.is_empty())
}
fn direct_truncate(stmt:&Stmt,name:&str)->Option<usize>{
    let expr=match &stmt.kind {S::Expr(e)|S::Let{init:Some(e),..}=>e,_=>return None};
    let E::Method(receiver,method,args,_)=&expr.kind else{return None};
    if !direct(receiver,name){return None;}
    match (method.as_str(),args.as_slice()){
        ("clear",[])=>Some(0),
        ("truncate",[arg])=>if let E::Int(n)=arg.kind{usize::try_from(n).ok()}else{None},
        _=>None,
    }
}
/// Only recognize a loop body whose mutations always execute in written order.
/// Arbitrary blocks, branches, early exits and nested loops keep total-count
/// inference, so a skipped pop cannot reduce the chosen reservation.
fn linear_operations(body:&Block,name:&str)->Option<Vec<Linear>>{
    if body.tail.is_some(){return None;}
    let mut ops=Vec::new();
    for stmt in &body.stmts{
        if direct_pop(stmt,name){ops.push(Linear::Pop);continue;}
        if let Some(n)=direct_truncate(stmt,name){ops.push(Linear::Truncate(n));continue;}
        let S::Expr(e)=&stmt.kind else{return None};
        let E::Method(receiver,method,args,_)=&e.kind else{return None};
        if !direct(receiver,name)||method!="push"||args.len()!=1||!args.iter().all(simple_value){return None;}
        ops.push(Linear::Push(add(1,expressions(args,name)?)?));
    }
    Some(ops)
}
fn simple_value(e:&Expr)->bool{
    match &e.kind{
        E::Int(_)|E::Float{..}|E::Bool(_)|E::Text(_)|E::AssetBytes { .. }|E::Char(_)|E::Path(_)|E::Unit|E::None=>true,
        E::Unary(_,v)|E::Field(v,..)=>simple_value(v),
        E::Binary(_,a,b)|E::Index(a,b)=>simple_value(a)&&simple_value(b),
        E::Call(a,values,_)=>simple_value(a)&&values.iter().all(simple_value),
        E::Record(_,fields)=>fields.iter().all(|f|simple_value(&f.value)),
        _=>false,
    }
}
fn add(a:usize,b:usize)->Option<usize>{a.checked_add(b)}
fn direct(expr:&Expr,name:&str)->bool{
    matches!(&expr.kind,E::Path(path) if path.as_slice()==[name])
}
fn optional(expr:Option<&Expr>,name:&str)->Option<usize>{
    expr.map_or(Some(0),|e|expression(e,name))
}
fn expressions<'a>(exprs:impl IntoIterator<Item=&'a Expr>,name:&str)->Option<usize>{
    exprs.into_iter().try_fold(0,|count,e|add(count,expression(e,name)?))
}
fn statements(stmts:&[Stmt],name:&str)->Option<usize>{
    stmts.iter().try_fold(0,|count,s|add(count,statement(s,name)?))
}
fn block(body:&Block,name:&str)->Option<usize>{
    add(statements(&body.stmts,name)?,optional(body.tail.as_deref(),name)?)
}
fn repeated_unknown(count:usize)->Option<usize>{(count==0).then_some(0)}
fn statement(stmt:&Stmt,name:&str)->Option<usize>{
    match &stmt.kind{
        S::Allocator(_)|S::RequirementFailed|S::Break|S::Continue=>Some(0),
        S::Let{init,..}=>optional(init.as_ref(),name),
        S::LetDestructure{init,..}|S::Expr(init)|S::Assert(init)|S::Check(init)|S::Trust(init,_)|S::UncheckedRead{value:init,..}=>expression(init,name),
        S::Return(value)=>optional(value.as_ref(),name),
        S::While{condition,invariants,body}=>repeated_unknown(add(add(expression(condition,name)?,expressions(invariants,name)?)?,block(body,name)?)?),
        S::Loop{invariants,body}=>repeated_unknown(add(expressions(invariants,name)?,block(body,name)?)?),
        S::For{iterable,invariants,body,..}=>{
            let setup=expression(iterable,name)?;
            add(setup,repeated_unknown(add(expressions(invariants,name)?,block(body,name)?)?)?)
        }
        S::ForFields{source,body,..}=>add(expression(source,name)?,repeated_unknown(block(body,name)?)?),
        S::ForRange{start,end,invariants,body,..}=>{
            let setup=add(expression(start,name)?,expression(end,name)?)?;
            let repeated=add(expressions(invariants,name)?,block(body,name)?)?;
            if repeated==0{return Some(setup);}
            let (E::Int(lo),E::Int(hi))=(&start.kind,&end.kind)else{return None;};
            let iterations=usize::try_from(hi.saturating_sub(*lo)).ok()?;
            add(setup,repeated.checked_mul(iterations)?)
        }
    }
}
fn expression(expr:&Expr,name:&str)->Option<usize>{
    match &expr.kind{
        E::Int(_)|E::Float{..}|E::Char(_)|E::Text(_)|E::AssetBytes { .. }|E::GpuKernelArtifact { .. }|E::Bool(_)|E::None|E::Unit|E::Layout(..)|E::FieldsOf(_)|E::TraitMethodPath(_)=>Some(0),
        E::Path(_)=>if direct(expr,name){None}else{Some(0)},
        E::Tuple(values)|E::Array(values)|E::HeapArray(values)=>expressions(values,name),
        E::Record(_,fields)=>expressions(fields.iter().map(|f|&f.value),name),
        E::RepeatLocal(local,count)=>if local==name{None}else{expression(count,name)},
        E::Unary(_,value)|E::IsVariant(value,_)|E::Field(value,..)=>expression(value,name),
        E::Assign(_,left,right)|E::Binary(_,left,right)=>add(expression(left,name)?,expression(right,name)?),
        E::Index(base,index)=>add(if direct(base,name){0}else{expression(base,name)?},expression(index,name)?),
        E::Subslice{base,start,end}=>add(if direct(base,name){0}else{expression(base,name)?},add(expression(start,name)?,expression(end,name)?)?),
        E::Call(target,args,_)=>add(expression(target,name)?,expressions(args,name)?),
        E::Method(receiver,method,args,_)=>{
            let extra=expressions(args,name)?;
            if direct(receiver,name){
                match method.as_str(){
                    "push"=>add(extra,1),
                    "len"|"pop"|"clear"|"truncate"|"remove"=>Some(extra),
                    // Capacity can be tested directly or by recoverable push.
                    // Preserve the old reservation when its size is observable.
                    _=>None,
                }
            }else{add(expression(receiver,name)?,extra)}
        }
        E::If{condition,then_block,else_expr,..}=>add(expression(condition,name)?,block(then_block,name)?.max(optional(else_expr.as_deref(),name)?)),
        E::Match(subject,arms)=>{
            let arms=arms.iter().try_fold(0usize,|max,arm|Some(max.max(expression(&arm.value,name)?)))?;
            add(expression(subject,name)?,arms)
        },
        E::Block(body)=>block(body,name),
        E::Quantified{start,end,predicate,..}=>add(add(expression(start,name)?,expression(end,name)?)?,repeated_unknown(expression(predicate,name)?)?),
        E::ValuePath{arguments,..}|E::MixedValuePath{arguments,..}=>expressions(arguments,name),
        E::ArrowClosure{body,..}=>repeated_unknown(expression(body,name)?),
        // Deferred/staged/unknown effects may hide a mutation or capacity
        // observation. Do not infer from incomplete source evidence.
        E::InlineC(_)|E::Comptime(_)|E::ComptimeBlock(_)|E::StageInvoke{..}|E::Quote(_)|E::Await(_)|E::Error=>None,
    }
}

#[cfg(test)]
mod repeat_tests {
    use super::*;
    #[test]
    fn analytic_repeated_peak_matches_literal_simulation(){
        for pattern in 0..625u32 {
            let ops:Vec<_>=(0..4).map(|i|match (pattern/5u32.pow(i))%5{0=>Linear::Pop,1=>Linear::Push(1),2=>Linear::Push(2),3=>Linear::Push(4),_=>Linear::Truncate(0)}).collect();
            for initial in 0..9{
                for n in 0..40{
                    for exact in [false,true]{
                        let mut expected=Peak{len:initial,max:initial};
                        let mut max_exit=initial;
                        for _ in 0..n{
                            expected.apply_linear(&ops).unwrap();
                            max_exit=max_exit.max(expected.len);
                        }
                        if !exact{expected.len=max_exit;}
                        let mut actual=Peak{len:initial,max:initial};
                        actual.repeat_linear(&ops,n,exact).unwrap();
                        assert_eq!((actual.len,actual.max),(expected.len,expected.max),"pattern {pattern}, start {initial}, iterations {n}, exact {exact}");
                    }
                }
            }
        }
    }
    #[test]
    fn billion_repeat_hint_is_constant_work(){
        let mut growing=Peak{len:0,max:0};
        growing.repeat_linear(&[Linear::Push(1)],1_000_000_000,true).unwrap();
        assert_eq!((growing.len,growing.max),(1_000_000_000,1_000_000_000));
    }
}
