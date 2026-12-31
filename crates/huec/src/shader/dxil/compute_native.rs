//! Narrow prepared u32 map, not a general GPU-resident compute or draw ABI.
//! The CPU fallback and DXIL both originate from the already checked scalar IR.
use super::{checked,checked_container,modules,tool_identity};
use crate::shader::compute::{self,LoweredKernel};
use naga::{AddressSpace,ArraySize,Scalar,ShaderStage,StorageAccess,TypeInner,back::hlsl};
use serde_json::{Value,json};
use std::{collections::BTreeMap,fs,io::Write,path::{Path,PathBuf},process::Command};

const HDC1:u32=0x31434448;
const FIXED_MAP_ABI:u32=1;

fn emit(kernel:&mut LoweredKernel)->Result<String,String>{
    let m=&mut kernel.module;
    let invalid=||"invalid D3D12 fixed compute reflection".to_string();
    if m.global_variables.len()!=3||m.entry_points.len()!=1||!m.overrides.is_empty()||
       m.entry_points[0].stage!=ShaderStage::Compute||
       m.entry_points[0].workgroup_size!=[kernel.width,1,1]||!(1..=256).contains(&kernel.width){
        return Err(invalid());
    }
    // Validate the canonical source-level bindings before DXC may eliminate
    // a provably unused input. The native root signature is a fixed superset.
    let mut seen=[false;3];
    let mut opts=hlsl::Options{
        shader_model:hlsl::ShaderModel::V6_0,fake_missing_bindings:false,
        immediates_target:Some(hlsl::BindTarget{space:0,register:0,..Default::default()}),
        ..Default::default()
    };
    for (_,g) in m.global_variables.iter(){
        let index=match (g.space,g.binding) {
            (AddressSpace::Storage{access},Some(b)) if b.group==0&&b.binding<2=>{
                let required=if b.binding==0{StorageAccess::LOAD}else{StorageAccess::LOAD|StorageAccess::STORE};
                if access!=required||
                   !matches!(&m.types[g.ty].inner,TypeInner::Array{base,size:ArraySize::Dynamic,stride:4}
                       if matches!(m.types[*base].inner,TypeInner::Scalar(Scalar::U32))){
                    return Err(invalid());
                }
                // HLSL register namespaces distinguish t0 (SRV) and u0 (UAV).
                // Bounded heap descriptors (not root SRV/UAV addresses) supply
                // real capacity. The typed wrapper also guards id.x < count.
                opts.binding_map.insert(b,hlsl::BindTarget{space:0,register:0,restrict_indexing:true,..Default::default()});
                b.binding as usize
            }
            (AddressSpace::Immediate,None)=>{
                if !matches!(&m.types[g.ty].inner,TypeInner::Struct{members,span:4}
                    if members.len()==1&&members[0].offset==0&&members[0].name.as_deref()==Some("count")&&
                       matches!(m.types[members[0].ty].inner,TypeInner::Scalar(Scalar::U32))){
                    return Err(invalid());
                }
                2
            }
            _=>return Err(invalid()),
        };
        if seen[index]{return Err(invalid());}seen[index]=true;
    }
    if !seen.into_iter().all(|x|x){return Err(invalid());}
    m.entry_points[0].name="main".into();
    let info=checked(m,&kernel.source).map_err(|e|e.to_string())?;
    let pipeline=hlsl::PipelineOptions{entry_point:Some((ShaderStage::Compute,"main".into()))};
    let mut text=String::new();
    hlsl::Writer::new(&mut text,&opts,&pipeline).write(m,&info,None).map_err(|e|e.to_string())?;
    Ok(text)
}

fn word(bytes:&[u8],at:usize)->Option<u32>{
    Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

// DXC's DXIL program kind and PSV0 additive runtime-info/binding record
// layouts are documented in DxilContainer.h and DxilPipelineStateValidation.h.
// Require the exact cs_6_0 ABI, PSV runtime-info v2/3/4, and v1 resource rows.
// This checks backend compatibility metadata, not arbitrary shader safety:
// the actual scalar operation and count guard were checked in typed IR.
fn checked_compute_container(bytes:&[u8],width:u32)->Option<bool>{
    let parts=word(bytes,28)? as usize;
    // Bound the part-table walk (including the existing overlap check)
    // before validation; the fixed-map ABI has no reason to carry hundreds
    // of parts. This cap matches the independent native packet gate.
    if !(1..=256).contains(&width)||bytes.len()%4!=0||!(1..=64).contains(&parts)||
       !checked_container(bytes){return None;}
    let mut psv=None;
    for i in 0..parts{
        let offset=word(bytes,32+4*i)? as usize;
        if offset%4!=0{return None;}
        let payload=offset.checked_add(8)?;
        let end=payload.checked_add(word(bytes,offset+4)? as usize)?;
        let part=bytes.get(payload..end)?;
        match bytes.get(offset..offset+4)?{
            b"DXIL"=>if word(part,0)?!=0x0005_0060{return None;},
            b"PSV0"=>if psv.replace(part).is_some(){return None;},
            _=>{}
        }
    }
    let part=psv?;
    let runtime=word(part,0)? as usize;
    // Known additive runtime-info sizes, shader-stage and numthreads prefix.
    if !matches!(runtime,48|52|60)||*part.get(28)?!=5||
       word(part,40)?!=width||word(part,44)?!=1||word(part,48)?!=1{return None;}
    // PSV v4 includes group-shared bytes and flags, forbidden for this map.
    if runtime==60&&(word(part,56)?!=0||word(part,60)?!=0){return None;}
    let count=word(part,4+runtime)? as usize;
    let stride=word(part,8+runtime)? as usize;
    if !(2..=3).contains(&count)||stride!=24{return None;}
    let rows=part.get(12+runtime..(12+runtime).checked_add(count.checked_mul(stride)?)?)?;
    let mut seen=[false;3];
    for row in rows.chunks_exact(stride){
        if word(row,4)?!=0||word(row,8)?!=0||word(row,12)?!=0||word(row,20)?!=0{return None;}
        let index=match (word(row,0)?,word(row,16)?){
            (2,13)=>0, // CBV, CBuffer: b0
            (4,11)=>1, // SRVRaw, RawBuffer: t0
            (7,11)=>2, // UAVRaw, RawBuffer: u0
            _=>return None,
        };
        if seen[index]{return None;}seen[index]=true;
    }
    if !seen[0]||!seen[2]{return None;}
    // An index-only or constant map may have its input eliminated by DXC.
    Some(seen[1])
}

fn packet(bytes:&[u8],width:u32)->Result<(Vec<u32>,bool),String>{
    let input=checked_compute_container(bytes,width).ok_or("DXC returned an invalid fixed compute stage or reflection")?;
    let mut words=vec![HDC1,bytes.len() as u32,width,FIXED_MAP_ABI,0];
    words.extend(bytes.chunks_exact(4).map(|v|u32::from_le_bytes(v.try_into().unwrap())));
    Ok((words,input))
}

struct Scratch(PathBuf);
impl Drop for Scratch { fn drop(&mut self){let _=fs::remove_dir_all(&self.0);} }

#[allow(clippy::too_many_arguments)]
pub(super) fn publish(mut kernel:LoweredKernel,path:&Path,root:&Path,out:Option<&Path>,dxc:&Path,
                      module:bool,graph:String,identity:String,companions:BTreeMap<&'static str,String>)
                      ->Result<(Value,Option<String>),String>{
    let fail=|e:std::io::Error|e.to_string();
    let text=emit(&mut kernel)?;
    let temp=std::env::temp_dir();
    let parent=out.map(|o|o.parent().filter(|p|!p.as_os_str().is_empty()).unwrap_or(Path::new("."))).unwrap_or(&temp);
    fs::create_dir_all(parent).map_err(fail)?;
    let nonce=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e|e.to_string())?.as_nanos();
    let work=parent.join(format!(".hue-dxil-compute-{}-{nonce}",std::process::id()));
    fs::create_dir(&work).map_err(fail)?;
    let work=Scratch(work);
    let source=work.0.join("cs.hlsl");let code=work.0.join("cs.dxil");
    fs::write(&source,text).map_err(fail)?;
    let run=Command::new(dxc).args(["-T","cs_6_0","-E","main","-O3","-Fo"]).arg(&code).arg(&source).output().map_err(fail)?;
    if !run.status.success(){return Err(format!("DXC cs failed: {}",String::from_utf8_lossy(&run.stderr)));}
    let bytes=fs::read(&code).map_err(fail)?;
    let (words,input)=packet(&bytes,kernel.width)?;
    let current=modules::compose(path,root).map_err(|e|e.to_string())?;
    if blake3::hash(current.text.as_bytes()).to_hex().to_string()!=graph{
        return Err("shader import graph changed during compilation".into());
    }
    if tool_identity(dxc)?!=(identity.clone(),companions.clone()){
        return Err("DXC toolchain changed during compilation".into());
    }
    let mut report=json!({"kind":"compute","backend":"d3d12","artifact":"HDC1",
        "resource_abi":"fixed_u32_map_v1","workgroup_size":kernel.width,
        "bindings":[{"slot":0,"access":"read"},{"slot":1,"access":"read_write"}],
        "dxil_input_binding":input,"count_register":"b0","source_graph_blake3":graph,
        "dxc_blake3":identity,"dxc_companions_blake3":companions,"flags":["-O3"],
        "stages":[{"stage":"cs","profile":"cs_6_0","bytes":bytes.len(),"blake3":blake3::hash(&bytes).to_hex().to_string()}]});
    let generated=if module{
        report["artifact"]=json!("Hue module");
        let result=compute::generated(kernel.cpu,kernel.width,&words);
        if result.len()>16*1024*1024{return Err("D3D12 compute module exceeds 16 MiB".into());}
        Some(result)
    }else{None};
    if let Some(out)=out{
        let packet:Vec<u8>=words.iter().flat_map(|w|w.to_le_bytes()).collect();
        let data=generated.as_ref().map_or(packet.as_slice(),|s|s.as_bytes());
        let tmp=work.0.join("artifact");
        let mut file=fs::File::create_new(&tmp).map_err(fail)?;
        file.write_all(data).map_err(fail)?;file.sync_all().map_err(fail)?;drop(file);
        fs::rename(&tmp,out).map_err(fail)?;
    }
    Ok((report,generated))
}

#[cfg(test)]
mod tests{
    use super::*;
    fn put(bytes:&mut[u8],at:usize,value:u32){bytes[at..at+4].copy_from_slice(&value.to_le_bytes());}
    // Structural fixture only, never executable DXIL: the actual SDK test
    // below separately needs a valid offline compiler-produced program.
    fn fixture(input:bool)->Vec<u8>{
        let runtime=48usize;let count=if input{3}else{2};
        let psv_len=12+runtime+24*count;
        let a=40usize;let b=a+8+24;let end=b+8+psv_len;
        let mut x=vec![0;end];
        x[..4].copy_from_slice(b"DXBC");put(&mut x,24,end as u32);put(&mut x,28,2);
        put(&mut x,32,a as u32);put(&mut x,36,b as u32);
        x[a..a+4].copy_from_slice(b"DXIL");put(&mut x,a+4,24);put(&mut x,a+8,0x0005_0060);
        x[b..b+4].copy_from_slice(b"PSV0");put(&mut x,b+4,psv_len as u32);
        let p=b+8;put(&mut x,p,runtime as u32);x[p+28]=5;
        put(&mut x,p+40,7);put(&mut x,p+44,1);put(&mut x,p+48,1);
        put(&mut x,p+4+runtime,count as u32);put(&mut x,p+8+runtime,24);
        let mut rows=vec![(2,13),(7,11)];if input{rows.push((4,11));}
        for (i,(ty,kind)) in rows.into_iter().enumerate(){
            let start=p+12+runtime+i*24;put(&mut x,start,ty);put(&mut x,start+16,kind);
        }
        x
    }
    #[test]
    fn packet_requires_compute_stage_width_and_fixed_bounded_registers(){
        let bytes=fixture(true);
        assert_eq!(checked_compute_container(&bytes,7),Some(true));
        assert_eq!(checked_compute_container(&fixture(false),7),Some(false));
        let (packet,input)=packet(&bytes,7).unwrap();assert!(input);
        assert_eq!(&packet[..5],&[HDC1,bytes.len() as u32,7,1,0]);
        assert_eq!(checked_compute_container(&bytes,8),None);
        assert!(checked_compute_container(&bytes[..bytes.len()-4],7).is_none());
        let p=80usize;
        for (at,value) in [(28,65),(36,73),(48,0x0000_0060),(p,36),(p+40,8),(p+44,2),
            (p+48,0),(p+52,4),(p+56,16),(p+60,4),(p+60+4,1),
            (p+60+12,1),(p+60+24+16,12),(p+60+24+20,1),(p+60+48,7)]{
            let mut bad=bytes.clone();put(&mut bad,at,value);
            assert!(checked_compute_container(&bad,7).is_none(),"offset {at} value {value}");
        }
    }
}
