use std::{collections::BTreeMap,fs,path::{Path,PathBuf},time::SystemTime};
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let p=std::env::temp_dir().join(format!("hue-mixed-storage-{}-{}",std::process::id(),
            SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
        fs::create_dir(&p).unwrap();Self(p)
    }
}
impl Drop for Scratch {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn fixture()->PathBuf{Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rhi/mixed-draw-storage.huesl")}
fn words(b:&[u8])->Vec<u32>{assert_eq!(b.len()%4,0);b.chunks_exact(4).map(|w|u32::from_le_bytes(w.try_into().unwrap())).collect()}

fn storage_bindings(code:&[u32])->(BTreeMap<u32,u32>,bool){
    assert_eq!(code[0],0x07230203);
    let mut binding=BTreeMap::new();let mut set=BTreeMap::new();let mut storage=Vec::new();let mut dynamic=false;
    let mut at=5;
    while at<code.len(){
        let n=(code[at]>>16) as usize;let op=code[at]&0xffff;assert!(n>0&&n<=code.len()-at);
        let a=&code[at+1..at+n];
        match op{
            17 if a==[30]=>dynamic=true, // StorageBufferArrayDynamicIndexing
            71 if a.len()==3&&a[1]==33=>{binding.insert(a[0],a[2]);},
            71 if a.len()==3&&a[1]==34=>{set.insert(a[0],a[2]);},
            59 if a.len()>=3&&a[2]==12=>storage.push(a[1]), // StorageBuffer
            _=>{}
        }
        at+=n;
    }
    let mut counts=BTreeMap::new();
    for id in storage {assert_eq!(set[&id],0);*counts.entry(binding[&id]).or_default()+=1;}
    (counts,dynamic)
}
#[test]
fn mixed_typed_storage_aliases_same_physical_heap_and_keeps_direct_slots(){
    let p=fixture();let (report,bytes)=hue::shader_artifact(&p,p.parent().unwrap()).unwrap();
    let (_,again)=hue::shader_artifact(&p,p.parent().unwrap()).unwrap();assert_eq!(bytes,again);
    assert_eq!(report["draw_bytes"],24);
    let resources=report["resources"].as_array().unwrap();
    assert_eq!(resources.len(),6);
    for (i,(name,kind)) in [("positions","buffer"),("image","texture"),("bits","buffer"),("filtering","sampler"),("records","buffer"),("same_bits","buffer")].into_iter().enumerate(){
        assert_eq!(resources[i]["name"],name);assert_eq!(resources[i]["kind"],kind);assert_eq!(resources[i]["offset"],i*4);
    }
    let w=words(&bytes);assert_eq!(w[0],0x31505348);assert_eq!(w[3],24);assert_eq!(w[4],6);
    for (i,kind) in [0,1,0,2,0,0].iter().enumerate(){assert_eq!(&w[12+i*3..15+i*3],&[i as u32*4,i as u32,*kind]);}
    let mut at=12+18;let mut stages=Vec::new();
    for n in &w[6..12]{let end=at+*n as usize;assert!(end<=w.len());stages.push(&w[at..end]);at=end;}assert_eq!(at,w.len());
    // Both types are actually used in vertex. Fragment uses only secondary
    // typed heaps, not the original f32 heap; capability still required.
    for s in &stages[..2]{let (counts,dynamic)=storage_bindings(s);assert_eq!(counts,BTreeMap::from([(0,2)]));assert!(dynamic);}
    assert_eq!(storage_bindings(stages[2]).0,BTreeMap::from([(0,1),(2,1)]));
    assert_eq!(storage_bindings(stages[3]).0,BTreeMap::from([(2,1),(4,1),(5,1)]));
}
#[test]
fn layout_identity_includes_each_typed_slot_and_mixed_limit_is_16(){
    let tmp=Scratch::new();let p=tmp.0.join("layout.huesl");
    let source=r#"@draw var<storage,read> a:array<f32>;
@draw var<storage,read> b:array<u32>;
@vertex fn vertex()->@builtin(position) vec4f{return vec4f(a[0],f32(b[0]),0.0,1.0);}
@fragment fn fragment()->@location(0) vec4f{return vec4f(1.0);}"#;
    fs::write(&p,source).unwrap();let (mixed,_)=hue::shader_artifact(&p,&tmp.0).unwrap();
    fs::write(&p,source.replace("b:array<u32>","b:array<f32>")).unwrap();let (homogeneous,_)=hue::shader_artifact(&p,&tmp.0).unwrap();
    assert_ne!(mixed["layout_id"],homogeneous["layout_id"]);assert_eq!(mixed["resources"],homogeneous["resources"]);
    let entry="@vertex fn vertex()->@builtin(position) vec4f{return vec4f(v0[0],f32(v1[0]),0.0,1.0);}\n@fragment fn fragment()->@location(0) vec4f{return vec4f(1.0);}";
    let mut resources=String::new();
    for i in 0..16{resources.push_str(&format!("@draw var<storage,read> v{i}:array<{}>;\n",if i%2==0{"f32"}else{"u32"}));}
    fs::write(&p,format!("{resources}{entry}")).unwrap();let (limit,_)=hue::shader_artifact(&p,&tmp.0).unwrap();assert_eq!(limit["draw_bytes"],64);assert_eq!(limit["resources"].as_array().unwrap().len(),16);
    fs::write(&p,format!("{resources}@draw var<storage,read> v16:array<u32>;\n{entry}")).unwrap();assert!(hue::shader_artifact(&p,&tmp.0).is_err());
}
#[cfg(windows)]
#[test]
#[ignore="requires actual installed DXC; offline mixed typed raw-buffer shader artifact"]
fn mixed_dxil_same_interface_and_exact_compilation(){
    let dxc=PathBuf::from(std::env::var_os("HUE_TEST_DXC").expect("explicit SDK DXC"));
    let tmp=Scratch::new();let fixture=fixture();let root=fixture.parent().unwrap();
    let (vk,_)=hue::shader_artifact(&fixture,root).unwrap();
    let out=tmp.0.join("draw.hdx");let report=hue::dxil_artifact(&fixture,root,&out,&dxc).unwrap();
    assert_eq!(report["layout_id"],vk["layout_id"]);assert_eq!(report["draw_bytes"],24);
    let b=fs::read(&out).unwrap();let w=words(&b);assert_eq!(w[0],0x31584448);assert_eq!(w[3],24);assert_eq!(w[4],6);
    for (i,kind) in [0,1,0,2,0,0].iter().enumerate(){assert_eq!(&w[8+i*3..11+i*3],&[i as u32*4,i as u32,*kind]);}
    let second=tmp.0.join("again.hdx");let _=hue::dxil_artifact(&fixture,root,&second,&dxc).unwrap();assert_eq!(fs::read(second).unwrap(),b);
}
