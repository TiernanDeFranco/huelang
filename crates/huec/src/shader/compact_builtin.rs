//! Sealed indexed-compaction primitive. This is not an extension of the
//! user-authored resident proof profile. No caller supplies kernel source.
use super::{checked,write_stage,ShaderBackend,Source};
use naga::{AddressSpace,ArraySize,Binding,BuiltIn,Module,Scalar,ShaderStage,StorageAccess,TypeInner,back::hlsl};
use serde_json::{Value,json};
use std::{collections::BTreeMap,fmt::Write as _,fs,path::PathBuf,process::Command};

const TILE:u32=256;
const CAPACITY:u32=TILE*TILE;
const PARAM_WORDS:u32=5;
const MAGIC:u32=0x3150_4348; // HCP1 (internal, provider-owned)
const STAGES:[Stage;3]=[Stage::Count,Stage::Scan,Stage::Scatter];
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum Stage {Count,Scan,Scatter}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Resource {slot:u32,write:bool,len:Option<u32>}
const COUNT:&[Resource]=&[Resource{slot:0,write:false,len:None},Resource{slot:1,write:true,len:Some(TILE)}];
const SCAN:&[Resource]=&[Resource{slot:1,write:false,len:Some(TILE)},Resource{slot:2,write:true,len:Some(TILE)},Resource{slot:4,write:true,len:Some(5)}];
const SCATTER:&[Resource]=&[Resource{slot:0,write:false,len:None},Resource{slot:2,write:false,len:Some(TILE)},Resource{slot:3,write:true,len:None}];
impl Stage {
    fn name(self)->&'static str{match self{Self::Count=>"count",Self::Scan=>"scan",Self::Scatter=>"scatter"}}
    fn resources(self)->&'static [Resource]{match self{Self::Count=>COUNT,Self::Scan=>SCAN,Self::Scatter=>SCATTER}}
}
const PARAMS:&str=r#"
struct Params { count:u32, groups:u32, index_count:u32, first_index:u32, base_vertex:i32, }
var<immediate> params:Params;
var<workgroup> prefix:array<u32,256>;
"#;

// Fixed reduction and inclusive scan recurrences. Every lane participates
// in every barrier; no divergent early return, no arbitrary loops/atomics.
// The host clamps N<=capacity<=65536 and dispatches ceil(N/256) groups.
fn scan_steps(s:&mut String){
    for step in [1,2,4,8,16,32,64,128]{
        writeln!(s,"var add_{step}=0u; if lane >= {step}u {{ add_{step}=prefix[lane-{step}u]; }}").unwrap();
        writeln!(s,"workgroupBarrier(); prefix[lane]=prefix[lane]+add_{step}; workgroupBarrier();").unwrap();
    }
}
fn source(stage:Stage)->String{
    let mut s=String::from(PARAMS);
    match stage {
        Stage::Count=>{
            s.push_str(r#"
@group(0) @binding(0) var<storage,read> mask:array<u32>;
@group(0) @binding(1) var<storage,read_write> counts:array<u32,256>;
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) tile:vec3u,@builtin(local_invocation_index) lane:u32) {
    let i=tile.x*256u+lane; var flag=0u;
    if i < params.count { flag=select(0u,1u,mask[i]!=0u); }
    prefix[lane]=flag; workgroupBarrier();
"#);
            for step in [128,64,32,16,8,4,2,1]{writeln!(s,"if lane < {step}u {{ prefix[lane]=prefix[lane]+prefix[lane+{step}u]; }} workgroupBarrier();").unwrap();}
            s.push_str("if lane==0u { counts[tile.x]=prefix[0]; }\n}\n");
        }
        Stage::Scan=>{
            s.push_str(r#"
@group(0) @binding(1) var<storage,read> counts:array<u32,256>;
@group(0) @binding(2) var<storage,read_write> offsets:array<u32,256>;
@group(0) @binding(4) var<storage,read_write> indirect_args:array<u32,5>;
@compute @workgroup_size(256)
fn main(@builtin(local_invocation_index) lane:u32) {
    var own=0u;
    if lane < params.groups { own=counts[lane]; }
    prefix[lane]=own; workgroupBarrier();
"#);
            scan_steps(&mut s);
            s.push_str(r#"
    if lane < params.groups { offsets[lane]=prefix[lane]-own; }
    // This stage is always dispatched once, even for N=0. All five words
    // are overwritten every time; no previous frame's instance count survives.
    if lane==255u {
        indirect_args[0]=params.index_count;
        indirect_args[1]=prefix[lane];
        indirect_args[2]=params.first_index;
        indirect_args[3]=bitcast<u32>(params.base_vertex);
        indirect_args[4]=0u;
    }
}
"#);
        }
        Stage::Scatter=>{
            s.push_str(r#"
@group(0) @binding(0) var<storage,read> mask:array<u32>;
@group(0) @binding(2) var<storage,read> offsets:array<u32,256>;
@group(0) @binding(3) var<storage,read_write> visible_ids:array<u32>;
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) tile:vec3u,@builtin(local_invocation_index) lane:u32) {
    let i=tile.x*256u+lane; var flag=0u;
    if i < params.count { flag=select(0u,1u,mask[i]!=0u); }
    prefix[lane]=flag; workgroupBarrier();
"#);
            scan_steps(&mut s);
            // Only marked lanes write. prefix[lane]-1 is the exclusive rank
            // for a marked lane, and offsets[tile] is the preceding tile sum.
            s.push_str("if flag!=0u { visible_ids[offsets[tile.x]+prefix[lane]-1u]=i; }\n}\n");
        }
    }
    s
}
fn array_u32(m:&Module,ty:naga::Handle<naga::Type>,len:Option<u32>)->bool{
    matches!(m.types[ty].inner,TypeInner::Array{base,size,stride:4}
        if matches!(m.types[base].inner,TypeInner::Scalar(Scalar::U32))&&match(size,len){(ArraySize::Dynamic,None)=>true,(ArraySize::Constant(n),Some(v))=>n.get()==v,_=>false})
}
// Independently pin the typed stage interface and fixed shared-memory
// footprint. The algorithm proof applies only to source(stage), which is
// generated internally; arbitrary supplied IR with this shape is not trusted.
fn typed_interface(stage:Stage,m:&Module)->bool{
    if m.entry_points.len()!=1||!m.overrides.is_empty()||!m.functions.is_empty(){return false;}
    let ep=&m.entry_points[0];if ep.stage!=ShaderStage::Compute||ep.name!="main"||ep.workgroup_size!=[TILE,1,1]||ep.workgroup_size_overrides.is_some()||ep.function.result.is_some(){return false;}
    let expected=if stage==Stage::Scan{vec![BuiltIn::LocalInvocationIndex]}else{vec![BuiltIn::WorkGroupId,BuiltIn::LocalInvocationIndex]};
    if ep.function.arguments.len()!=expected.len(){return false;}
    for (a,b) in ep.function.arguments.iter().zip(expected){
        if a.binding!=Some(Binding::BuiltIn(b))||match b{BuiltIn::LocalInvocationIndex=>!matches!(m.types[a.ty].inner,TypeInner::Scalar(Scalar::U32)),BuiltIn::WorkGroupId=>!matches!(m.types[a.ty].inner,TypeInner::Vector{size:naga::VectorSize::Tri,scalar:Scalar::U32}),_=>true}{return false;}
    }
    let (mut seen,mut shared,mut params)=(0u32,false,false);
    for (_,g) in m.global_variables.iter(){match (g.space,g.binding){
        (AddressSpace::Storage{access},Some(b)) if b.group==0=>{
            let Some(r)=stage.resources().iter().find(|r|r.slot==b.binding)else{return false;};let bit=1<<r.slot;
            let expected=if r.write{StorageAccess::LOAD|StorageAccess::STORE}else{StorageAccess::LOAD};
            if seen&bit!=0||access!=expected||!array_u32(m,g.ty,r.len){return false;}seen|=bit;
        }
        (AddressSpace::WorkGroup,None)=>{if shared||!array_u32(m,g.ty,Some(TILE)){return false;}shared=true;}
        (AddressSpace::Immediate,None)=>{
            if params{return false;}params=true;
            let TypeInner::Struct{members,span:20}=&m.types[g.ty].inner else{return false;};
            let names=["count","groups","index_count","first_index","base_vertex"];
            if members.len()!=names.len(){return false;}
            for (i,a) in members.iter().enumerate(){let t=if i==4{Scalar::I32}else{Scalar::U32};if a.name.as_deref()!=Some(names[i])||a.binding.is_some()||a.offset!=i as u32*4||!matches!(m.types[a.ty].inner,TypeInner::Scalar(v) if v==t){return false;}}
        }
        _=>return false,
    }}
    shared&&params&&seen==stage.resources().iter().fold(0,|mask,r|mask|1<<r.slot)
}
fn module(stage:Stage)->Result<(Source,Module),String>{
    let source=Source::file(format!("builtin-indexed-compaction-{}.wgsl",stage.name()).into(),source(stage));
    let m=naga::front::wgsl::parse_str(&source.text).map_err(|e|e.emit_to_string(&source.text))?;
    checked(&m,&source).map_err(|e|e.to_string())?;
    if !typed_interface(stage,&m){return Err("sealed indexed compaction typed interface mismatch".into());}
    Ok((source,m))
}
fn emit_hlsl(stage:Stage,source:&Source,m:&Module)->Result<String,String>{
    if !typed_interface(stage,m){return Err("sealed indexed compaction typed interface mismatch".into());}
    let mut opts=hlsl::Options{shader_model:hlsl::ShaderModel::V6_0,fake_missing_bindings:false,
        immediates_target:Some(hlsl::BindTarget{space:0,register:0,..Default::default()}),..Default::default()};
    for (_,g) in m.global_variables.iter(){if let Some(b)=g.binding{opts.binding_map.insert(b,hlsl::BindTarget{space:0,register:b.binding,restrict_indexing:true,..Default::default()});}}
    let info=checked(m,source).map_err(|e|e.to_string())?;let pipeline=hlsl::PipelineOptions{entry_point:Some((ShaderStage::Compute,"main".into()))};let mut text=String::new();
    hlsl::Writer::new(&mut text,&opts,&pipeline).write(m,&info,None).map_err(|e|e.to_string())?;Ok(text)
}
fn word(bytes:&[u8],at:usize)->Option<u32>{Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))}
// Actual DXIL and exact stage-specific PSV descriptors, not just the expected
// source interface. PSV does not re-prove the sealed scan recurrence.
fn dxil_interface(stage:Stage,bytes:&[u8])->Option<()> {
    let parts=word(bytes,28)? as usize;if bytes.len()%4!=0||!(1..=64).contains(&parts)||!super::dxil::checked_container(bytes){return None;}
    let mut psv=None;
    for i in 0..parts{
        let at=word(bytes,32+4*i)? as usize;if at%4!=0{return None;}let start=at.checked_add(8)?;let end=start.checked_add(word(bytes,at+4)? as usize)?;let data=bytes.get(start..end)?;
        match bytes.get(at..at+4)?{b"DXIL"=>if word(data,0)?!=0x0005_0060{return None;},b"PSV0"=>if psv.replace(data).is_some(){return None;},_=>{}}
    }
    let p=psv?;let runtime=word(p,0)? as usize;if !matches!(runtime,48|52|60)||*p.get(28)?!=5||word(p,40)?!=TILE||word(p,44)?!=1||word(p,48)?!=1{return None;}
    // Older PSV layouts do not expose group-shared byte counts. The exact
    // typed source separately establishes one 1024-byte array. A v4 report
    // may omit that count or report it; unknown flags are rejected.
    if runtime==60&&(!matches!(word(p,56)?,0|1024)||word(p,60)?!=0){return None;}
    let count=word(p,4+runtime)? as usize;let stride=word(p,8+runtime)? as usize;if count!=stage.resources().len()+1||stride!=24{return None;}
    let rows=p.get(12+runtime..(12+runtime).checked_add(count.checked_mul(stride)?)?)?;let (mut cbv,mut seen)=(false,0u32);
    for row in rows.chunks_exact(stride){let ty=word(row,0)?;let kind=word(row,16)?;let slot=word(row,8)?;
        if word(row,4)?!=0||word(row,12)?!=slot||word(row,20)?!=0{return None;}
        if ty==2&&kind==13&&slot==0{if cbv{return None;}cbv=true;continue;}
        let r=stage.resources().iter().find(|r|r.slot==slot)?;let bit=1<<slot;if kind!=11||ty!=(if r.write{7}else{4})||seen&bit!=0{return None;}seen|=bit;
    }
    (cbv&&seen==stage.resources().iter().fold(0,|mask,r|mask|1<<r.slot)).then_some(())
}

#[derive(Default)]
struct SpvId<'a>{op:u16,w:&'a[u32],set:Option<u32>,binding:Option<u32>,stride:Option<u32>,builtin:Option<u32>,nowrite:bool,block:bool,offsets:BTreeMap<u32,u32>}
// Independent reflection of the emitted SPIR-V interface. As with PSV, this
// is not a validator of arbitrary instructions; the fixed template and full
// typed validation are the authority for legal workgroup/access semantics.
fn spirv_interface(stage:Stage,words:&[u32])->Option<()> {
    if words.len()<5||words[0]!=0x07230203||words[1]!=0x00010600||words[4]!=0||words[3]==0||words[3]>32768||words[3] as usize>words.len(){return None;}
    let bound=words[3];let mut ids:BTreeMap<u32,SpvId<'_>>=BTreeMap::new();let (mut entry,mut width,mut barriers)=(0,0,0);let mut interface=Vec::new();let mut at=5;
    while at<words.len(){let n=(words[at]>>16) as usize;let op=words[at] as u16;if n==0{return None;}let w=words.get(at..at.checked_add(n)?)?;at+=n;
        match op{
            15=>{if entry!=0||n<6||w[1]!=5||w[2]==0||w[2]>=bound||w[3]!=0x6e69616d||w[4]!=0{return None;}entry=w[2];for &id in &w[5..]{if id==0||id>=bound||interface.contains(&id){return None;}interface.push(id);}}
            16=>{if n!=6||entry==0||w[1]!=entry||w[2]!=17||width!=0||w[3]!=TILE||w[4]!=1||w[5]!=1{return None;}width=w[3];}
            71=>{if n<3||w[1]==0||w[1]>=bound{return None;}let id=ids.entry(w[1]).or_default();match w[2]{
                2=>{if n!=3||id.block{return None;}id.block=true;},24=>{if n!=3||id.nowrite{return None;}id.nowrite=true;},
                6|11|33|34=>{if n!=4{return None;}let target=match w[2]{6=>&mut id.stride,11=>&mut id.builtin,33=>&mut id.binding,34=>&mut id.set,_=>unreachable!()};if target.replace(w[3]).is_some(){return None;}},_=>{}
            }}
            72=>{if n<4||w[1]==0||w[1]>=bound{return None;}if w[3]==35{if n!=5||ids.entry(w[1]).or_default().offsets.insert(w[2],w[4]).is_some(){return None;}}}
            21|23|28|29|30|32|43|59=>{let i=if matches!(op,43|59){2}else{1};let &key=w.get(i)?;if key==0||key>=bound{return None;}let id=ids.entry(key).or_default();if id.op!=0{return None;}id.op=op;id.w=w;}
            224=>{barriers+=1;}
            331=>return None, // LocalSizeId is not this fixed profile
            _=>{}
        }
    }
    if entry==0||width!=TILE||barriers<(if stage==Stage::Count{9}else{17}){return None;}
    let scalar=|id:u32,signed:u32|->Option<()> {let t=ids.get(&id)?;(t.op==21&&t.w.len()==4&&t.w[2]==32&&t.w[3]==signed).then_some(())};
    let array=|id:u32,len:Option<u32>,storage:bool|->Option<()> {let a=ids.get(&id)?;if storage&&a.stride!=Some(4){return None;}match len{
        None=>{if a.op!=29||a.w.len()!=3{return None;}scalar(a.w[2],0)?;}
        Some(len)=>{if a.op!=28||a.w.len()!=4{return None;}scalar(a.w[2],0)?;let c=ids.get(&a.w[3])?;if c.op!=43||c.w.len()!=4||c.w[3]!=len{return None;}scalar(c.w[1],0)?;}
    }Some(())};
    let (mut seen,mut push,mut shared,mut builtin)=(0u32,false,false,0u32);
    for (&id,v) in &ids{if v.op!=59{continue;}if v.w.len()<4||v.w.len()>5{return None;}let class=v.w[3];let ptr=ids.get(&v.w[1])?;if ptr.op!=32||ptr.w.len()!=4||ptr.w[2]!=class{return None;}let pointee=ptr.w[3];let t=ids.get(&pointee)?;
        if class==7{if interface.contains(&id){return None;}continue;} // local variables
        if !interface.contains(&id){return None;}
        match class{
            12=>{if v.set!=Some(0){return None;}let slot=v.binding?;let r=stage.resources().iter().find(|r|r.slot==slot)?;let bit=1<<slot;if seen&bit!=0||v.nowrite==r.write||!t.block||t.op!=30||t.w.len()!=3||t.offsets.len()!=1||t.offsets.get(&0)!=Some(&0){return None;}array(t.w[2],r.len,true)?;seen|=bit;}
            9=>{if push||v.set.is_some()||v.binding.is_some()||!t.block||t.op!=30||t.w.len()!=3||t.offsets.len()!=1||t.offsets.get(&0)!=Some(&0){return None;}let params=ids.get(&t.w[2])?;if params.op!=30||params.w.len()!=7||params.offsets.len()!=5{return None;}
                for i in 0..5{if params.offsets.get(&(i as u32))!=Some(&(i as u32*4)){return None;}scalar(params.w[i+2],if i==4{1}else{0})?;}push=true;
            }
            4=>{if shared||v.set.is_some()||v.binding.is_some(){return None;}array(pointee,Some(TILE),false)?;shared=true;}
            1=>{if v.set.is_some()||v.binding.is_some(){return None;}let bit=match v.builtin?{29=>{scalar(pointee,0)?;1},26=>{if t.op!=23||t.w.len()!=4||t.w[3]!=3{return None;}scalar(t.w[2],0)?;2},_=>return None};if builtin&bit!=0{return None;}builtin|=bit;}
            _=>return None,
        }
    }
    (seen==stage.resources().iter().fold(0,|mask,r|mask|1<<r.slot)&&push&&shared&&builtin==(if stage==Stage::Scan{1}else{3})).then_some(())
}
struct Scratch(PathBuf);
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn words(bytes:&[u8])->Vec<u32>{bytes.chunks_exact(4).map(|v|u32::from_le_bytes(v.try_into().unwrap())).collect()}

/// Reproducible offline artifact for the provider's sealed indexed compaction
/// implementation. No caller source, arbitrary shader, or native execution.
pub fn indexed_compaction_artifact(backend:&ShaderBackend)->Result<(Value,Vec<u8>),String>{
    let (wire,name,dxc)=match backend{ShaderBackend::Vulkan=>(1,"vulkan",None),ShaderBackend::D3d12{dxc}=>(2,"d3d12",Some(dxc.as_path())),ShaderBackend::Metal=>return Err("sealed indexed compaction Metal artifact not supported".into())};
    let identity=dxc.map(super::dxil::tool_identity).transpose()?;
    let fail=|e:std::io::Error|e.to_string();
    let work=if dxc.is_some(){let nonce=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e|e.to_string())?.as_nanos();let path=std::env::temp_dir().join(format!("hue-indexed-compaction-{}-{nonce}",std::process::id()));fs::create_dir(&path).map_err(fail)?;Some(Scratch(path))}else{None};
    let mut stages=Vec::new();let mut reports=Vec::new();let mut source_hash=blake3::Hasher::new();source_hash.update(b"HueSL.sealed.indexed.compaction.v1\0");
    for stage in STAGES{
        let (source,m)=module(stage)?;source_hash.update(stage.name().as_bytes());source_hash.update(&[0]);source_hash.update(source.text.as_bytes());source_hash.update(&[0]);
        let code=if let (Some(dxc),Some(work))=(dxc,&work){
            let hlsl=emit_hlsl(stage,&source,&m)?;let input=work.0.join(format!("{}.hlsl",stage.name()));let output=work.0.join(format!("{}.dxil",stage.name()));fs::write(&input,hlsl).map_err(fail)?;
            let run=Command::new(dxc).args(["-T","cs_6_0","-E","main","-O3","-Fo"]).arg(&output).arg(&input).output().map_err(fail)?;
            if !run.status.success(){return Err(format!("DXC compaction {} failed: {}",stage.name(),String::from_utf8_lossy(&run.stderr)));}
            let bytes=fs::read(output).map_err(fail)?;dxil_interface(stage,&bytes).ok_or_else(||format!("invalid compiled DXIL {} compaction metadata",stage.name()))?;words(&bytes)
        }else{
            let code=write_stage(m,&source,ShaderStage::Compute).map_err(|e|e.to_string())?;spirv_interface(stage,&code).ok_or_else(||format!("invalid compiled SPIR-V {} compaction metadata",stage.name()))?;code
        };
        if code.is_empty()||code.len()>2*1024*1024{return Err("built-in compaction stage exceeds 8 MiB".into());}
        let bytes:Vec<u8>=code.iter().flat_map(|x|x.to_le_bytes()).collect();reports.push(json!({"stage":stage.name(),"words":code.len(),"bytes":bytes.len(),"blake3":blake3::hash(&bytes).to_hex().to_string(),"source_blake3":blake3::hash(source.text.as_bytes()).to_hex().to_string(),"bindings":stage.resources().iter().map(|r|json!({"slot":r.slot,"access":if r.write{"read_write"}else{"read"},"elements":r.len})).collect::<Vec<_>>()}));stages.push(code);
    }
    if let (Some(dxc),Some(expected))=(dxc,&identity){if super::dxil::tool_identity(dxc)?!=*expected{return Err("DXC toolchain changed during built-in compaction compilation".into());}}
    let hash=source_hash.finalize();
    // Header: magic/version/backend, tile width/capacity, params words,
    // stage count/reserved, three code lengths/reserved, source hash(8 words).
    let mut out=vec![MAGIC,1,wire,TILE,CAPACITY,PARAM_WORDS,3,0,stages[0].len() as u32,stages[1].len() as u32,stages[2].len() as u32,0];out.extend(words(hash.as_bytes()));
    for stage in stages{out.extend(stage);}
    let bytes:Vec<u8>=out.iter().flat_map(|x|x.to_le_bytes()).collect();let mut report=json!({"kind":"sealed_indexed_compaction","artifact":"HCP1","backend":name,"resource_abi":"indexed_compaction_v1","algorithm":"stable_tile_prefix_256_v1","tile":TILE,"capacity":CAPACITY,"params_words":PARAM_WORDS,"source_blake3":hash.to_hex().to_string(),"artifact_blake3":blake3::hash(&bytes).to_hex().to_string(),"stages":reports});
    if let Some((dxc,companions))=identity{report["dxc_blake3"]=json!(dxc);report["dxc_companions_blake3"]=json!(companions);report["flags"]=json!(["-O3"]);}
    Ok((report,bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    // Model the simultaneous-lane barrier semantics independently of either
    // shader backend. This deliberately uses a snapshot before each step,
    // not a sequential in-place prefix that would hide a missing barrier.
    fn reduce(mut lanes:[u32;256])->u32{for stride in [128,64,32,16,8,4,2,1]{let before=lanes;for lane in 0..stride{lanes[lane]=before[lane]+before[lane+stride];}}lanes[0]}
    fn inclusive(mut lanes:[u32;256])->[u32;256]{for step in [1,2,4,8,16,32,64,128]{let before=lanes;for lane in step..256{lanes[lane]=before[lane]+before[lane-step];}}lanes}
    fn model(mask:&[u32],ids:&mut[u32],args:&mut[u32;5]){
        assert!(mask.len()<=CAPACITY as usize&&ids.len()>=mask.len());let groups=mask.len().div_ceil(256);let mut counts=[0u32;256];
        for (g,chunk) in mask.chunks(256).enumerate(){let mut flags=[0u32;256];for (i,&v) in chunk.iter().enumerate(){flags[i]=u32::from(v!=0);}counts[g]=reduce(flags);}
        let sum=inclusive(counts);let mut offsets=[0;256];for g in 0..groups{offsets[g]=sum[g]-counts[g];}
        // Exact fixed host-validated mesh range, signed base bits, firstInstance0.
        *args=[123,sum[255],7,(-9i32) as u32,0];
        let mut written=vec![false;mask.len()];
        for (g,chunk) in mask.chunks(256).enumerate(){let mut flags=[0;256];for (i,&v) in chunk.iter().enumerate(){flags[i]=u32::from(v!=0);}let prefix=inclusive(flags);
            for (i,&v) in chunk.iter().enumerate(){if v!=0{let rank=(offsets[g]+prefix[i]-1) as usize;assert!(rank<args[1] as usize&&!written[rank]);written[rank]=true;ids[rank]=(g*256+i) as u32;}}
        }
        assert!(written[..args[1] as usize].iter().all(|x|*x));assert!(written[args[1] as usize..].iter().all(|x|!*x));
    }
    fn compare(mask:&[u32],ids:&mut [u32],args:&mut[u32;5]){
        let old=ids.to_vec();model(mask,ids,args);let expected:Vec<_>=mask.iter().enumerate().filter_map(|(i,&flag)|(flag!=0).then_some(i as u32)).collect();
        assert_eq!(*args,[123,expected.len() as u32,7,(-9i32) as u32,0]);assert_eq!(&ids[..expected.len()],expected);assert_eq!(&ids[expected.len()..],&old[expected.len()..]);
    }
    #[test]
    fn stable_rank_proof_against_independent_cpu_oracle(){
        let mut ids=vec![u32::MAX;CAPACITY as usize];let mut args=[0xdeadbeef;5];
        for n in [0usize,1,255,256,257,511,512,513,65535,65536]{
            for mode in 0..5{let mask:Vec<_>=(0..n).map(|i|match mode{0=>0,1=>u32::MAX,2=>u32::from(i%2==0),3=>u32::from(i%256==0||i%256==255),_=>u32::from(i.wrapping_mul(2654435761)%97<31)*17}).collect();compare(&mask,&mut ids,&mut args);}
            // Reused output: count becomes zero for both empty input and a
            // nonempty all-zero mask; later different population is independent.
            compare(&[],&mut ids,&mut args);compare(&vec![0;n],&mut ids,&mut args);compare(&vec![1;n],&mut ids,&mut args);
        }
        // Every binary mask up to 10 values, with noncanonical nonzero flags.
        let mut small=[u32::MAX;10];for n in 0..=10{for bits in 0..(1u32<<n){let mask:Vec<_>=(0..n).map(|i|if bits&(1<<i)!=0{19}else{0}).collect();compare(&mask,&mut small,&mut args);}}
    }
    #[test]
    fn sealed_stage_interfaces_and_vulkan_artifact_are_exact(){
        let (report,bytes)=indexed_compaction_artifact(&ShaderBackend::Vulkan).unwrap();let (_,again)=indexed_compaction_artifact(&ShaderBackend::Vulkan).unwrap();assert_eq!(bytes,again);
        assert_eq!(report["capacity"],65536);assert_eq!(report["tile"],256);assert_eq!(report["params_words"],5);let packet=words(&bytes);assert_eq!(&packet[..8],&[MAGIC,1,1,256,65536,5,3,0]);let mut off=20;
        for (i,stage) in STAGES.into_iter().enumerate(){let end=off+packet[8+i] as usize;let code=&packet[off..end];assert_eq!(spirv_interface(stage,code),Some(()));assert_eq!(spirv_interface(STAGES[(i+1)%3],code),None);off=end;
            let (src,m)=module(stage).unwrap();let hlsl=emit_hlsl(stage,&src,&m).unwrap();assert!(hlsl.contains("groupshared")&&hlsl.contains("GroupMemoryBarrierWithGroupSync")&&hlsl.contains("numthreads(256, 1, 1)")&&hlsl.contains("register(b0"),"{hlsl}");
            for r in stage.resources(){assert!(hlsl.contains(&format!("register({}{}",if r.write{'u'}else{'t'},r.slot)),"{hlsl}");}
            let mut wrong=code.to_vec();let mut at=5;while at<wrong.len(){let n=(wrong[at]>>16) as usize;if wrong[at] as u16==16{wrong[at+3]=128;break;}at+=n;}assert!(spirv_interface(stage,&wrong).is_none());
        }
        assert_eq!(off,packet.len());assert!(indexed_compaction_artifact(&ShaderBackend::Metal).is_err());
    }
    #[test]
    fn typed_interface_rejects_modified_roles_and_workgroup_width(){
        let (_,mut m)=module(Stage::Count).unwrap();m.entry_points[0].workgroup_size[0]=128;assert!(!typed_interface(Stage::Count,&m));
        let (_,mut m)=module(Stage::Scatter).unwrap();let id=m.global_variables.iter().find(|(_,g)|g.binding.is_some_and(|b|b.binding==3)).unwrap().0;m.global_variables[id].space=AddressSpace::Storage{access:StorageAccess::LOAD};assert!(!typed_interface(Stage::Scatter,&m));
    }
}
