//! Offline DXIL from the same independently checked resident kernel IR.
//! PSV confirms native binding compatibility, not arbitrary bytecode safety.
use super::{checked,checked_container,modules,preserve_f32_literals,tool_identity};
use crate::shader::{Source,resident::{Resident,ArtifactBackend}};
use naga::{AddressSpace,ShaderStage,StorageAccess,back::hlsl};
use serde_json::{Value,json};
use std::{collections::BTreeMap,fs,io::Write,path::{Path,PathBuf},process::Command};

fn emit(kernel:&mut Resident,source:&Source)->Result<String,String>{
    let m=&mut kernel.module;
    let roles:Vec<_>=kernel.reflection.roles().collect();
    let invalid=||"invalid D3D12 resident compute reflection".to_string();
    if roles.is_empty()||roles.len()>8||m.global_variables.len()!=roles.len()||m.entry_points.len()!=1||
       !m.overrides.is_empty()||m.entry_points[0].stage!=ShaderStage::Compute||
       m.entry_points[0].workgroup_size!=[kernel.reflection.width,1,1]{return Err(invalid());}
    let mut seen=[false;8];
    let mut opts=hlsl::Options{shader_model:hlsl::ShaderModel::V6_0,fake_missing_bindings:false,
        ..Default::default()};
    for (_,g) in m.global_variables.iter(){
        let (AddressSpace::Storage{access},Some(b))=(g.space,g.binding)else{return Err(invalid());};
        if b.group!=0||b.binding as usize>=roles.len(){return Err(invalid());}
        let slot=b.binding as usize;
        let required=if roles[slot]==1{StorageAccess::LOAD}else if roles[slot]==3{StorageAccess::LOAD|StorageAccess::STORE}else{return Err(invalid());};
        if access!=required||seen[slot]{return Err(invalid());}seen[slot]=true;
        // Naga translates actual array stride/member offset expressions into
        // raw ByteAddressBuffer.Load and RWByteAddressBuffer.Store addresses.
        // The register number is the same dense slot in separate t/u spaces.
        opts.binding_map.insert(b,hlsl::BindTarget{space:0,register:b.binding,restrict_indexing:true,..Default::default()});
    }
    if !seen[..roles.len()].iter().all(|x|*x){return Err(invalid());}
    m.entry_points[0].name="main".into();
    preserve_f32_literals(m)?;
    let info=checked(m,source).map_err(|e|e.to_string())?;
    let pipeline=hlsl::PipelineOptions{entry_point:Some((ShaderStage::Compute,"main".into()))};
    let mut text=String::new();
    hlsl::Writer::new(&mut text,&opts,&pipeline).write(m,&info,None).map_err(|e|e.to_string())?;
    Ok(text)
}
fn word(bytes:&[u8],at:usize)->Option<u32>{Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))}

// Exactly CS6.0 and one native raw descriptor per declared typed slot.
// A proven but optimized-away resource is rejected rather than guessing a
// changed layout. PSV does not encode original WGSL record stride/offsets.
fn checked_resident_container(bytes:&[u8],width:u32,roles:&[u32])->Option<()> {
    let parts=word(bytes,28)? as usize;
    if !(1..=256).contains(&width)||bytes.len()%4!=0||!(1..=64).contains(&parts)||
       roles.is_empty()||roles.len()>8||!roles.iter().any(|&v|v==3)||!checked_container(bytes){return None;}
    let mut psv=None;
    for i in 0..parts{
        let offset=word(bytes,32+4*i)? as usize;if offset%4!=0{return None;}
        let start=offset.checked_add(8)?;let end=start.checked_add(word(bytes,offset+4)? as usize)?;
        let part=bytes.get(start..end)?;
        match bytes.get(offset..offset+4)?{
            b"DXIL"=>if word(part,0)?!=0x0005_0060{return None;},
            b"PSV0"=>if psv.replace(part).is_some(){return None;},
            _=>{}
        }
    }
    let part=psv?;let runtime=word(part,0)? as usize;
    if !matches!(runtime,48|52|60)||*part.get(28)?!=5||word(part,40)?!=width||word(part,44)?!=1||word(part,48)?!=1{return None;}
    if runtime==60&&(word(part,56)?!=0||word(part,60)?!=0){return None;}
    let count=word(part,4+runtime)? as usize;let stride=word(part,8+runtime)? as usize;
    if count!=roles.len()||stride!=24{return None;}
    let rows=part.get(12+runtime..(12+runtime).checked_add(count.checked_mul(stride)?)?)?;
    let mut seen=[false;8];
    for row in rows.chunks_exact(stride){
        let slot=word(row,8)? as usize;
        if slot>=roles.len()||seen[slot]||word(row,4)?!=0||word(row,12)?!=slot as u32||word(row,20)?!=0{return None;}
        let expected=match roles[slot]{1=>4,3=>7,_=>return None};
        if word(row,0)?!=expected||word(row,16)?!=11{return None;}
        seen[slot]=true;
    }
    seen[..roles.len()].iter().all(|x|*x).then_some(())
}

struct Scratch(PathBuf);
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
#[allow(clippy::too_many_arguments)]
pub(super) fn publish(mut kernel:Resident,original:&Source,path:&Path,root:&Path,out:Option<&Path>,dxc:&Path,module:bool,
    graph:String,identity:String,companions:BTreeMap<&'static str,String>)->Result<(Value,Option<String>),String>{
    let fail=|e:std::io::Error|e.to_string();let hlsl=emit(&mut kernel,original)?;
    let temp=std::env::temp_dir();let parent=out.map(|p|p.parent().filter(|p|!p.as_os_str().is_empty()).unwrap_or(Path::new("."))).unwrap_or(&temp);
    fs::create_dir_all(parent).map_err(fail)?;
    let nonce=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e|e.to_string())?.as_nanos();
    let work=parent.join(format!(".hue-dxil-resident-{}-{nonce}",std::process::id()));fs::create_dir(&work).map_err(fail)?;let work=Scratch(work);
    let source=work.0.join("cs.hlsl");let code=work.0.join("cs.dxil");fs::write(&source,hlsl).map_err(fail)?;
    let run=Command::new(dxc).args(["-T","cs_6_0","-E","main","-O3","-Fo"]).arg(&code).arg(&source).output().map_err(fail)?;
    if !run.status.success(){return Err(format!("DXC resident cs failed: {}",String::from_utf8_lossy(&run.stderr)));}
    let bytes=fs::read(&code).map_err(fail)?;let roles:Vec<_>=kernel.reflection.roles().collect();
    checked_resident_container(&bytes,kernel.reflection.width,&roles).ok_or("DXC returned invalid or missing resident compute binding reflection")?;
    let words:Vec<u32>=bytes.chunks_exact(4).map(|v|u32::from_le_bytes(v.try_into().unwrap())).collect();
    let current=modules::compose(path,root).map_err(|e|e.to_string())?;
    if blake3::hash(current.text.as_bytes()).to_hex().to_string()!=graph{return Err("shader import graph changed during compilation".into());}
    if tool_identity(dxc)?!=(identity.clone(),companions.clone()){return Err("DXC toolchain changed during compilation".into());}
    let mut report=kernel.reflection.report_for(ArtifactBackend::D3d12);
    report["source_graph_blake3"]=json!(graph);report["dxc_blake3"]=json!(identity);report["dxc_companions_blake3"]=json!(companions);report["flags"]=json!(["-O3"]);
    report["stages"]=json!([{"stage":"cs","profile":"cs_6_0","bytes":bytes.len(),"blake3":blake3::hash(&bytes).to_hex().to_string()}]);
    let generated=if module{report["artifact"]=json!("Hue module");let result=kernel.reflection.generated_for(&words,ArtifactBackend::D3d12);if result.len()>16*1024*1024{return Err("D3D12 resident compute module exceeds 16 MiB".into());}Some(result)}else{None};
    if let Some(out)=out{
        let packet:Vec<u8>=kernel.reflection.packet_for(&words,ArtifactBackend::D3d12).iter().flat_map(|w|w.to_le_bytes()).collect();
        let data=generated.as_ref().map_or(packet.as_slice(),|s|s.as_bytes());let tmp=work.0.join("artifact");
        let mut file=fs::File::create_new(&tmp).map_err(fail)?;file.write_all(data).map_err(fail)?;file.sync_all().map_err(fail)?;drop(file);fs::rename(&tmp,out).map_err(fail)?;
    }
    Ok((report,generated))
}

#[cfg(test)]
mod tests{
    use super::*;
    fn put(b:&mut[u8],i:usize,v:u32){b[i..i+4].copy_from_slice(&v.to_le_bytes());}
    // Structural only; never execute hand-constructed DXIL containers.
    fn fixture()->Vec<u8>{
        let runtime=48usize;let psv_len=12+runtime+48;let a=40usize;let b=a+32;let end=b+8+psv_len;let mut x=vec![0;end];
        x[..4].copy_from_slice(b"DXBC");put(&mut x,24,end as u32);put(&mut x,28,2);put(&mut x,32,a as u32);put(&mut x,36,b as u32);
        x[a..a+4].copy_from_slice(b"DXIL");put(&mut x,a+4,24);put(&mut x,a+8,0x0005_0060);
        x[b..b+4].copy_from_slice(b"PSV0");put(&mut x,b+4,psv_len as u32);let p=b+8;
        put(&mut x,p,runtime as u32);x[p+28]=5;put(&mut x,p+40,7);put(&mut x,p+44,1);put(&mut x,p+48,1);put(&mut x,p+4+runtime,2);put(&mut x,p+8+runtime,24);
        for (i,ty) in [4,7].into_iter().enumerate(){let at=p+12+runtime+i*24;put(&mut x,at,ty);put(&mut x,at+8,i as u32);put(&mut x,at+12,i as u32);put(&mut x,at+16,11);}
        x
    }
    #[test]
    fn exact_psv_rows_fail_closed(){
        let bytes=fixture();let p=80;assert_eq!(checked_resident_container(&bytes,7,&[1,3]),Some(()));
        assert_eq!(checked_resident_container(&bytes,8,&[1,3]),None);assert_eq!(checked_resident_container(&bytes,7,&[3,1]),None);assert_eq!(checked_resident_container(&bytes,7,&[1]),None);
        for (at,value) in [(28,65),(36,73),(48,0x0000_0060),(p,36),(p+40,8),(p+44,2),(p+48,0),(p+52,1),(p+56,16),(p+60,2),(p+64,1),(p+68,1),(p+72,1),(p+76,12),(p+80,1),(p+84,4),(p+92,0),(p+96,0)]{
            let mut bad=bytes.clone();put(&mut bad,at,value);assert!(checked_resident_container(&bad,7,&[1,3]).is_none(),"offset {at} value {value}");
        }
        assert!(checked_resident_container(&bytes[..bytes.len()-4],7,&[1,3]).is_none());
    }
    #[test]
    fn hlsl_preserves_checked_storage_offsets_and_dense_registers(){
        let source=Source::file("resident.huesl".into(),include_str!("../../../../../tests/fixtures/vulkan/resident-first.huesl").into());
        let mut kernel=crate::shader::resident::lower(&source).unwrap();let hlsl=emit(&mut kernel,&source).unwrap();
        assert!(hlsl.contains("ByteAddressBuffer")&&hlsl.contains("RWByteAddressBuffer")&&hlsl.contains("register(t0")&&hlsl.contains("register(u1"),"{hlsl}");
        assert!(hlsl.contains("*48")&&hlsl.contains("+16")&&hlsl.contains("+32")&&hlsl.contains("numthreads(7, 1, 1)"),"{hlsl}");
        assert!(!hlsl.contains("cbuffer"),"{hlsl}");
    }
}
