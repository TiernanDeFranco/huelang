#![cfg(windows)]
use hue::{indexed_compaction_artifact,ShaderBackend};
use std::{env,fs,path::PathBuf,process::Command,time::SystemTime};
struct Scratch(PathBuf);
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
#[test]
#[ignore="requires explicit installed DXC; generated compiler artifacts only, no GPU execution"]
fn native_dxil_sealed_compaction_stage_metadata(){
    let dxc=PathBuf::from(env::var_os("HUE_TEST_DXC").expect("explicit SDK DXC"));let tmp=Scratch(env::temp_dir().join(format!("hue-indexed-compaction-artifact-{}-{}",std::process::id(),SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos())));fs::create_dir(&tmp.0).unwrap();
    let (hsp,portable)=indexed_compaction_artifact(&ShaderBackend::Vulkan).unwrap();let (report,code)=indexed_compaction_artifact(&ShaderBackend::D3d12{dxc:dxc.clone()}).unwrap();
    assert_eq!(report["artifact"],"HCP1");assert_eq!(report["backend"],"d3d12");assert_eq!(report["source_blake3"],hsp["source_blake3"]);assert_ne!(code,portable);
    let packet:Vec<u32>=code.chunks_exact(4).map(|v|u32::from_le_bytes(v.try_into().unwrap())).collect();assert_eq!(&packet[..8],&[0x31504348,1,2,256,65536,5,3,0]);
    let mut at=20;for (i,stage) in ["count","scan","scatter"].into_iter().enumerate(){let end=at+packet[8+i] as usize;let bytes=&code[at*4..end*4];assert_eq!(&bytes[..4],b"DXBC");assert_eq!(report["stages"][i]["stage"],stage);assert_eq!(report["stages"][i]["bindings"],hsp["stages"][i]["bindings"]);let path=tmp.0.join(format!("{stage}.dxil"));fs::write(&path,bytes).unwrap();
        let result=Command::new(&dxc).arg("-dumpbin").arg(path).output().unwrap();assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));let text=String::from_utf8_lossy(&result.stdout);
        assert!(text.contains("NumThreads=(256,1,1)")||text.contains("NumThreads=(256, 1, 1)"),"{text}");assert!(text.contains("dx.op.barrier")&&text.contains("addrspace(3)"),"{text}");
        for (slot,role) in match stage{"count"=>vec![(0,'t'),(1,'u')],"scan"=>vec![(1,'t'),(2,'u'),(4,'u')],_=>vec![(0,'t'),(2,'t'),(3,'u')]}{assert!(text.lines().any(|line|line.contains("byte")&&line.split_ascii_whitespace().any(|w|w==format!("{role}{slot}"))),"{text}");}
        at=end;
    }
    assert_eq!(at,packet.len());let (_,again)=indexed_compaction_artifact(&ShaderBackend::D3d12{dxc}).unwrap();assert_eq!(again,code);println!("PASS sealed indexed compaction three actual DXIL stages, same source identity, exact native bindings, barriers and dimensions; no GPU execution");
}
