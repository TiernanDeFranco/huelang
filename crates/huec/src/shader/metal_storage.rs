//! Restricting storage loads in MSL is sound only after every dynamic
//! descriptor/element read has an explicit read-zero guard. Naga 30's
//! ReadZeroSkipWrite writer currently confuses these two indices for storage
//! binding arrays. This lowering recognizes only the compiler's canonical
//! generated buffer access chain, not arbitrary WGSL or MSL text, and turns
//! it into a typed value-returning helper. Naga still validates the new
//! module and emits its Restrict checks as defense in depth.
use std::fmt::Write;
use super::{draw::Binding,text::{Edit,Source,Token,lex}};

fn unsupported(reason:&str)->String{format!("Metal storage bindless unsupported: {reason}; use direct storage")}
fn is(tokens:&[Token<'_>],start:usize,words:&[&str])->bool{
    tokens.get(start..start.saturating_add(words.len())).is_some_and(|slice|
        slice.iter().zip(words).all(|(tok,word)|tok.text==*word))
}
fn close_bracket(tokens:&[Token<'_>],open:usize)->Result<usize,String>{
    let mut depth=0usize;
    for (i,t) in tokens.iter().enumerate().skip(open){
        if t.text=="["{depth+=1;}
        if t.text=="]"{depth-=1;if depth==0{return Ok(i);}}
    }
    Err(unsupported("unclosed index"))
}

/// Only the prior, validated HueSL native resource lowering can feed this
/// function. Its generated name/slot chain is exact. Nested element reads
/// are independent token edits, so an index expression is evaluated once.
pub(super) fn lower(source:&Source,bindings:&[Binding])->Result<Source,String>{
    let tokens=lex(source).map_err(|e|e.to_string())?;
    if tokens.iter().any(|token| token.text.starts_with("_huesl_buffers_") ||
        token.text.starts_with("_huesl_buffer_")) {
        return Err(unsupported("mixed typed storage views"));
    }
    if tokens.windows(2).any(|w|w[0].text=="fn"&&
        (w[1].text.starts_with("_huesl_metal_read_")||w[1].text.starts_with("_huesl_metal_length_"))){
        return Err(unsupported("reserved helper name"));
    }
    let decl=tokens.iter().enumerate().find_map(|(i,_)|
        is(&tokens,i,&["struct","_huesl_buffer","{","items",":","array","<"]).then_some(i))
        .ok_or_else(||unsupported("missing canonical storage element type"))?;
    let type_start=decl+7;
    let mut depth=1;
    let mut type_end=None;
    for (i,t) in tokens.iter().enumerate().skip(type_start){
        match t.text{
            "<"=>depth+=1,
            ">"=>{depth-=1;if depth==0{type_end=Some(i);break;}},
            _=>{}
        }
    }
    let type_end=type_end.filter(|end|*end>type_start).ok_or_else(||unsupported("storage element type"))?;
    let element=&source.text[tokens[type_start].start..tokens[type_end-1].end];
    let mut edits=Vec::new();
    let mut reads=[false;16];
    let mut lengths=[false;16];
    let mut declarations=0;
    for (i,t) in tokens.iter().enumerate(){
        if t.text!="_huesl_buffers"{continue;}
        if is(&tokens,i,&["_huesl_buffers",":","binding_array","<","_huesl_buffer",",","512",">"]){
            declarations+=1;continue;
        }
        if !is(&tokens,i,&["_huesl_buffers","[","_huesl_push","."])||
            !is(&tokens,i+5,&["&","0xfffu","]",".","items"]){
            return Err(unsupported("noncanonical buffer access chain"));
        }
        let slot=tokens.get(i+4).and_then(|v|v.text.strip_prefix("field_"))
            .and_then(|v|v.parse::<usize>().ok()).filter(|v|*v<16)
            .ok_or_else(||unsupported("invalid reflected descriptor field"))?;
        if !bindings.iter().any(|b|b.kind==0&&b.slot as usize==slot){
            return Err(unsupported("buffer access uses non-buffer descriptor field"));
        }
        let end=i+10;
        if i>=3&&is(&tokens,i-3,&["arrayLength","(","&"])&&is(&tokens,end,&[")"]){
            lengths[slot]=true;
            edits.push(Edit{range:tokens[i-3].start..tokens[end].end,text:format!("_huesl_metal_length_{slot}()")});
        }else if is(&tokens,end,&["["]){
            // A bare preceding '&' may be a pointer escape (or an
            // intentionally unsupported bitwise form). The shader lexer splits
            // punctuation, so distinguish the two *contiguous* tokens of the
            // already validated WGSL logical && operator. A third adjacent
            // ampersand is not a logical operator directly before this read.
            let logical_and=i>=2&&tokens[i-2].text=="&"&&tokens[i-1].text=="&"&&
                tokens[i-2].end==tokens[i-1].start&&
                !(i>=3&&tokens[i-3].text=="&"&&tokens[i-3].end==tokens[i-2].start);
            if i>0&&tokens[i-1].text=="&"&&!logical_and{return Err(unsupported("storage element pointer escape"));}
            let close=close_bracket(&tokens,end)?;
            reads[slot]=true;
            edits.push(Edit{range:t.start..tokens[end].end,text:format!("_huesl_metal_read_{slot}(u32(")});
            edits.push(Edit{range:tokens[close].start..tokens[close].end,text:"))".into()});
        }else{return Err(unsupported("storage pointer or unrecognized array operation"));}
    }
    if declarations!=1{return Err(unsupported("storage heap declaration"));}
    let mut helpers=String::new();
    for slot in 0..16{
        if lengths[slot]{
            writeln!(helpers,"\nfn _huesl_metal_length_{slot}() -> u32 {{\n    let slot = _huesl_push.field_{slot} & 0xfffu;\n    if slot >= 512u {{ return 0u; }}\n    return arrayLength(&_huesl_buffers[slot].items);\n}}").unwrap();
        }
        if reads[slot]{
            writeln!(helpers,"\nfn _huesl_metal_read_{slot}(index: u32) -> {element} {{\n    let slot = _huesl_push.field_{slot} & 0xfffu;\n    if slot >= 512u {{ return {element}(); }}\n    if index >= arrayLength(&_huesl_buffers[slot].items) {{ return {element}(); }}\n    return _huesl_buffers[slot].items[index];\n}}").unwrap();
        }
    }
    edits.push(Edit{range:source.text.len()..source.text.len(),text:helpers});
    // No overlapping source edits may survive even in a release compiler.
    edits.sort_by_key(|e|(e.range.start,e.range.end));
    if edits.windows(2).any(|w|w[0].range.end>w[1].range.start){
        return Err(unsupported("overlapping storage syntax"));
    }
    Ok(source.edit(edits))
}

/// Independently check typed Naga IR after source rewriting. The only
/// storage global must be the generated read-only, fixed 512-entry heap.
/// It can be referenced exclusively inside generated helpers. No user
/// function/entry point may receive a storage pointer that could escape the
/// generated guard. This is the gate for using MSL Restrict buffer bounds.
pub(super) fn validate(module:&naga::Module,bindings:&[Binding])->Result<(),String>{
    use naga::{AddressSpace,ArraySize,Expression,TypeInner,StorageAccess};
    let mut heap=None;
    for (h,var) in module.global_variables.iter(){
        if let AddressSpace::Storage{access}=var.space{
            let shape=match module.types[var.ty].inner{
                TypeInner::BindingArray{base,size:ArraySize::Constant(n)} if n.get()==512=>
                    matches!(&module.types[base].inner,TypeInner::Struct{members,..}
                        if members.len()==1&&members[0].offset==0&&members[0].name.as_deref()==Some("items")&&
                        matches!(module.types[members[0].ty].inner,TypeInner::Array{size:ArraySize::Dynamic,..})),
                _=>false
            };
            if heap.is_some()||access!=StorageAccess::LOAD||!shape||
                var.binding!=Some(naga::ResourceBinding{group:0,binding:0})||
                var.name.as_deref()!=Some("_huesl_buffers"){
                return Err(unsupported("noncanonical typed storage global"));
            }
            heap=Some(h);
        }
    }
    let heap=heap.ok_or_else(||unsupported("missing typed storage heap"))?;
    let validate_fn=|f:&naga::Function,is_entry:bool|->Result<(),String>{
        let helper=if is_entry{false}else{f.name.as_deref()
            .and_then(|name|name.strip_prefix("_huesl_metal_read_").or_else(||name.strip_prefix("_huesl_metal_length_")))
            .and_then(|slot|slot.parse::<u8>().ok())
            .is_some_and(|slot|bindings.iter().any(|b|b.kind==0&&b.slot==slot))};
        for a in &f.arguments{
            if matches!(module.types[a.ty].inner,TypeInner::Pointer{space:AddressSpace::Storage{..},..}|TypeInner::ValuePointer{space:AddressSpace::Storage{..},..}){
                return Err(unsupported("typed storage pointer parameter"));
            }
        }
        if !helper&&f.expressions.iter().any(|(_,expr)|matches!(expr,Expression::GlobalVariable(g) if *g==heap)){
            return Err(unsupported("storage reference outside generated checked helper"));
        }
        Ok(())
    };
    for(_,f)in module.functions.iter(){validate_fn(f,false)?;}
    for ep in &module.entry_points{validate_fn(&ep.function,true)?;}
    Ok(())
}
