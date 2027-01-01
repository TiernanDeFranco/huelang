//! Naga's ReadZeroSkipWrite binding-array texture-handle ternary is not a
//! valid Metal object expression inside textureLoad's image bounds checks.
//! Lower only the generated texture-only fixed heap and value-returning
//! textureDimensions/textureLoad. Guard descriptor, mip and coordinates
//! before resource use; retain Naga's Restrict clamp and image-load checks.
use std::fmt::Write;
use super::{draw::Binding,text::{Edit,Source,Token,lex}};

fn unsupported(reason:&str)->String {
    format!("Metal texture-only bindless load unsupported: {reason}; use direct texture")
}
fn is(tokens:&[Token<'_>],start:usize,words:&[&str])->bool{
    tokens.get(start..start.saturating_add(words.len())).is_some_and(|s|
        s.iter().zip(words).all(|(t,w)|t.text==*w))
}
/// Only opt into the restricted writer after exact source recognition and
/// independent typed validation. Unrelated shaders keep their prior path.
pub(super) fn needs_lowering(source:&Source,bindings:&[Binding])->bool{
    !bindings.is_empty()&&bindings.iter().all(|b|b.kind==1)&&
        lex(source).ok().is_some_and(|tokens|tokens.windows(2).any(|w|
            w[0].text=="textureLoad"&&w[1].text=="("))
}
pub(super) fn lower(source:&Source,bindings:&[Binding])->Result<Source,String>{
    let tokens=lex(source).map_err(|e|e.to_string())?;
    if tokens.iter().any(|t|t.text.starts_with("_huesl_metal_tex_")){
        return Err(unsupported("reserved helper name"));
    }
    let mut dims=[false;16];let mut loads=[false;16];
    let mut edits=Vec::new();let mut declarations=0;
    for(i,t)in tokens.iter().enumerate(){
        if t.text!="_huesl_textures"{continue;}
        if is(&tokens,i,&["_huesl_textures",":","binding_array","<","texture_2d","<","f32",">",",","256",">"]){
            declarations+=1;continue;
        }
        if i<2||!is(&tokens,i,&["_huesl_textures","[","_huesl_push","."])||
            !is(&tokens,i+5,&["&","0xfffu","]"]){
            return Err(unsupported("noncanonical texture handle chain"));
        }
        let slot=tokens.get(i+4).and_then(|v|v.text.strip_prefix("field_"))
            .and_then(|v|v.parse::<usize>().ok()).filter(|s|*s<16)
            .ok_or_else(||unsupported("invalid descriptor field"))?;
        if !bindings.iter().any(|b|b.kind==1&&usize::from(b.slot)==slot){
            return Err(unsupported("texture references non-texture descriptor"));
        }
        if is(&tokens,i-2,&["textureDimensions","("])&&is(&tokens,i+8,&[")"]){
            dims[slot]=true;
            edits.push(Edit{range:tokens[i-2].start..tokens[i+8].end,
                text:format!("_huesl_metal_tex_dimensions_{slot}()")});
        }else if is(&tokens,i-2,&["textureLoad","("])&&is(&tokens,i+8,&[","]){
            // Retain original coordinate/mip expressions and their types.
            // Find the two argument expressions without splitting nested
            // constructor/function/index expressions. Convert only at the
            // new helper call; large u32 values map to negative i32 and are
            // explicitly rejected before an image access. Source was already
            // typed and verified as an imageLoad, so these conversions cannot
            // widen its operand domain.
            let mut parens=0usize;let mut brackets=0usize;let mut split=None;let mut close=None;
            for(j,v) in tokens.iter().enumerate().skip(i+9){
                match v.text{
                    "("=>parens+=1, ")" if parens>0=>parens-=1,
                    "["=>brackets+=1, "]" if brackets>0=>brackets-=1,
                    "," if parens==0&&brackets==0=>{if split.replace(j).is_some(){return Err(unsupported("unexpected textureLoad overload"));}}
                    ")" if parens==0&&brackets==0=>{close=Some(j);break;},
                    _=>{}
                }
            }
            let split=split.ok_or_else(||unsupported("textureLoad coordinates/mip"))?;
            let close=close.filter(|c|*c>split).ok_or_else(||unsupported("textureLoad closure"))?;
            loads[slot]=true;
            edits.push(Edit{range:tokens[i-2].start..tokens[i+8].end,
                text:format!("_huesl_metal_tex_load_{slot}(vec2<i32>(")});
            edits.push(Edit{range:tokens[split].start..tokens[split].end,text:"),i32(".into()});
            edits.push(Edit{range:tokens[close].start..tokens[close].end,text:"))".into()});
        }else{return Err(unsupported("texture use outside canonical dimension/load"));}
    }
    if declarations!=1||!loads.iter().any(|x|*x){return Err(unsupported("texture-only heap declaration/load"));}
    let mut helpers=String::new();
    for slot in 0..16{
        if dims[slot]{
            writeln!(helpers,"\nfn _huesl_metal_tex_dimensions_{slot}() -> vec2<u32> {{\n    let slot = _huesl_push.field_{slot} & 0xfffu;\n    if slot >= 256u {{ return vec2<u32>(0u); }}\n    return textureDimensions(_huesl_textures[slot]);\n}}").unwrap();
        }
        if loads[slot]{
            writeln!(helpers,"\nfn _huesl_metal_tex_load_{slot}(coords: vec2<i32>, mip: i32) -> vec4<f32> {{\n    let slot = _huesl_push.field_{slot} & 0xfffu;\n    if slot >= 256u || mip < 0 || any(coords < vec2<i32>(0)) {{ return vec4<f32>(0.0); }}\n    if u32(mip) >= textureNumLevels(_huesl_textures[slot]) {{ return vec4<f32>(0.0); }}\n    if any(vec2<u32>(coords) >= textureDimensions(_huesl_textures[slot], mip)) {{ return vec4<f32>(0.0); }}\n    return textureLoad(_huesl_textures[slot], coords, mip);\n}}").unwrap();
        }
    }
    edits.push(Edit{range:source.text.len()..source.text.len(),text:helpers});
    edits.sort_by_key(|e|(e.range.start,e.range.end));
    if edits.windows(2).any(|w|w[0].range.end>w[1].range.start){
        return Err(unsupported("overlapping texture-load syntax"));
    }
    Ok(source.edit(edits))
}
/// No other binding arrays or handle-carrying parameters. The compiler
/// generated all helper names after rejecting any reserved name beforehand;
/// every heap reference must belong to one such typed function.
pub(super) fn validate(module:&naga::Module,bindings:&[Binding])->Result<(),String>{
    use naga::{AddressSpace,ArraySize,Expression,TypeInner,ImageDimension,ImageClass,ScalarKind};
    let mut heap=None;
    for(h,var)in module.global_variables.iter(){
        if var.binding.is_some()||matches!(module.types[var.ty].inner,TypeInner::BindingArray{..}){
            let shape=matches!(module.types[var.ty].inner,TypeInner::BindingArray{base,size:ArraySize::Constant(n)} if
                n.get()==256&&matches!(module.types[base].inner,TypeInner::Image{dim:ImageDimension::D2,arrayed:false,
                class:ImageClass::Sampled{kind:ScalarKind::Float,multi:false}}));
            if heap.is_some()||var.space!=AddressSpace::Handle||!shape||
                var.binding!=Some(naga::ResourceBinding{group:0,binding:1})||var.name.as_deref()!=Some("_huesl_textures"){
                return Err(unsupported("noncanonical typed texture-only heap"));
            }
            heap=Some(h);
        }
    }
    let heap=heap.ok_or_else(||unsupported("missing texture-only heap"))?;
    let validate_fn=|f:&naga::Function,is_entry:bool|->Result<(),String>{
        let helper=if is_entry{false}else{f.name.as_deref()
            .and_then(|n|n.strip_prefix("_huesl_metal_tex_dimensions_").or_else(||n.strip_prefix("_huesl_metal_tex_load_")))
            .and_then(|s|s.parse::<u8>().ok())
            .is_some_and(|slot|bindings.iter().any(|b|b.slot==slot&&b.kind==1))};
        if f.arguments.iter().any(|a|matches!(module.types[a.ty].inner,TypeInner::Image{..}|TypeInner::Sampler{..}|TypeInner::BindingArray{..})){
            return Err(unsupported("typed texture handle parameter"));
        }
        if !helper&&f.expressions.iter().any(|(_,e)|matches!(e,Expression::GlobalVariable(g)if *g==heap)){
            return Err(unsupported("texture reference outside generated checked helper"));
        }
        Ok(())
    };
    for(_,f)in module.functions.iter(){validate_fn(f,false)?;}
    for ep in &module.entry_points{validate_fn(&ep.function,true)?;}
    Ok(())
}
