//! Promote immutable scalar/record lookup tables whose identity cannot be observed.
//! Only scalar projection reads and fixed-length queries are permitted. No address,
//! whole-value use, reassignment, mutable table or unchecked read qualifies.
use crate::ir::{self, Expr, ExprKind as E, Function, InstrKind as I, Terminator, Type};
use std::collections::HashMap;

#[derive(Clone)]
pub(super) struct Table {
    pub alignment: u64,
    pub bytes: Vec<u8>,
    dynamic: bool,
}

fn scalar_width(ty: &Type) -> Option<usize> {
    match ty {
        Type::Int(i) if matches!(i.bits, 8|16|32|64) => Some(usize::from(i.bits/8)),
        Type::Bool => Some(1),
        Type::Char | Type::CFloat(32) => Some(4),
        Type::CFloat(64) => Some(8),
        _ => None,
    }
}
pub(super) fn bits(e: &Expr, expected: &Type) -> Option<u64> {
    if &e.ty != expected { return None; }
    match &e.kind {
        E::Int(n) => u64::try_from(*n).ok(),
        E::Bool(b) => Some(u64::from(*b)),
        E::Char(c) => Some(u64::from(*c as u32)),
        E::Neg(inner) if matches!(expected, Type::Int(i) if i.signed) => {
            if let E::Int(n) = inner.kind { Some(0u64.wrapping_sub(u64::try_from(n).ok()?)) } else { None }
        }
        _ => None,
    }
}
// Serialize only inspected native scalar/aggregate literals. Padding is zeroed
// but cannot be observed, since the eligibility pass rejects whole-value uses.
fn serialize(e:&Expr,ty:&Type,out:&mut [u8])->Option<()> {
    if &e.ty!=ty {return None;}
    if let Some(width)=scalar_width(ty){
        if out.len()!=width{return None;}
        out.copy_from_slice(&bits(e,ty)?.to_le_bytes()[..width]);return Some(());
    }
    match (&e.kind,ty){
        (E::Array(items),Type::Inline(item,n)) if *n!=0&&items.len()==*n=>{
            let width=usize::try_from(crate::layout::value(item)?.size).ok()?;
            if width.checked_mul(*n)?!=out.len(){return None;}
            for (value,slot) in items.iter().zip(out.chunks_exact_mut(width)){serialize(value,item,slot)?;}
            Some(())
        }
        (E::Record(fields),Type::Record(record)) if !record.is_enum_type()&&!record.unit_enum&&record.enum_variant.is_none()&&record.prefix.is_none()&&!record.scheduled_task&&ty.is_copy() =>{
            let layout=record.native_layout()?;
            if usize::try_from(layout.size).ok()?!=out.len()||fields.len()!=record.fields.len(){return None;}
            let mut seen=vec![false;fields.len()];
            for (i,expr) in fields{
                let field=record.fields.get(*i)?;
                if std::mem::replace(seen.get_mut(*i)?,true){return None;}
                let start=usize::try_from(*layout.offsets.get(*i)?).ok()?;
                let width=usize::try_from(crate::layout::value(&field.ty)?.size).ok()?;
                serialize(expr,&field.ty,out.get_mut(start..start.checked_add(width)?)?)?;
            }
            Some(())
        }
        _=>None,
    }
}
fn literal(e: &Expr, ty: &Type) -> Option<Table> {
    if !matches!(ty,Type::Inline(..))||!ty.is_copy(){return None;}
    let layout=crate::layout::value(ty)?;
    let len=usize::try_from(layout.size).ok()?;
    if !(64..=65536).contains(&len){return None;}
    let mut bytes=vec![0;len];serialize(e,ty,&mut bytes)?;
    Some(Table{alignment:layout.align,bytes,dynamic:false})
}
// Walk only native inline-array and record projections. Collect every index
// expression separately; it can itself refer to another candidate table.
fn projection<'a>(e:&'a Expr,indices:&mut Vec<&'a Expr>)->Option<usize>{
    match &e.kind{
        E::Local(id)=>Some(*id),
        E::Index(base,index) if matches!(base.ty,Type::Inline(..))=>{indices.push(index);projection(base,indices)},
        E::Field(base,_) if matches!(base.ty,Type::Record(..))=>projection(base,indices),
        _=>None,
    }
}
fn inspect(e: &Expr, tables: &mut [Option<Table>], read: bool) {
    let mut indices=Vec::new();
    let (base,allowed)=match &e.kind{
        E::Index(..)|E::Field(..)=>(projection(e,&mut indices),scalar_width(&e.ty).is_some()),
        E::Len(base)=>(projection(base,&mut indices),matches!(base.ty,Type::Inline(..))),
        _=>(None,false),
    };
    if let Some(id)=base && tables[id].is_some(){
        if !read||!allowed{tables[id]=None;}
        else if indices.iter().any(|index|!matches!(index.kind,E::Int(_))){tables[id].as_mut().unwrap().dynamic=true;}
        for index in indices{inspect(index,tables,read);}
        return;
    }
    if let E::Local(id)=e.kind { tables[id]=None; return; }
    let read=read&&!matches!(e.kind,E::Borrow{..});
    let _=ir::runtime_children(e,|c|{inspect(c,tables,read);Ok::<_,()>(())});
}
pub(super) fn collect(function: &Function) -> HashMap<usize, Table> {
    let mut tables=vec![None;function.locals.len()];
    let mut defined=vec![false;function.locals.len()];
    for block in &function.blocks { for instr in &block.instructions {
        if let I::Live(id,init)=&instr.kind {
            let l=&function.locals[*id];
            if *id>=function.signature.params.len()&&!l.mutable&&!defined[*id] {
                tables[*id]=init.as_ref().and_then(|e|literal(e,&l.ty));
            } else { tables[*id]=None; }
            defined[*id]=true;
        }
    }}
    if !tables.iter().any(Option::is_some) { return HashMap::new(); }
    for block in &function.blocks {
        for instr in &block.instructions { match &instr.kind {
            I::Live(_,Some(e)) | I::Eval(e) | I::Assert(e) | I::AssertProof(e) | I::Trust(e,_) => inspect(e,&mut tables,true),
            I::Store {place,value,..} => {inspect(place,&mut tables,false);inspect(value,&mut tables,true);}
            I::Destroy(e) => inspect(e,&mut tables,false),
            I::UncheckedRead(id,e,_) => {tables[*id]=None;inspect(e,&mut tables,false);}
            I::ApplyContract{arguments,guarantees,..}=>for e in arguments.iter().chain(guarantees){inspect(e,&mut tables,false);},
            _=>{}
        }}
        if let Terminator::Branch{condition:e,..}|Terminator::Return(e)=&block.end{inspect(e,&mut tables,true);}
    }
    tables.into_iter().enumerate().filter_map(|(id,t)|t.filter(|t|t.dynamic).map(|t|(id,t))).collect()
}
