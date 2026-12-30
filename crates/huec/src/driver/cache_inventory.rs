//! Read-only inventory of committed and ancillary shared cache files.
//! Metadata only: never opens artifact payloads, creates a lock, follows a
//! reported link/reparse point, or recursively visits unknown directories.
use serde::Serialize;
use std::{fs,io::{self,Read},path::Path};
#[path = "../cache_stage.rs"]
#[allow(dead_code)]
mod cache_stage;

const MIB:u64=1024*1024;
#[derive(Serialize)]
pub(super) struct Layer {
    pub name:&'static str,
    pub status:&'static str,
    pub artifact_files:u64,
    pub stored_bytes:u64,
    pub staging_files:u64,
    pub staging_bytes:u64,
    pub lock_bytes:u64,
    pub ignored_entries:u64,
    pub ignored_regular_bytes:u64,
    pub skipped_redirects:u64,
    pub vanished_entries:u64,
    pub default_budget_bytes:u64,
    pub budget_basis:&'static str,
    pub effective_publication_bytes:u64,
    #[serde(skip_serializing_if="Option::is_none")]
    pub audit:Option<Audit>,
}
impl Layer {
    fn new(name:&'static str,budget:u64,basis:&'static str)->Self{
        Self{name,status:"missing",artifact_files:0,stored_bytes:0,staging_files:0,staging_bytes:0,lock_bytes:0,ignored_entries:0,ignored_regular_bytes:0,skipped_redirects:0,vanished_entries:0,default_budget_bytes:budget,budget_basis:basis,effective_publication_bytes:hue::cache_limits::limit(if name=="cranelift-stencils-v1"{hue::cache_limits::STENCILS}else{budget}),audit:None}
    }
    fn artifact(&mut self,n:u64){self.artifact_files+=1;self.stored_bytes=self.stored_bytes.saturating_add(n);}
    fn staging(&mut self,n:u64){self.staging_files+=1;self.staging_bytes=self.staging_bytes.saturating_add(n);}
    fn ignored(&mut self,meta:&fs::Metadata){self.ignored_entries+=1;if meta.is_file(){self.ignored_regular_bytes=self.ignored_regular_bytes.saturating_add(meta.len());}}
}
#[derive(Default,Serialize)]
pub(super) struct Audit {
    pub checked_files:u64,
    pub valid_files:u64,
    pub invalid_files:u64,
    pub stale_files:u64,
    pub vanished_files:u64,
    pub unavailable_files:u64,
    pub decoded_bytes:u64,
    pub payload_entries:u64,
    pub issues:Vec<Issue>,
}
#[derive(Serialize)]
pub(super) struct Issue{pub file:String,pub status:&'static str}
impl Audit {
    fn record(&mut self,name:&str,result:(&'static str,u64,u64)){
        self.checked_files+=1;
        let (status,n,entries)=result;
        match status {
            "valid"=>self.valid_files+=1,
            "stale"=>self.stale_files+=1,
            "vanished"=>self.vanished_files+=1,
            "unavailable"=>self.unavailable_files+=1,
            _=>self.invalid_files+=1,
        }
        self.decoded_bytes=self.decoded_bytes.saturating_add(n);
        self.payload_entries=self.payload_entries.saturating_add(entries);
        if status!="valid" && self.issues.len()<128{self.issues.push(Issue{file:name.into(),status});}
    }
}
fn status_of_error(e:io::Error)->(&'static str,u64,u64){if e.kind()==io::ErrorKind::NotFound{("vanished",0,0)}else{("unavailable",0,0)}}
fn audit_blob(path:&Path,name:&str,extension:&str,stored:u64,limit:u64)->(&'static str,u64,u64){
    if stored<33||stored>limit{return ("invalid",0,0);}
    let meta=match optional(path){Ok(Some(m))=>m,Ok(None)=>return ("vanished",0,0),Err(e)=>return status_of_error(e)};
    if redirected(&meta)||!meta.is_file(){return ("unavailable",0,0);}
    if meta.len()!=stored{return ("vanished",0,0);}
    let Some(key)=name.strip_suffix(extension).and_then(|n|n.strip_suffix('.')) else{return ("invalid",0,0);};
    let mut file=match fs::File::open(path){Ok(f)=>f,Err(e)=>return status_of_error(e)};
    let mut checksum=[0u8;32];if let Err(e)=file.read_exact(&mut checksum){return if e.kind()==io::ErrorKind::UnexpectedEof{("invalid",0,0)}else{status_of_error(e)};}
    let mut encoded=Vec::with_capacity((stored-32)as usize);
    if let Err(e)=file.take(limit-32+1).read_to_end(&mut encoded){return status_of_error(e);}
    let mut hash=blake3::Hasher::new();hash.update(key.as_bytes());hash.update(&encoded);
    if encoded.len()as u64+32!=stored||hash.finalize().as_bytes()!=&checksum{return ("invalid",0,0);}
    match hue::cache_codec::decode(encoded,(limit-32)as usize){Ok(bytes) if !bytes.is_empty()=>("valid",bytes.len()as u64,1),_=>("invalid",0,0)}
}
#[derive(Serialize)]
pub(super) struct Inventory {
    pub schema:&'static str,
    pub configured_budget_bytes:Option<u64>,
    pub publication_budget_bytes:u64,
    pub status:&'static str,
    pub artifact_files:u64,
    pub stored_bytes:u64,
    pub staging_bytes:u64,
    pub lock_bytes:u64,
    pub recognized_bytes:u64,
    pub ignored_entries:u64,
    pub ignored_regular_bytes:u64,
    pub skipped_redirects:u64,
    pub vanished_entries:u64,
    pub layers:Vec<Layer>,
}
fn redirected(meta:&fs::Metadata)->bool{
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes()&0x400!=0{return true;}
    }
    meta.file_type().is_symlink()
}
fn optional(path:&Path)->io::Result<Option<fs::Metadata>>{
    match fs::symlink_metadata(path){Ok(m)=>Ok(Some(m)),Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(None),Err(e)=>Err(e)}
}
fn hex_key(s:&str)->bool{s.len()==64&&s.bytes().all(|b|b.is_ascii_hexdigit())}
fn keyed(name:&str,extension:&str)->bool{name.strip_suffix(extension).and_then(|n|n.strip_suffix('.')).is_some_and(hex_key)}
fn proof_aux(name:&str,extension:&str)->bool{name.strip_prefix(".hue-proof-").is_some_and(|n|keyed(n,extension))}
fn stencil_stage(name:&str)->bool{
    let mut p=name.split('.');
    matches!((p.next(),p.next(),p.next(),p.next(),p.next()),(Some("stencils"),Some(pid),Some(nonce),Some("tmp"),None) if !pid.is_empty()&&!nonce.is_empty()&&pid.bytes().all(|b|b.is_ascii_digit())&&nonce.bytes().all(|b|b.is_ascii_digit()))
}
fn bucket(root:&Path,layer:&mut Layer,extension:Option<&str>)->io::Result<()> {
    let path=root.join(layer.name);
    let Some(meta)=optional(&path)? else{return Ok(());};
    if redirected(&meta){layer.status="redirected";layer.skipped_redirects+=1;return Ok(());}
    if !meta.is_dir(){layer.status="not_directory";layer.ignored(&meta);return Ok(());}
    layer.status="present";
    for entry in fs::read_dir(&path)?{
        let entry=entry?;
        let Some(meta)=optional(&entry.path())? else{layer.vanished_entries+=1;continue;};
        if redirected(&meta){layer.skipped_redirects+=1;continue;}
        let name=entry.file_name();
        let Some(name)=name.to_str() else{layer.ignored(&meta);continue;};
        if !meta.is_file(){layer.ignored(&meta);continue;}
        if extension.map_or(name=="stencils.pack",|ext|keyed(name,ext)){
            layer.artifact(meta.len());
            if let Some(audit)=&mut layer.audit{
                let result=if let Some(ext)=extension{audit_blob(&entry.path(),name,ext,meta.len(),layer.default_budget_bytes)}else{hue::native::audit_stencil_artifact(&entry.path()).unwrap_or_else(status_of_error)};
                audit.record(name,result);
            }
        }
        else if name=="lock"{layer.lock_bytes=layer.lock_bytes.saturating_add(meta.len());}
        else if extension.map_or_else(||stencil_stage(name),|_|cache_stage::recognized(name)){layer.staging(meta.len());}
        else{layer.ignored(&meta);}
    }
    Ok(())
}
const BUCKETS:[(&str,Option<&str>,u64,&str);7]=[
    ("syntax-v1",Some("ast"),64*MIB,"stored_bytes"),
    ("shaders-v1",Some("huesh"),hue::cache_limits::SHADERS,"stored_bytes"),
    ("patterns-v1",Some("mac"),64*MIB,"stored_bytes"),
    ("typed-v1",Some("ir"),64*MIB,"stored_bytes"),
    ("cranelift-objects-v1",Some("obj"),64*MIB,"stored_bytes"),
    ("cranelift-stencils-v1",None,32*MIB,"decoded_payload_bytes"),
    ("c-objects",Some("cobj"),32*MIB,"stored_bytes"),
];
pub(super) fn inspect(root:&Path,deep:bool)->io::Result<Inventory>{
    let root_meta=optional(root)?;
    if root_meta.as_ref().is_some_and(|m|redirected(m)||!m.is_dir()){
        return Err(io::Error::new(io::ErrorKind::InvalidInput,"shared cache root must be a real directory"));
    }
    let mut proofs=Layer::new("proofs-v1.json",hue::DEFAULT_PROOF_CACHE_BYTES as u64,"decoded_bytes");
    let mut other=Layer::new("other-root-entries",0,"none");
    if deep{proofs.audit=Some(Audit::default());}
    let status=if root_meta.is_some(){"present"}else{"missing"};
    if root_meta.is_some(){
        other.status="present";
        for entry in fs::read_dir(root)?{
            let entry=entry?;
            let name=entry.file_name();
            if name.to_str().is_some_and(|n|BUCKETS.iter().any(|b|b.0==n)){continue;}
            let Some(meta)=optional(&entry.path())? else{other.vanished_entries+=1;continue;};
            let name=name.to_str().unwrap_or("");
            let proof=name=="proofs-v1.json"||proof_aux(name,"lock")||proof_aux(name,"tmp");
            let layer=if proof{&mut proofs}else{&mut other};
            if redirected(&meta){layer.skipped_redirects+=1;if name=="proofs-v1.json"{layer.status="redirected";}continue;}
            if !meta.is_file(){layer.ignored(&meta);if name=="proofs-v1.json"{layer.status="not_file";}continue;}
            if name=="proofs-v1.json"{
                layer.status="present";layer.artifact(meta.len());
                if let Some(audit)=&mut layer.audit{
                    let result=match hue::inspect_proof_cache(&entry.path()){
                        Ok(report)=>match report.status{"loaded"=>("valid",report.decoded_bytes,report.entries as u64),"verifier_changed"=>("stale",report.decoded_bytes,report.entries as u64),"missing"=>("vanished",0,0),_=>("invalid",0,0)},
                        Err(e)=>status_of_error(e),
                    };
                    audit.record(name,result);
                }
            }
            else if proof_aux(name,"tmp"){layer.staging(meta.len());}
            else if proof_aux(name,"lock"){layer.lock_bytes=layer.lock_bytes.saturating_add(meta.len());}
            else{layer.ignored(&meta);}
        }
    }
    let mut layers=vec![proofs];
    for (name,extension,budget,basis) in BUCKETS{
        let mut layer=Layer::new(name,budget,basis);
        if deep{layer.audit=Some(Audit::default());}
        if root_meta.is_some(){bucket(root,&mut layer,extension)?;}
        layers.push(layer);
    }
    layers.push(other);
    let sum=|f:fn(&Layer)->u64|layers.iter().fold(0u64,|n,l|n.saturating_add(f(l)));
    let stored=sum(|l|l.stored_bytes);let staging=sum(|l|l.staging_bytes);let locks=sum(|l|l.lock_bytes);
    Ok(Inventory{schema:"hue.cache-inventory.v1",configured_budget_bytes:hue::cache_limits::configured().ok().flatten(),publication_budget_bytes:sum(|l|l.effective_publication_bytes),status,artifact_files:sum(|l|l.artifact_files),stored_bytes:stored,staging_bytes:staging,lock_bytes:locks,recognized_bytes:stored.saturating_add(staging).saturating_add(locks),ignored_entries:sum(|l|l.ignored_entries),ignored_regular_bytes:sum(|l|l.ignored_regular_bytes),skipped_redirects:sum(|l|l.skipped_redirects),vanished_entries:sum(|l|l.vanished_entries),layers})
}
