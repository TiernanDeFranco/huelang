use std::fmt::Write as _;
use super::{draw::Binding, Graphics, ShaderStage, Module, constants, modules, graphics_with_reachable_draw, parse_module, optimize, checked};
use naga::compact::{KeepUnused, compact};
use std::{fs, path::Path, process::Command};
use serde_json::{Value,json};
mod compute_native;
mod resident_native;

// Only accepts declarations emitted by the pinned Naga HLSL backend for
// validated @draw resources. Never translate arbitrary HLSL source. Naga's
// ReflectionInfo exposes entry-point names, not its actual global identifiers.
// The validated resource kind and register coordinate are authoritative, not
// the source spelling (Naga sanitizes names and adds uniqueness suffixes).
fn emitted_binding(hlsl:&str, slot:u8, kind:u8, source_name:&str)->Result<(String,String),String> {
    let (prefix,suffix)=match kind {
        0=>("ByteAddressBuffer ",format!(" : register(t{slot}, space1);")),
        1=>("Texture2D<float4> ",format!(" : register(t{slot}, space2);")),
        2=>("static const SamplerState ",format!(" = nagaSamplerHeap[nagaGroup0SamplerIndexArray[{slot}]];")),
        _=>return Err("invalid D3D12 resource kind".into()),
    };
    let mut found=None;
    for line in hlsl.lines().map(str::trim) {
        let Some(name)=line.strip_prefix(prefix).and_then(|tail|tail.strip_suffix(suffix.as_str())) else {continue};
        let mut chars=name.chars();
        if !chars.next().is_some_and(|c|c.is_ascii_alphabetic()||c=='_')
            || !chars.all(|c|c.is_ascii_alphanumeric()||c=='_') {
            return Err(format!("invalid emitted D3D12 identifier for {source_name} at slot {slot}"));
        }
        if found.replace((name.to_owned(),line.to_owned())).is_some() {
            return Err(format!("duplicate generated D3D12 binding for {source_name} at slot {slot}"));
        }
    }
    found.ok_or_else(||format!("unexpected generated binding declaration for {source_name}: {prefix}<identifier>{suffix}"))
}

fn has_identifier(hlsl:&str,name:&str)->bool {
    hlsl.split(|c:char| !(c.is_ascii_alphanumeric()||c=='_')).any(|word|word==name)
}

pub(super) fn descriptor_tables(hlsl: &str, module: &naga::Module, bindings: &[Binding]) -> Result<String,String> {
    let mut resources = Vec::new();
    let mut coordinates=std::collections::BTreeSet::new();
    for (_, g) in module.global_variables.iter() {
        let Some(rb)=g.binding else {continue};
        let mut reflected=bindings.iter().filter(|b| rb.group==0 && rb.binding==u32::from(b.slot));
        let Some(b)=reflected.next() else {
            return Err(format!("D3D12 currently only supports reflected @draw bindings: {rb:?}"));
        };
        if reflected.next().is_some()||!coordinates.insert((rb.group,rb.binding)){
            return Err(format!("duplicate D3D12 reflected resource coordinate: {rb:?}"));
        }
        let name=g.name.as_deref().ok_or("unnamed reflected resource")?;
        if name.is_empty()||!name.chars().all(|c|c.is_ascii_alphanumeric()||c=='_') {return Err("invalid resource identifier".into());}
        let kind=match (&g.space,&module.types[g.ty].inner) {
            (naga::AddressSpace::Storage { access }, _) if *access==naga::StorageAccess::LOAD => 0,
            (naga::AddressSpace::Handle,naga::TypeInner::Image{dim:naga::ImageDimension::D2,arrayed:false,class:naga::ImageClass::Sampled{kind:naga::ScalarKind::Float,multi:false}})=>1,
            (naga::AddressSpace::Handle,naga::TypeInner::Sampler{comparison:false})=>2,
            _=>return Err(format!("unsupported D3D12 descriptor for {name}")),
        };
        if kind!=b.kind||b.offset!=u32::from(b.slot)*4 {return Err("draw reflection mismatch".into());}
        resources.push((name,b.slot,kind));
    }
    if resources.is_empty(){
        if hlsl.lines().any(|l|l.contains(": register(t")||l.contains(": register(s")){
            return Err("unhandled generated D3D12 descriptor declaration".into());
        }
        return Ok(hlsl.into());
    }
    let push_count=hlsl.lines().filter(|l|l.trim()=="ConstantBuffer<_huesl_draw> _huesl_push: register(b0);").count();
    if push_count>1 || (push_count==0 && hlsl.lines().any(|l|l.contains("register(b0)"))) {
        return Err("unexpected generated D3D12 push declaration".into());
    }
    let has_push=push_count==1;
    let has_sampler=resources.iter().any(|r|r.2==2);
    let mut declarations=Vec::new();
    let mut emitted_names=std::collections::BTreeSet::new();
    let mut emitted=Vec::new();
    for (name,slot,kind) in &resources {
        let (actual,declaration)=emitted_binding(hlsl,*slot,*kind,name)?;
        if !emitted_names.insert(actual.clone()) {
            return Err(format!("duplicate generated D3D12 resource identifier {actual}"));
        }
        // Macro replacement must not shadow the push/sampler internals.
        if matches!(actual.as_str(),"_huesl_push"|"_huesl_draw"|"_hue_root"|"_hue_buffers"|"_hue_textures"|"_hue_samplers"|"nagaSamplerHeap"|"nagaComparisonSamplerHeap"|"nagaGroup0SamplerIndexArray")
            ||resources.iter().any(|(_,other_slot,_)|actual==format!("field_{other_slot}_")) {
            return Err(format!("generated D3D12 binding identifier {actual} collides with internal names"));
        }
        declarations.push(declaration);
        emitted.push((actual,*slot,*kind));
    }
    // Naga emits the sampler pool and remap buffer. This RHI ABI uses a direct
    // descriptor table per kind, so these three backend-only declarations
    // must all be present exactly once before the transformation.
    let sampler_lines=[
        "SamplerState nagaSamplerHeap[2048]: register(s0, space0);",
        "SamplerComparisonState nagaComparisonSamplerHeap[2048]: register(s0, space1);",
        "StructuredBuffer<uint> nagaGroup0SamplerIndexArray : register(t0, space4);",
    ];
    if has_sampler && sampler_lines.iter().any(|s|hlsl.lines().filter(|l|l.trim()==*s).count()!=1) {
        return Err("unexpected Naga sampler indirection layout".into());
    }
    let mut prefix=String::new();
    // All injected names must be absent from the generated source, including
    // nonresource symbols. Never shadow an author/compiler identifier.
    let reserve=|name:&str| if has_identifier(hlsl,name){Err(format!("generated D3D12 binding collides with reserved descriptor name {name}"))}else{Ok(())};
    if !has_push {
        reserve("_hue_root")?;
        prefix.push_str("cbuffer _hue_root : register(b0) {\n");
        for b in bindings {let name=format!("_hue_slot_{}",b.slot);reserve(&name)?;writeln!(prefix,"uint {name};").unwrap();}
        prefix.push_str("};\n");
    } else {
        for (_,slot,_) in &resources {
            let decl=format!("uint field_{slot}_;");
            if hlsl.lines().filter(|l|l.trim()==decl).count()!=1 {
                return Err(format!("missing generated push field for slot {slot}"));
            }
        }
    }
    for (kind,name,decl) in [(0,"_hue_buffers","ByteAddressBuffer _hue_buffers[4096] : register(t0, space1);"),(1,"_hue_textures","Texture2D<float4> _hue_textures[4096] : register(t0, space2);"),(2,"_hue_samplers","SamplerState _hue_samplers[2048] : register(s0, space3);")] {
        if resources.iter().any(|r|r.2==kind) {reserve(name)?;writeln!(prefix,"{decl}").unwrap();}
    }
    for (name,slot,kind) in &emitted {
        let array=match kind {0=>"_hue_buffers",1=>"_hue_textures",2=>"_hue_samplers",_=>unreachable!()};
        let word=if has_push{format!("_huesl_push.field_{slot}_")}else{format!("_hue_slot_{slot}")};
        writeln!(prefix,"#define {name} {array}[({word} & 4095u)]").unwrap();
    }
    let mut out=prefix;
    for line in hlsl.lines() {
        if declarations.iter().any(|d|d==line.trim()) || (has_sampler && sampler_lines.contains(&line.trim())) {continue;}
        if line.contains("nagaSamplerHeap")||line.contains("nagaGroup0SamplerIndexArray")||line.contains("nagaComparisonSamplerHeap") {
            return Err("unhandled Naga sampler usage".into());
        }
        if line.contains(": register(t")||line.contains(": register(s") {
            return Err("unhandled generated D3D12 descriptor declaration".into());
        }
        writeln!(out,"{line}").unwrap();
    }
    Ok(out)
}
// HueSL's canonical clip space follows the existing positive-height Vulkan
// viewport. D3D's viewport maps positive clip Y to the top, so change only
// the vertex builtin position Y on the typed IR. All varyings remain intact.
pub(super) fn normalize_vertex_y(module:&mut naga::Module)->Result<(),String> {
    use naga::{Binding, BuiltIn, TypeInner};
    let ep=module.entry_points.iter_mut().find(|e|e.stage==naga::ShaderStage::Vertex)
        .ok_or("D3D12 vertex stage missing")?;
    let result=ep.function.result.as_ref().ok_or("vertex result missing")?;
    let is_position=|b:&Option<Binding>|matches!(b,Some(Binding::BuiltIn(BuiltIn::Position{..})));
    let (position_ty,member,members)=if is_position(&result.binding) {
        (result.ty,None,0)
    } else if let TypeInner::Struct{members,..}=&module.types[result.ty].inner {
        let (index,pos)=members.iter().enumerate().find(|(_,m)|is_position(&m.binding)).ok_or("no vertex builtin position member")?;
        (pos.ty,Some(index as u32),members.len())
    } else {return Err("unsupported vertex output".into());};
    if !matches!(module.types[position_ty].inner,TypeInner::Vector{size:naga::VectorSize::Quad,scalar:naga::Scalar::F32}) {
        return Err("vertex position is not vec4f".into());
    }
    let ty=result.ty;
    fn patch(block:&mut naga::Block,exprs:&mut naga::Arena<naga::Expression>,ty:naga::Handle<naga::Type>,pos_ty:naga::Handle<naga::Type>,member:Option<u32>,members:usize)->Result<(),String>{
        use naga::{Expression as E,Statement as S};
        let mut result=naga::Block::new();
        for (mut stmt,span) in std::mem::take(block).span_into_iter(){
            match &mut stmt {
                S::Block(b)=>patch(b,exprs,ty,pos_ty,member,members)?,
                S::If{accept,reject,..}=>{patch(accept,exprs,ty,pos_ty,member,members)?;patch(reject,exprs,ty,pos_ty,member,members)?;},
                S::Switch{cases,..}=>for case in cases{patch(&mut case.body,exprs,ty,pos_ty,member,members)?;},
                S::Loop{body,continuing,..}=>{patch(body,exprs,ty,pos_ty,member,members)?;patch(continuing,exprs,ty,pos_ty,member,members)?;},
                S::Return{value}=>{
                    let orig=value.ok_or("vertex return without value")?;
                    let first=exprs.len();
                    let pos=if let Some(index)=member{exprs.append(E::AccessIndex{base:orig,index},span)}else{orig};
                    let mut xyz=Vec::new();
                    for index in 0..4 {
                        let e=exprs.append(E::AccessIndex{base:pos,index},span);
                        xyz.push(if index==1{exprs.append(E::Unary{op:naga::UnaryOperator::Negate,expr:e},span)}else{e});
                    }
                    let flipped=exprs.append(E::Compose{ty:pos_ty,components:xyz},span);
                    let last=if let Some(p)=member{
                        let components=(0..members as u32).map(|index|if index==p{flipped}else{exprs.append(E::AccessIndex{base:orig,index},span)}).collect();
                        exprs.append(E::Compose{ty,components},span)
                    }else{flipped};
                    let start=exprs.iter().nth(first).ok_or("vertex expression missing")?.0;
                    result.push(S::Emit(naga::Range::new_from_bounds(start,last)),span);
                    *value=Some(last);
                },
                _=>{}
            }
            result.push(stmt,span);
        }
        *block=result;
        Ok(())
    }
    patch(&mut ep.function.body,&mut ep.function.expressions,ty,position_ty,member,members)
}


// Naga 30's HLSL writer prints scalar F32 literals as unsuffixed decimal
// tokens. DXC can then infer double for a nested expression (notably a
// select with two literal branches), even though validated Naga IR is f32.
// Keep the type explicit in IR: named constants emit static const float
// declarations and references, rather than an untyped HLSL literal token.
// This changes no shader value, resource layout, expression evaluation order,
// or non-DXIL backend. The final validation runs after this transform.
fn preserve_f32_literals(module: &mut Module) -> Result<(), String> {
    use naga::{Constant, Expression as E, Literal, Scalar, Type, TypeInner};
    use std::collections::BTreeMap;

    let ty = module.types.insert(Type { name: None, inner: TypeInner::Scalar(Scalar::F32) }, naga::Span::UNDEFINED);
    let mut interned: BTreeMap<u32, naga::Handle<Constant>> = BTreeMap::new();
    let functions = module.functions.iter_mut().map(|(_, f)| f)
        .chain(module.entry_points.iter_mut().map(|e| &mut e.function));
    for f in functions {
        for (_, expr) in f.expressions.iter_mut() {
            let value = match *expr {
                E::Literal(Literal::F32(v)) => v,
                E::Constant(id) => {
                    let c = &module.constants[id];
                    // A named scalar already has an explicit HLSL type.
                    // Anonymous scalar constants with literal initializers
                    // otherwise inline exactly the problematic token.
                    if c.name.is_some() || !matches!(module.types[c.ty].inner, TypeInner::Scalar(Scalar::F32)) {
                        continue;
                    }
                    match module.global_expressions[c.init] {
                        E::Literal(Literal::F32(v)) => v,
                        _ => continue,
                    }
                }
                _ => continue,
            };
            if !value.is_finite() { return Err("non-finite F32 literal in DXIL shader IR".into()); }
            let bits = value.to_bits();
            let id = *interned.entry(bits).or_insert_with(|| {
                let init = module.global_expressions.append(E::Literal(Literal::F32(value)), naga::Span::UNDEFINED);
                // Naga's name allocator guarantees escaping/uniqueness.
                // Distinct raw bits, including +0 and -0, never alias.
                module.constants.append(Constant { name: Some(format!("hue_literal_f32_{bits:08x}")), ty, init }, naga::Span::UNDEFINED)
            });
            // Only function expression uses change; no existing global
            // initializer references a later appended constant.
            *expr = E::Constant(id);
        }
    }
    Ok(())
}

// Keep the validated source and reflected packet together; there is no
// second source read between layout reflection and native-stage compilation.
fn emit_hlsl(program:&Graphics)->Result<Vec<(&'static str,String)>,String>{
    use naga::back::hlsl;
    let src=&program.lowered.fallback;
    let mut module:Module=parse_module(src).map_err(|e|e.to_string())?;
    if super::is_depth_only(&module)!=program.native.depth_only{
        return Err("D3D12 reflected graphics class differs from native fragment".into());
    }
    optimize::specialize(&mut module);
    if super::is_depth_only(&module)!=program.native.depth_only{
        return Err("D3D12 specialization changed the graphics output class".into());
    }
    let mut opts=hlsl::Options{
        shader_model:hlsl::ShaderModel::V6_6,
        fake_missing_bindings:false,
        immediates_target:Some(hlsl::BindTarget{space:0,register:0,..Default::default()}),
        ..Default::default()
    };
    for (_,global) in module.global_variables.iter() {
        if let Some(binding)=global.binding {
            let ty=&module.types[global.ty].inner;
            let sampler=matches!(ty,naga::TypeInner::Sampler{..});
            let buffer=matches!(global.space,naga::AddressSpace::Storage{..});
            let space=if sampler{3}else if buffer{1}else{2};
            opts.binding_map.insert(binding,hlsl::BindTarget{space,register:binding.binding,..Default::default()});
            if sampler {
                opts.sampler_buffer_binding_map.insert(hlsl::SamplerIndexBufferKey{group:binding.group},hlsl::BindTarget{space:4,register:0,..Default::default()});
            }
        }
    }
    let entries:Vec<_>=module.entry_points.iter().map(|e|(e.stage,e.name.clone())).collect();
    let mut result=Vec::new();
    for (stage,name) in entries {
        let stage_name=match stage{
            ShaderStage::Vertex=>"vs",
            ShaderStage::Fragment=>"ps",
            _=>return Err("D3D12 graphics artifacts currently require vertex and fragment entries".into())
        };
        let mut m=module.clone();
        m.entry_points.retain(|e|e.stage==stage&&e.name==name);
        m.entry_points[0].name="main".into();
        if stage==ShaderStage::Vertex{normalize_vertex_y(&mut m)?;}
        compact(&mut m,KeepUnused::No);
        preserve_f32_literals(&mut m)?;
        let info=checked(&m,src).map_err(|e|e.to_string())?;
        let mut source=String::new();
        let pipeline=hlsl::PipelineOptions{entry_point:Some((stage,"main".into()))};
        let mut writer=hlsl::Writer::new(&mut source,&opts,&pipeline);
        let _=writer.write(&m,&info,None).map_err(|e|e.to_string())?;
        let source=descriptor_tables(&source,&m,&program.lowered.bindings)?;
        result.push((stage_name,source));
    }
    if result.len()!=2 || !result.iter().any(|(stage,_)|*stage=="vs") || !result.iter().any(|(stage,_)|*stage=="ps"){
        return Err("D3D12 artifact must have exactly one vertex and one fragment stage".into());
    }
    result.sort_by_key(|(stage,_)|if *stage=="vs"{0}else{1});
    Ok(result)
}

pub(super) fn checked_container(bytes:&[u8])->bool{
    let word=|at:usize|bytes.get(at..at.checked_add(4)?).map(|v|u32::from_le_bytes(v.try_into().unwrap()) as usize);
    if bytes.len()<32||bytes.len()>8*1024*1024||bytes.get(..4)!=Some(b"DXBC")
       ||word(24)!=Some(bytes.len()){return false;}
    let Some(count)=word(28)else{return false;};
    let Some(header)=count.checked_mul(4).and_then(|x|x.checked_add(32))else{return false;};
    if count==0||header>bytes.len(){return false;}
    let mut ranges=Vec::new();
    let mut dxil=0usize;
    for i in 0..count{
        let Some(offset)=word(32+4*i)else{return false;};
        let Some(data)=offset.checked_add(8)else{return false;};
        let Some(size)=word(offset.saturating_add(4))else{return false;};
        let Some(end)=data.checked_add(size)else{return false;};
        if offset<header||end>bytes.len()||ranges.iter().any(|(a,b)|offset<*b&&*a<end){return false;}
        if bytes.get(offset..offset+4)==Some(b"DXIL"){dxil+=1;if size<24{return false;}}
        ranges.push((offset,end));
    }
    dxil==1
}

/// Build-time native D3D12 bytecode with the canonical HueSL draw layout.
/// The caller chooses an explicit installed DXC; never load or compile HLSL
/// at game runtime. Outputs are published only after all stages validate.
pub fn dxil_artifact(path:&Path,root:&Path,out:&Path,dxc:&Path)->Result<Value,String>{
    publish_dxil(path,root,Some(out),dxc,false,false).map(|(report,_)|report)
}

/// Emit an ordinary typed Hue module containing native shader bytecode and the
/// same reflection/Draw interface as the Vulkan import. No runtime compiler.
pub fn dxil_module(path:&Path,root:&Path,out:&Path,dxc:&Path)->Result<Value,String>{
    publish_dxil(path,root,Some(out),dxc,true,false).map(|(report,_)|report)
}

pub fn dxil_artifact_reachable_draw(path:&Path,root:&Path,out:&Path,dxc:&Path)->Result<Value,String>{
    publish_dxil(path,root,Some(out),dxc,false,true).map(|(report,_)|report)
}
pub fn dxil_module_reachable_draw(path:&Path,root:&Path,out:&Path,dxc:&Path)->Result<Value,String>{
    publish_dxil(path,root,Some(out),dxc,true,true).map(|(report,_)|report)
}

fn module_source(g:&Graphics,stages:&[Vec<u8>])->Result<String,String>{
    let mut out=String::from("use std::render::AutoBind;\n");
    writeln!(out,"pub fn layout_id() -> u64 {{ {} }}",g.layout_id).unwrap();
    let mut counts=[0usize;2];
    for (index,stage) in ["vertex","fragment"].into_iter().enumerate(){
        let bytes=&stages[index];
        if bytes.len()%4!=0{return Err("DXIL bytecode is not word-aligned".into());}
        let words:Vec<u32>=bytes.chunks_exact(4).map(|v|u32::from_le_bytes(v.try_into().unwrap())).collect();
        counts[index]=words.len();
        let stage=if g.native.depth_only{if stage=="vertex" {"depth_vertex"} else {"depth_fragment"}}else{stage};
        super::emit_words(&mut out,stage,"dxil",&words);
    }
    let count=g.lowered.bindings.len();
    // `emit_draw` only borrows the canonical layout. Reuse it for D3D12 and SPIR-V.
    super::emit_draw(&mut out,&g.lowered,&g.values);
    if g.native.depth_only {
        writeln!(out,"pub struct DepthProgram {{\n    pub depth_vertex_dxil: [u32; {}],\n    pub depth_fragment_dxil: [u32; {}],\n    pub bindings: [AutoBind; {count}],\n    pub draw_size: u32,\n}}",counts[0],counts[1]).unwrap();
        out.push_str("pub fn program() -> DepthProgram { DepthProgram { depth_vertex_dxil: depth_vertex_dxil(), depth_fragment_dxil: depth_fragment_dxil(), bindings: bindings(), draw_size: draw_size() } }\n");
        if out.len()>16*1024*1024{return Err("D3D12 shader module exceeds 16 MiB".into());}
        return Ok(out);
    }
    writeln!(out,"pub struct Program {{\n    pub vertex_dxil: [u32; {}],\n    pub fragment_dxil: [u32; {}],\n    pub bindings: [AutoBind; {count}],\n    pub draw_size: u32,\n}}",counts[0],counts[1]).unwrap();
    out.push_str("pub fn program() -> Program { Program { vertex_dxil: vertex_dxil(), fragment_dxil: fragment_dxil(), bindings: bindings(), draw_size: draw_size() } }\n");
    if out.len()>16*1024*1024{return Err("D3D12 shader module exceeds 16 MiB".into());}
    Ok(out)
}

/// Compiled in-memory import. DXC writes only its transient stage files.
pub(super) fn imported_module(path:&Path,root:&Path,dxc:&Path,source:&str,identity:&str,companions:&std::collections::BTreeMap<&'static str,String>)->Result<String,String>{
    let (report,generated)=publish_dxil(path,root,None,dxc,true,false)?;
    if report["source_graph_blake3"]!=blake3::hash(source.as_bytes()).to_hex().as_str()
        || report["dxc_blake3"]!=identity || report["dxc_companions_blake3"]!=json!(companions){
        return Err("shader graph or DXC toolchain changed during module discovery".into());
    }
    generated.ok_or("missing generated shader module".into())
}

pub(super) fn tool_identity(dxc:&Path)->Result<(String,std::collections::BTreeMap<&'static str,String>),String>{
    if !dxc.is_absolute()||!dxc.is_file(){return Err("explicit absolute path to DXC required".into());}
    let fail=|e:std::io::Error|e.to_string();
    let identity=blake3::hash(&fs::read(dxc).map_err(fail)?).to_hex().to_string();
    let companions=["dxcompiler.dll","dxil.dll"].into_iter().filter_map(|name|{
        let p=dxc.parent()?.join(name);
        if !p.is_file(){return None;}
        Some(fs::read(p).map(|b|(name,blake3::hash(&b).to_hex().to_string())))
    }).collect::<Result<std::collections::BTreeMap<_,_>,_>>().map_err(fail)?;
    if cfg!(windows) && companions.len()!=2 { return Err("DXC must be accompanied by dxcompiler.dll and dxil.dll in its SDK directory".into()); }
    Ok((identity,companions))
}

fn publish_dxil(path:&Path,root:&Path,out:Option<&Path>,dxc:&Path,module:bool,reachable:bool)->Result<(Value,Option<String>),String>{
    use std::io::Write as _;
    let fail=|e:std::io::Error|e.to_string();
    let ext=if module{"hue"}else{"hdx"};
    if let Some(out)=out && out.extension().is_none_or(|x|x!=ext&&(module||x!="hcr")){return Err(format!("D3D12 output must have .{ext} extension (resident compute: .hcr)"));}
    let (identity,companions)=tool_identity(dxc)?;
    let composed=modules::compose(path,root).map_err(|e|e.to_string())?;
    let graph=blake3::hash(composed.text.as_bytes()).to_hex().to_string();
    let specialized=constants::specialize(composed).map_err(|e|e.to_string())?;
    if let Some(kernel)=super::compute::lower(&specialized).map_err(|e|e.to_string())?{
        if reachable{return Err("reachable draw reflection requires graphics".into());}
        return match kernel {
            super::compute::LoweredCompute::Map(kernel)=>{
                if !module&&out.is_some_and(|p|p.extension().is_none_or(|x|x!="hdx")){return Err("D3D12 fixed compute output must have .hdx extension".into());}
                compute_native::publish(kernel,path,root,out,dxc,module,graph,identity,companions)
            }
            super::compute::LoweredCompute::Resident(kernel)=>{
                if !module&&out.is_some_and(|p|p.extension().is_none_or(|x|x!="hcr")){return Err("D3D12 resident compute output must have .hcr extension".into());}
                resident_native::publish(kernel,&specialized,path,root,out,dxc,module,graph,identity,companions)
            }
        };
    }
    if !module&&out.is_some_and(|p|p.extension().is_none_or(|x|x!="hdx")){return Err("D3D12 graphics output must have .hdx extension".into());}
    let g=graphics_with_reachable_draw(specialized,reachable).map_err(|e|e.to_string())?;
    if g.native.mesh.is_some(){return Err("D3D12 mesh shaders are not yet supported; use a vertex entry".into());}
    let hlsl=emit_hlsl(&g)?;
    let temp=std::env::temp_dir();
    let parent=out.map(|o|o.parent().filter(|p|!p.as_os_str().is_empty()).unwrap_or(Path::new("."))).unwrap_or(&temp);
    fs::create_dir_all(parent).map_err(fail)?;
    let nonce=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e|e.to_string())?.as_nanos();
    let work=parent.join(format!(".hue-dxil-{}-{nonce}",std::process::id()));
    fs::create_dir(&work).map_err(fail)?;
    let compiled=(||->Result<(Value,Option<String>),String>{
        let mut stages=Vec::new();
        let mut reports=Vec::new();
        for (stage,source) in hlsl {
            let source_path=work.join(format!("{stage}.hlsl"));
            fs::write(&source_path,source).map_err(fail)?;
            let code=work.join(format!("{stage}.dxil"));
            let profile=format!("{stage}_6_0");
            let result=Command::new(dxc).args(["-T",&profile,"-E","main","-O3","-Fo"]).arg(&code).arg(&source_path).output().map_err(fail)?;
            if !result.status.success(){return Err(format!("DXC {stage} failed: {}",String::from_utf8_lossy(&result.stderr)));}
            let bytes=fs::read(&code).map_err(fail)?;
            if !checked_container(&bytes){return Err(format!("DXC returned an invalid or oversized {stage} container"));}
            reports.push(json!({"stage":stage,"profile":profile,"bytes":bytes.len(),"blake3":blake3::hash(&bytes).to_hex().to_string()}));
            stages.push(bytes);
        }
        // An editor may supersede the input while DXC is running. Never publish
        // an obsolete artifact as if it corresponded to the current graph.
        let current=modules::compose(path,root).map_err(|e|e.to_string())?;
        if blake3::hash(current.text.as_bytes()).to_hex().to_string()!=graph{
            return Err("shader import graph changed during compilation".into());
        }
        let mut words=vec![if g.native.depth_only {0x31444448u32} else {0x31584448u32},g.layout_id as u32,(g.layout_id>>32) as u32,(g.lowered.bindings.len()+g.values.words.len()) as u32*4,g.lowered.bindings.len() as u32,stages[0].len() as u32,stages[1].len() as u32,1];
        for b in &g.lowered.bindings{words.extend([b.offset,b.slot.into(),b.kind.into()]);}
        let mut bytes:Vec<u8>=words.iter().flat_map(|w|w.to_le_bytes()).collect();
        for code in &stages{bytes.extend_from_slice(code);}
        if bytes.len()>16*1024*1024{return Err("D3D12 shader output exceeds 16 MiB".into());}
        let mut report=json!({"kind":"graphics","backend":"d3d12","artifact":if g.native.depth_only {"HDD1"} else {"HDX1"},"layout_id":format!("{:016x}",g.layout_id),"draw_bytes":words[3],"source_graph_blake3":graph,"dxc_blake3":identity,"dxc_companions_blake3":companions,"flags":["-O3"],"clip_space":"huesl-vulkan-positive-viewport","resource_abi":"sm60_table_4096_4096_2048_v1","resources":g.lowered.bindings.iter().map(|b|json!({"name":b.name,"offset":b.offset,"slot":b.slot,"kind":b.kind})).collect::<Vec<_>>(),"stages":reports});
        if g.native.depth_only {report["graphics_class"]=json!("depth_only");}
        if reachable {report["draw_reflection"]=json!("entry_reachable_v1");}
        // The SDK executable and companion libraries are part of the artifact identity.
        if tool_identity(dxc)?!=(identity,companions){return Err("DXC toolchain changed during compilation".into());}
        let generated=if module{report["artifact"]=json!("Hue module");Some(module_source(&g,&stages)?)}else{None};
        let Some(out)=out else{return Ok((report,generated));};
        let bytes=generated.as_ref().map_or(bytes.as_slice(),|s|s.as_bytes());
        let tmp=work.join("artifact.hdx");
        let mut f=fs::File::create_new(&tmp).map_err(fail)?;
        f.write_all(bytes).map_err(fail)?;
        f.sync_all().map_err(fail)?;
        drop(f);
        fs::rename(&tmp,out).map_err(fail)?;
        Ok((report,generated))
    })();
    for name in ["vs.hlsl","ps.hlsl","vs.dxil","ps.dxil","artifact.hdx"]{let _=fs::remove_file(work.join(name));}
    let _=fs::remove_dir(&work);
    compiled
}

#[cfg(test)]
mod tests {
    use super::{checked_container,preserve_f32_literals};
    #[test]
    fn typed_f32_literals_stay_named_and_exact_in_stage_ir() {
        use naga::{Expression as E, Literal, TypeInner, Scalar, Constant, Span};
        // Name collision, duplicate literals, signed zero, subnormal,
        // explicit/runtime integer, a nested helper and dynamic select.
        let source = r#"
const hue_literal_f32_3f000000: f32 = 2.0;
fn helper(x:f32)->f32 { return x + 0.5; }
@fragment fn main(@location(0) mode:f32)->@location(0) vec4f {
    let phase = select(0.0,-0.0,mode>0.0);
    let tiny = select(1.0e-45,1.17549435e-38,mode<1.0);
    let value = sin(helper(mode)+select(0.5,3.14159, i32(mode)==66));
    return vec4f(value,phase,tiny,hue_literal_f32_3f000000);
}
"#;
        let mut m=naga::front::wgsl::parse_str(source).unwrap();
        super::optimize::specialize(&mut m);
        // Include an anonymous scalar constant in an existing runtime literal
        // position; Naga's IR constant handles are global, not local.
        let ty=m.types.insert(naga::Type{name:None,inner:TypeInner::Scalar(Scalar::F32)},Span::UNDEFINED);
        let helper=m.functions.iter_mut().next().unwrap().1;
        let expr=helper.expressions.iter_mut().find(|(_,e)|matches!(e,E::Literal(Literal::F32(v)) if *v==0.5)).unwrap().1;
        let init=m.global_expressions.append(E::Literal(Literal::F32(0.5)),Span::UNDEFINED);
        let id=m.constants.append(Constant{name:None,ty,init},Span::UNDEFINED);
        *expr=E::Constant(id);
        let original=m.constants.len();
        preserve_f32_literals(&mut m).unwrap();
        let literals=m.constants.iter().skip(original).map(|(_,c)|{
            assert!(c.name.is_some());
            assert!(matches!(m.types[c.ty].inner,TypeInner::Scalar(Scalar::F32)));
            let E::Literal(Literal::F32(v))=m.global_expressions[c.init] else {panic!("expected scalar initializer")};
            v.to_bits()
        }).collect::<std::collections::BTreeSet<_>>();
        for v in [0.5f32,0.0,-0.0,1.0e-45,1.17549435e-38,3.14159]{
            assert!(literals.contains(&v.to_bits()),"missing {v:?}: {literals:?}");
        }
        assert_eq!(literals.len(),m.constants.len()-original);
        for f in m.functions.iter().map(|(_,f)|f).chain(m.entry_points.iter().map(|e|&e.function)){
            assert!(!f.expressions.iter().any(|(_,e)|matches!(e,E::Literal(Literal::F32(_)))));
        }
        assert!(m.entry_points[0].function.expressions.iter().any(|(_,e)|matches!(e,E::Literal(Literal::I32(66)))));
        let info=naga::valid::Validator::new(naga::valid::ValidationFlags::all(),naga::valid::Capabilities::all()).validate(&m).unwrap();
        let opts=naga::back::hlsl::Options::default();
        let pipeline=naga::back::hlsl::PipelineOptions{entry_point:Some((naga::ShaderStage::Fragment,"main".into()))};
        let mut hlsl=String::new();
        naga::back::hlsl::Writer::new(&mut hlsl,&opts,&pipeline).write(&m,&info,None).unwrap();
        assert!(hlsl.contains("static const float hue_literal_f32_3f000000"),"{hlsl}");
        assert!(hlsl.contains("static const float hue_literal_f32_80000000"),"{hlsl}");
        assert!(hlsl.contains("sin(")&&!hlsl.contains("? 3.14159 :"),"{hlsl}");
    }

    #[test]
    fn emitted_binding_coordinates_reject_malformed_or_ambiguous_declarations() {
        use super::{descriptor_tables,Binding};
        let module=naga::front::wgsl::parse_str(r#"
            @group(0) @binding(0) var<storage,read> raw_buffer:array<vec4<f32>>;
            @group(0) @binding(1) var raw_texture:texture_2d<f32>;
            @group(0) @binding(2) var raw_sampler:sampler;
        "#).unwrap();
        let bindings=||vec![Binding{name:"raw_buffer".into(),offset:0,slot:0,kind:0},Binding{name:"raw_texture".into(),offset:4,slot:1,kind:1},Binding{name:"raw_sampler".into(),offset:8,slot:2,kind:2}];
        let actual=r#"ByteAddressBuffer buffer_0_ : register(t0, space1);
Texture2D<float4> tex_0_1 : register(t1, space2);
SamplerState nagaSamplerHeap[2048]: register(s0, space0);
SamplerComparisonState nagaComparisonSamplerHeap[2048]: register(s0, space1);
StructuredBuffer<uint> nagaGroup0SamplerIndexArray : register(t0, space4);
static const SamplerState samp_0_ = nagaSamplerHeap[nagaGroup0SamplerIndexArray[2]];
float4 use_values() { return tex_0_1.Sample(samp_0_, float2(0.5,0.5)) + asfloat(buffer_0_.Load4(0)); }
"#;
        let rewritten=descriptor_tables(actual,&module,&bindings()).unwrap();
        assert!(rewritten.contains("#define buffer_0_ _hue_buffers[(_hue_slot_0 & 4095u)]"));
        assert!(rewritten.contains("#define tex_0_1 _hue_textures[(_hue_slot_1 & 4095u)]"));
        assert!(rewritten.contains("#define samp_0_ _hue_samplers[(_hue_slot_2 & 4095u)]"));
        assert!(!rewritten.contains("raw_texture")&&!rewritten.contains("nagaSamplerHeap"));
        for changed in [
            actual.replace("register(t1, space2)","register(t7, space2)"),
            actual.replace("register(t1, space2)","register(t1, space1)"),
            actual.replace("Texture2D<float4> tex_0_1", "Texture2D<int4> tex_0_1"),
            actual.replace("tex_0_1 :", "bad.name :"),
            actual.replace("tex_0_1 :", "7texture :"),
            actual.replace("tex_0_1 :", "buffer_0_ :"),
            actual.replace("tex_0_1 :", "_hue_textures :"),
            actual.replace("tex_0_1 :", "field_1_ :"),
            actual.replace("nagaGroup0SamplerIndexArray[2]", "nagaGroup0SamplerIndexArray[3]"),
            actual.replace("nagaSamplerHeap[2048]", "nagaSamplerHeap[1024]"),
            format!("{actual}Texture2D<float4> second : register(t1, space2);\n"),
            format!("{actual}Texture2D<float4> extra : register(t9, space2);\n"),
            format!("{actual}uint _hue_textures=1;\n"),
        ] {assert!(descriptor_tables(&changed,&module,&bindings()).is_err(),"accepted {changed}");}
        let mut wrong=bindings();wrong[1].offset=8;assert!(descriptor_tables(actual,&module,&wrong).is_err());
        let mut wrong=bindings();wrong[1].kind=0;assert!(descriptor_tables(actual,&module,&wrong).is_err());
        let mut wrong=bindings();wrong.push(Binding{name:"duplicate".into(),offset:4,slot:1,kind:1});assert!(descriptor_tables(actual,&module,&wrong).is_err());
        let mut duplicate=module.clone();duplicate.global_variables.iter_mut().nth(2).unwrap().1.binding=Some(naga::ResourceBinding{group:0,binding:1});
        assert!(descriptor_tables(actual,&duplicate,&bindings()).is_err());
        let mut wrong_group=module;wrong_group.global_variables.iter_mut().next().unwrap().1.binding=Some(naga::ResourceBinding{group:1,binding:0});
        assert!(descriptor_tables(actual,&wrong_group,&bindings()).is_err());
    }

    #[test]
    fn real_naga_hlsl_uses_emitted_names_for_numeric_underscore_and_colliding_resources() {
        let source=super::super::Source::file("binding_names.huesl".into(),include_str!("../../../../tests/fixtures/d3d12/binding_names.huesl").into());
        let g=super::super::graphics(source).unwrap();
        assert_eq!(g.lowered.bindings.iter().map(|b|(b.name.as_str(),b.slot,b.kind)).collect::<Vec<_>>(),[("tex_0",0,1),("tex_0_",1,2),("custom__data_",2,0),("Texture2D",3,1)]);
        let code=super::emit_hlsl(&g).unwrap();let ps=&code.iter().find(|(stage,_)|*stage=="ps").unwrap().1;
        assert!(ps.contains("#define tex_0_ _hue_textures[")||ps.contains("#define tex_0_1 _hue_textures["),"{ps}");
        assert!(ps.contains("#define custom_data _hue_buffers["),"{ps}");
        assert!(ps.contains("#define Texture2D_ _hue_textures["),"{ps}");
        let names:std::collections::BTreeSet<_>=ps.lines().filter_map(|l|l.strip_prefix("#define ")).filter_map(|l|l.split_once(' ')).map(|(name,_)|name).collect();
        assert_eq!(names.len(),4,"{ps}");
        assert!(!ps.contains("nagaSamplerHeap"));
    }

    fn container()->Vec<u8>{
        let mut data=vec![0u8;68];
        data[..4].copy_from_slice(b"DXBC");
        data[24..28].copy_from_slice(&68u32.to_le_bytes());
        data[28..32].copy_from_slice(&1u32.to_le_bytes());
        data[32..36].copy_from_slice(&36u32.to_le_bytes());
        data[36..40].copy_from_slice(b"DXIL");
        data[40..44].copy_from_slice(&24u32.to_le_bytes());
        data
    }
    #[test]
    fn rejects_truncated_duplicate_overlapping_and_non_dxil_containers(){
        let valid=container();assert!(checked_container(&valid));
        let mut malformed=valid.clone();malformed[24..28].copy_from_slice(&67u32.to_le_bytes());assert!(!checked_container(&malformed));
        let mut malformed=valid.clone();malformed[32..36].copy_from_slice(&0u32.to_le_bytes());assert!(!checked_container(&malformed));
        let mut malformed=valid.clone();malformed[40..44].copy_from_slice(&100u32.to_le_bytes());assert!(!checked_container(&malformed));
        let mut malformed=valid.clone();malformed[36..40].copy_from_slice(b"STAT");assert!(!checked_container(&malformed));
        let mut malformed=valid.clone();malformed[28..32].copy_from_slice(&2u32.to_le_bytes());assert!(!checked_container(&malformed));
        assert!(!checked_container(&valid[..36]));
    }
}
