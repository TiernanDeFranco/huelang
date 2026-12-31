use hue::{Check,Session,Settings,syntax::{ExprKind,StmtKind}};
use std::{env,fs,path::PathBuf,time::SystemTime};
struct Scratch(PathBuf);
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn words(check:&Check)->Vec<u32>{
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let body=&check.project.functions.iter().find(|f|f.function.name=="compute_artifact").unwrap().function.body;
    let expression=body.tail.as_deref().or_else(||body.stmts.last().and_then(|s|match &s.kind{StmtKind::Return(Some(value))=>Some(value),_=>None}));
    let Some(ExprKind::Array(values))=expression.map(|v|&v.kind)else{panic!("expected embedded resident packet")};
    values.iter().map(|v|match v.kind{ExprKind::Int(x)=>u32::try_from(x).unwrap(),_=>panic!("expected literal word")}).collect()
}
#[test]
fn resident_packet_import_and_warm_edit(){
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let temp=Scratch(env::temp_dir().join(format!("hue-resident-artifact-{}-{stamp}",std::process::id())));fs::create_dir(&temp.0).unwrap();
    let shader=temp.0.join("kernel.huesl");let main=temp.0.join("main.hue");
    let source=r#"
struct Row { pos:vec2f, color:vec4f, age:u32, }
@group(0) @binding(0) var<storage,read> seed:array<Row,35>;
@group(0) @binding(1) var<storage,read_write> result:array<Row,35>;
@compute @workgroup_size(7) fn process(@builtin(global_invocation_id) id:vec3u) {
    if id.x >= 35u { return; }
    let input=seed[id.x];
    result[id.x]=Row(input.pos+vec2f(0.25,0.5),input.color,input.age+1u);
}
"#;
    fs::write(&shader,source).unwrap();
    fs::write(&main,"use pkg::kernel; fn main()->u32 { let data=kernel::compute_artifact(); data[0] }").unwrap();
    let (report,artifact)=hue::shader_artifact(&shader,&temp.0).unwrap();
    assert_eq!(report["kind"],"resident_compute");assert_eq!(report["artifact"],"HCR1");
    assert_eq!(report["workgroup_size"],7);assert_eq!(report["dispatch_extent"],35);
    assert_eq!(report["bindings"][0]["stride"],48);assert_eq!(report["bindings"][1]["min_bytes"],1680);
    assert_eq!(report["bindings"][0]["access"],"read");assert_eq!(report["bindings"][1]["access"],"read_write");
    assert_eq!(report["bindings"][0]["layout_id"],report["bindings"][1]["layout_id"]);
    let packet:Vec<u32>=artifact.chunks_exact(4).map(|v|u32::from_le_bytes(v.try_into().unwrap())).collect();
    assert_eq!(packet[0],0x31524348);assert_eq!(packet[22],0x07230203);
    let mut session=Session::default();
    session.set_shared_proof_cache_path(temp.0.join("cache/proofs-v1.json"));
    assert_eq!(words(&session.check(&main,Settings::default())),packet);
    assert_eq!(words(&session.check(&main,Settings::default())),packet);
    fs::write(&shader,source.replace("input.age+1u","input.age+2u")).unwrap();
    let changed=words(&session.check(&main,Settings::default()));
    assert_ne!(changed,packet);assert_eq!(&changed[..6],&packet[..6]);
    fs::write(&shader,source.replace("result[id.x]","result[id.x+1u]")).unwrap();
    let fail=session.check(&main,Settings::default());
    assert!(!fail.diagnostics.is_empty());
    assert!(hue::shader_artifact(&shader,&temp.0).is_err());
    fs::write(&shader,source).unwrap();
    assert_eq!(words(&session.check(&main,Settings::default())),packet);
    assert!(hue::shader_artifact_reachable_draw(&shader,&temp.0).is_err());
}
