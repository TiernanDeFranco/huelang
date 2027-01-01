//! Naga's ReadZeroSkipWrite binding-array texture-handle ternary is not a
//! valid Metal object expression inside textureLoad's image bounds checks.
//! Lower the generated fixed texture/sampler heaps and value-returning
//! textureDimensions/textureLoad/textureSampleGrad. Guard descriptor, mip and coordinates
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
    bindings.iter().any(|b|b.kind==1)&&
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
    let mut sampler_declarations=0;
    let mut sample_pairs=std::collections::BTreeSet::new();
    let mut consumed_samplers=std::collections::BTreeSet::new();
    for(i,t)in tokens.iter().enumerate(){
        if t.text=="_huesl_samplers"{
            if is(&tokens,i,&["_huesl_samplers",":","binding_array","<","sampler",",","128",">"]){
                sampler_declarations+=1;continue;
            }
            if !consumed_samplers.contains(&i){return Err(unsupported("sampler use outside checked explicit-gradient sample"));}
            continue;
        }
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
        }else if is(&tokens,i-2,&["textureSampleGrad","("])&&
            is(&tokens,i+8,&[",","_huesl_samplers","[","_huesl_push","."])&&
            is(&tokens,i+14,&["&","0xfffu","]",","]){
            let sampler=tokens.get(i+13).and_then(|v|v.text.strip_prefix("field_"))
                .and_then(|v|v.parse::<usize>().ok()).filter(|s|*s<16)
                .ok_or_else(||unsupported("invalid sampler descriptor field"))?;
            if !bindings.iter().any(|b|b.kind==2&&usize::from(b.slot)==sampler){
                return Err(unsupported("sample references non-sampler descriptor"));
            }
            consumed_samplers.insert(i+9);
            sample_pairs.insert((slot,sampler));
            edits.push(Edit{range:tokens[i-2].start..tokens[i+17].end,
                text:format!("_huesl_metal_tex_grad_{slot}_{sampler}(")});
        }else{return Err(unsupported("texture use outside canonical dimension/load or explicit-gradient sample"));}
    }
    if declarations!=1||!loads.iter().any(|x|*x){return Err(unsupported("texture-only heap declaration/load"));}
    if sampler_declarations!=usize::from(bindings.iter().any(|b|b.kind==2)){
        return Err(unsupported("sampler heap declaration"));
    }
    let mut helpers=String::new();
    for (texture,sampler) in sample_pairs{
        writeln!(helpers,"\nfn _huesl_metal_tex_grad_{texture}_{sampler}(uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {{\n    let t = _huesl_push.field_{texture} & 0xfffu;\n    let s = _huesl_push.field_{sampler} & 0xfffu;\n    if t >= 256u || s >= 128u {{ return vec4<f32>(0.0); }}\n    return textureSampleGrad(_huesl_textures[t], _huesl_samplers[s], uv, dx, dy);\n}}").unwrap();
    }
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
    let mut sampler_heap=None;
    for(h,var)in module.global_variables.iter(){
        if var.binding.is_none()&&!matches!(module.types[var.ty].inner,TypeInner::BindingArray{..}){continue;}
        // Storage is independently constrained by metal_storage::validate
        // before the writer's Restrict policy is selected.
        if matches!(var.space,AddressSpace::Storage{..})&&bindings.iter().any(|b|b.kind==0){continue;}
        let shape=matches!(module.types[var.ty].inner,TypeInner::BindingArray{base,size:ArraySize::Constant(n)} if
            n.get()==256&&matches!(module.types[base].inner,TypeInner::Image{dim:ImageDimension::D2,arrayed:false,
            class:ImageClass::Sampled{kind:ScalarKind::Float,multi:false}}));
        let sampler_shape=matches!(module.types[var.ty].inner,TypeInner::BindingArray{base,size:ArraySize::Constant(n)} if
            n.get()==128&&matches!(module.types[base].inner,TypeInner::Sampler{comparison:false}));
        if var.space!=AddressSpace::Handle{return Err(unsupported("noncanonical typed handle heap"));}
        if shape&&heap.is_none()&&var.binding==Some(naga::ResourceBinding{group:0,binding:1})&&var.name.as_deref()==Some("_huesl_textures"){
            heap=Some(h);
        }else if sampler_shape&&sampler_heap.is_none()&&var.binding==Some(naga::ResourceBinding{group:0,binding:2})&&var.name.as_deref()==Some("_huesl_samplers"){
            sampler_heap=Some(h);
        }else{return Err(unsupported("noncanonical typed texture/sampler heap"));}
    }
    let heap=heap.ok_or_else(||unsupported("missing texture heap"))?;
    if sampler_heap.is_some()!=bindings.iter().any(|b|b.kind==2){return Err(unsupported("missing sampler heap"));}
    let valid_slot=|s:&str,kind:u8|s.parse::<u8>().ok().is_some_and(|slot|bindings.iter().any(|b|b.slot==slot&&b.kind==kind));
    let validate_fn=|f:&naga::Function,is_entry:bool|->Result<(),String>{
        let name=if is_entry{""}else{f.name.as_deref().unwrap_or("")};
        let load_helper=name.strip_prefix("_huesl_metal_tex_dimensions_").or_else(||name.strip_prefix("_huesl_metal_tex_load_")).is_some_and(|s|valid_slot(s,1));
        let sample_helper=name.strip_prefix("_huesl_metal_tex_grad_").and_then(|s|s.split_once('_')).is_some_and(|(t,s)|valid_slot(t,1)&&valid_slot(s,2));
        if f.arguments.iter().any(|a|matches!(module.types[a.ty].inner,TypeInner::Image{..}|TypeInner::Sampler{..}|TypeInner::BindingArray{..})){
            return Err(unsupported("typed texture handle parameter"));
        }
        if f.expressions.iter().any(|(_,e)|matches!(e,Expression::GlobalVariable(g)if (*g==heap&&!load_helper&&!sample_helper)||(Some(*g)==sampler_heap&&!sample_helper))){
            return Err(unsupported("texture/sampler reference outside generated checked helper"));
        }
        Ok(())
    };
    for(_,f)in module.functions.iter(){validate_fn(f,false)?;}
    for ep in &module.entry_points{validate_fn(&ep.function,true)?;}
    Ok(())
}
