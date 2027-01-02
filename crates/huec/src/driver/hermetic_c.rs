use super::{ForeignFlags, Options, Sources, Toolchain, Unit, Workspace, plain_metadata, tool_path};
use serde_json::{Value,json};
use std::{collections::{BTreeMap,BTreeSet},fs::{self,File,OpenOptions,FileTimes},io::{Read,Write},os::windows::{fs::OpenOptionsExt,io::AsRawHandle},path::{Path,PathBuf},sync::{OnceLock,atomic::{AtomicUsize,Ordering}},time::{UNIX_EPOCH,Duration}};
const MAX_FILES:usize=8192;
const MAX_BYTES:usize=256*1024*1024;
const MAX_FILE:usize=32*1024*1024;
const POLICY:&[u8]=b"Hue closed C input snapshot v6\0";
const FIXED_TIME:u64=946684800;
#[repr(C)]
struct FileInfo {attrs:u32,creation:[u32;2],access:[u32;2],write:[u32;2],volume:u32,size_high:u32,size_low:u32,links:u32,index_high:u32,index_low:u32}
#[link(name="kernel32")]
unsafe extern "system" {fn GetFileInformationByHandle(handle:*mut core::ffi::c_void,info:*mut FileInfo)->i32;fn GetFinalPathNameByHandleW(handle:*mut core::ffi::c_void,path:*mut u16,size:u32,flags:u32)->u32;}
fn name(p:&Path)->Result<String,String>{
 let p=tool_path(p);let s=p.to_str().ok_or("hermetic C path is not Unicode")?.replace('\\',"/");
 let b=s.as_bytes();if b.len()<3||!b[0].is_ascii_alphabetic()||&b[1..3]!=b":/"||!s.is_ascii()||s.len()>3&&s[3..].split('/').any(|x|x.is_empty()||x=="."||x==".."||x.contains(':')||x.ends_with('.')||x.ends_with(' ')){return Err(format!("unsupported hermetic C path {s}"))}Ok(s)
}
fn checked(path:&Path)->Result<PathBuf,String>{
 let p=fs::canonicalize(path).map_err(|e|format!("{}: {e}",path.display()))?;let _=name(&p)?;
 // Reject redirected ancestors, not just the leaf. Canonical spelling is
 // retained for the virtual namespace and checked again on each file handle.
 for a in path.ancestors(){if a.as_os_str().is_empty(){continue;}plain_metadata(a).map_err(|e|e.to_string())?;}
 Ok(p)
}
fn explicit_root(path:&Path)->Result<PathBuf,String>{
 if path.as_os_str().is_empty()||path.components().any(|c|matches!(c,std::path::Component::ParentDir|std::path::Component::CurDir)){return Err("hermetic C root must be an explicit nonescaping directory".into())}
 let p=checked(path)?;if p.parent().is_none()||!plain_metadata(&p).map_err(|e|e.to_string())?.is_dir(){return Err("hermetic C root must be an existing non-drive directory".into())}Ok(p)
}
pub(super) fn validate_roots(roots:&[PathBuf])->Result<(),String>{for p in roots{explicit_root(p)?;}Ok(())}
fn verify_handle(f:&File,path:&Path,directory:bool)->Result<(),String>{
 let mut i=std::mem::MaybeUninit::<FileInfo>::uninit();if unsafe{GetFileInformationByHandle(f.as_raw_handle(),i.as_mut_ptr())}==0{return Err("cannot identify hermetic input handle".into())}let i=unsafe{i.assume_init()};
 if i.attrs&0x400!=0||(i.attrs&0x10!=0)!=directory||(!directory&&i.links!=1){return Err(format!("hermetic input is linked or not regular: {}",path.display()))}
 let mut buf=[0u16;32768];let n=unsafe{GetFinalPathNameByHandleW(f.as_raw_handle(),buf.as_mut_ptr(),buf.len() as u32,0)} as usize;
 if n==0||n>=buf.len(){return Err("cannot resolve hermetic input handle".into())}
 let final_path=PathBuf::from(String::from_utf16(&buf[..n]).map_err(|_|"invalid hermetic input path")?);
 if !name(&final_path)?.eq_ignore_ascii_case(&name(path)?){return Err("hermetic source path changed during capture".into())}Ok(())
}
fn open_input(path:&Path)->Result<File,String>{
 let f=OpenOptions::new().read(true).share_mode(1).custom_flags(0x00200000).open(path).map_err(|e|format!("cannot freeze hermetic input {}: {e}",path.display()))?;verify_handle(&f,path,false)?;Ok(f)
}
// These paths will be published by this build. Reject redirected ancestors
// of the original requested spelling before resolving the output parent.
pub(super) fn validate_output_paths<'a>(paths:impl Iterator<Item=&'a Path>)->Result<(),String>{
 for p in paths{for a in p.ancestors(){if a.as_os_str().is_empty(){continue;}match plain_metadata(a){
  Ok(m) if a==p&&m.is_file()||a!=p&&m.is_dir()=>{},
  Err(e) if a==p&&e.kind()==std::io::ErrorKind::NotFound=>{},
  Ok(_)=>return Err("hermetic output is not a regular file or directory parent".into()),Err(e)=>return Err(e.to_string())
 }}}
 Ok(())
}
fn open_dir(path:&Path)->Result<File,String>{
 let f=OpenOptions::new().access_mode(0x81).share_mode(1).custom_flags(0x02200000).open(path).map_err(|e|format!("cannot freeze hermetic directory {}: {e}",path.display()))?;verify_handle(&f,path,true)?;Ok(f)
}
// Exactly the current lock-proven workspace and explicitly selected output
// files are reserved. Never ignore paths by basename/extension or pattern.
struct Reserved{workspace:String,outputs:BTreeSet<String>}
impl Reserved{
 fn contains(&self,path:&Path)->Result<bool,String>{
  let key=name(path)?.to_ascii_lowercase();
  Ok(self.contains_key(&key))
 }
 fn contains_key(&self,key:&str)->bool{key==self.workspace||key.strip_prefix(&self.workspace).is_some_and(|rest|rest.starts_with('/'))||self.outputs.contains(key)}
 fn include_child(&self,path:&Path)->Result<bool,String>{
  if !self.contains(path)?{return Ok(true)}
  // Validate even omitted entries. Actual workspace/output locks are kept
  // separately; no reservation is allowed to mask a reparse or special file.
  let key=name(path)?.to_ascii_lowercase();
  let m=plain_metadata(path).map_err(|e|e.to_string())?;
  if key==self.workspace&&!m.is_dir()||key!=self.workspace&&!m.is_file(){return Err("hermetic reserved path changed type".into())}
  Ok(false)
 }
}
struct Entry{virtual_name:String,physical:Option<String>,length:u64,digest:[u8;32],modified:u128}
struct Pending{physical:PathBuf,virtual_name:String}
struct Captured{key:String,entry:Entry,lock:File}
fn capture_file(key:&str,p:&Pending,bytes:&AtomicUsize)->Result<Captured,String>{
 // Actual opened handles keep the same final-path, type, link and share
 // checks as before. Reserve the exact locked lengths before reading;
 // workers cannot exceed the global namespace byte bound in aggregate.
 let mut f=open_input(&p.physical)?;let meta=f.metadata().map_err(|e|e.to_string())?;let n=usize::try_from(meta.len()).map_err(|_|"hermetic C file exceeds byte budget")?;
 if n>MAX_FILE||bytes.fetch_update(Ordering::Relaxed,Ordering::Relaxed,|used|used.checked_add(n).filter(|total|*total<=MAX_BYTES)).is_err(){return Err("hermetic C input snapshot exceeds bounded file/byte budget".into())}
 let modified=meta.modified().map_err(|e|e.to_string())?.duration_since(UNIX_EPOCH).map_err(|_|"unsupported hermetic timestamp")?.as_nanos();let mut h=blake3::Hasher::new();let mut b=[0u8;64*1024];let mut count=0usize;loop{let got=f.read(&mut b).map_err(|e|e.to_string())?;if got==0{break;}count+=got;if count>n{return Err("hermetic input changed while reading".into())}h.update(&b[..got]);}if count!=n{return Err("hermetic input changed while reading".into())}
 Ok(Captured{key:key.to_owned(),entry:Entry{virtual_name:p.virtual_name.clone(),physical:Some(name(&p.physical)?),length:n as u64,digest:*h.finalize().as_bytes(),modified},lock:f})
}
fn capture_chunk(chunk:&[(String,Pending)],bytes:&AtomicUsize)->Result<Vec<Captured>,String>{
 chunk.iter().map(|(key,p)|capture_file(key,p,bytes)).collect()
}
struct Capture{reserved:Reserved,entries:BTreeMap<String,Entry>,pending:BTreeMap<String,Pending>,seen:BTreeSet<String>,source_locks:Vec<File>,dir_locks:BTreeMap<String,File>,dirs:Vec<(PathBuf,Vec<std::ffi::OsString>)>}
impl Capture{
 fn lock_ancestors(&mut self,path:&Path)->Result<(),String>{for a in path.ancestors(){if a.as_os_str().is_empty(){continue;}let k=name(a)?.to_ascii_lowercase();if !self.dir_locks.contains_key(&k){self.dir_locks.insert(k,open_dir(a)?);}}Ok(())}
 fn file(&mut self,physical:&Path,virtual_name:String)->Result<(),String>{
  let key=virtual_name.to_ascii_lowercase();if let Some(e)=self.pending.get(&key){if e.virtual_name!=virtual_name||name(&e.physical)?!=name(physical)?{return Err("case-insensitive hermetic path alias".into())}return Ok(())}
  if self.entries.contains_key(&key){return Err("case-insensitive hermetic file/directory alias".into())}
  if self.entries.len()+self.pending.len()>=MAX_FILES{return Err("hermetic C namespace exceeds entry budget".into())}
  self.pending.insert(key,Pending{physical:physical.to_owned(),virtual_name});Ok(())
 }
 fn finish_files(&mut self,jobs:usize)->Result<(),String>{
  let pending=std::mem::take(&mut self.pending).into_iter().collect::<Vec<_>>();
  if pending.is_empty(){return Ok(())}
  // All directory handles remain locked throughout this phase. Actual file
  // handles remain locked until after C, and the original membership reread
  // follows after every worker joins. Never publish a partial snapshot.
  let bytes=AtomicUsize::new(0);let workers=jobs.clamp(1,4).min(pending.len());let width=pending.len().div_ceil(workers);
  let captured=std::thread::scope(|scope|->Result<Vec<Captured>,String>{
   let mut chunks=pending.chunks(width);let first=chunks.next().ok_or("missing hermetic capture chunk")?;let mut slots=Vec::new();
   for chunk in chunks{
    let bytes=&bytes;
    match std::thread::Builder::new().spawn_scoped(scope,move||capture_chunk(chunk,bytes)){
     Ok(handle)=>slots.push(Ok(handle)),
     Err(_)=>slots.push(Err(capture_chunk(chunk,bytes))),
    }
   }
   let mut results=vec![capture_chunk(first,&bytes)];
   // Always join every worker, including after a failed chunk; report an
   // error without allowing a scoped-thread panic to bypass diagnostics.
   for slot in slots{results.push(match slot{Ok(handle)=>handle.join().map_err(|_|"hermetic C capture worker failed".to_owned()).and_then(|result|result),Err(result)=>result});}
   // Join and merge in stable namespace order, never completion order.
   let mut output=Vec::new();for result in results{output.extend(result?);}Ok(output)
  })?;
  for c in captured{if self.entries.insert(c.key,c.entry).is_some(){return Err("case-insensitive hermetic file/directory alias".into())}self.source_locks.push(c.lock);}
  Ok(())
 }
 fn dir(&mut self,path:&Path)->Result<(),String>{
  let p=checked(path)?;let virtual_name=name(&p)?;let key=virtual_name.to_ascii_lowercase();if self.reserved.contains_key(&key){return Err("C input root overlaps this build reserved output/workspace".into())}if !self.seen.insert(key.clone()){if self.entries.get(&key).is_some_and(|e|e.virtual_name!=virtual_name){return Err("case-insensitive hermetic directory alias".into())}return Ok(())}
  self.lock_ancestors(&p)?;if self.entries.len()+self.pending.len()>=MAX_FILES{return Err("hermetic C namespace exceeds entry budget".into())}if self.pending.contains_key(&key){return Err("case-insensitive hermetic file/directory alias".into())}self.entries.insert(key,Entry{virtual_name,physical:None,length:0,digest:[0;32],modified:0});
  let mut children=Vec::new();for child in fs::read_dir(&p).map_err(|e|e.to_string())?{let child=child.map_err(|e|e.to_string())?;if self.reserved.include_child(&child.path())?{children.push(child)}}children.sort_by_key(|x|x.file_name());self.dirs.push((p.clone(),children.iter().map(|x|x.file_name()).collect()));
  for child in children{let q=child.path();let m=plain_metadata(&q).map_err(|e|e.to_string())?;if m.is_dir(){self.dir(&q)?}else if m.is_file(){self.file(&q,name(&q)?)?}else{return Err("unsupported hermetic namespace entry".into())}}Ok(())
 }
}
#[derive(Default)]struct Tree{children:BTreeMap<String,Tree>,file:Option<String>}
impl Tree{
 fn insert(&mut self,parts:&[&str],file:Option<String>)->Result<(),String>{if parts.is_empty(){if file.is_some()&&(!self.children.is_empty()||self.file.is_some()){return Err("conflicting hermetic virtual entry".into())}if file.is_some(){self.file=file}return Ok(())}if self.file.is_some(){return Err("hermetic file/directory alias".into())}self.children.entry(parts[0].into()).or_default().insert(&parts[1..],file)}
 fn json(self,name:String)->Value{if let Some(p)=self.file{json!({"type":"file","name":name,"external-contents":p})}else{json!({"type":"directory","name":name,"contents":self.children.into_iter().map(|(n,t)|t.json(n)).collect::<Vec<_>>()})}}
}
struct Materialized{overlay:PathBuf,_lock:File}
pub(super) struct Snapshot{pub(super) digest:[u8;32],pub(super) virtual_scratch:PathBuf,entries:BTreeMap<String,Entry>,scratch:PathBuf,materialized:OnceLock<Result<Materialized,String>>,asm_system_paths:OnceLock<Result<Vec<PathBuf>,String>>,_tool_locks:Vec<File>,_dir_locks:BTreeMap<String,File>,_source_locks:Vec<File>}
impl Snapshot{
 pub(super) fn capture(work:&Workspace,tools:&Toolchain,sources:&Sources,units:&[Unit],options:&Options,flags:&ForeignFlags,outputs:&[&PathBuf])->Result<Self,String>{
  let workspace_root=checked(&work.root)?;
  // Workspace::open already verified the OWNER byte marker and keeps this
  // exact handle locked. Confirm its physical path and non-link identity.
  verify_handle(&work._root_lock,&workspace_root.join("owner"),false)?;
  let mut c=Capture{reserved:Reserved{workspace:name(&workspace_root)?.to_ascii_lowercase(),outputs:BTreeSet::new()},entries:BTreeMap::new(),pending:BTreeMap::new(),seen:BTreeSet::new(),source_locks:Vec::new(),dir_locks:BTreeMap::new(),dirs:Vec::new()};let mut roots=BTreeSet::new();
  c.lock_ancestors(&workspace_root)?;
  let mut reserved_files=BTreeMap::new();
  for p in outputs{
   let parent=checked(p.parent().ok_or("missing hermetic output parent")?)?;
   c.lock_ancestors(&parent)?;
   let p=parent.join(p.file_name().ok_or("missing hermetic output filename")?);
   let key=name(&p)?.to_ascii_lowercase();
   if c.reserved.contains_key(&key){if c.reserved.outputs.contains(&key){continue;}return Err("hermetic output overlaps workspace".into())}
   c.reserved.outputs.insert(key.clone());
   reserved_files.insert(key,p);
  }
  // Existing output bytes are not input data. Hold the regular single-link
  // handle read-only until C finishes, then normal publication may replace it.
  let mut reserved_locks=BTreeMap::new();
  for (key,p) in &reserved_files{match plain_metadata(p){
   Ok(m) if m.is_file()=>{reserved_locks.insert(key.clone(),open_input(p)?);},
   Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{},
   Ok(_)=>return Err("hermetic output must be a regular file".into()),Err(e)=>return Err(e.to_string())
  }}
  for p in &options.c_includes{roots.insert(checked(p)?);}for p in &flags.include_dirs{roots.insert(p.clone());}
  for p in &options.c_hermetic_roots{roots.insert(explicit_root(p)?);}
  for u in units{if u.foreign.is_none()||!u.path.is_absolute(){continue;}let p=checked(&u.path)?;if c.reserved.contains(&p)?{return Err("C source overlaps this build reserved output/workspace".into())}roots.insert(p.parent().ok_or("C source has no parent")?.to_owned());if let Some(s)=u.foreign.and_then(|o|sources.files.get(o.file)){let p=checked(&s.path)?;if c.reserved.contains(&p)?{return Err("C origin overlaps this build reserved output/workspace".into())}roots.insert(p.parent().ok_or("C origin has no parent")?.to_owned());}}
  let driver=Path::new(&tools.driver);let bin=driver.parent().ok_or("missing bundled C bin")?;let sysroot=bin.parent().ok_or("missing bundled C sysroot")?;
  let mut tool_locks=Vec::new();for e in fs::read_dir(bin).map_err(|e|e.to_string())?{let p=e.map_err(|e|e.to_string())?.path();if p.extension().and_then(|x|x.to_str()).is_some_and(|x|["exe","dll","cfg"].iter().any(|y|x.eq_ignore_ascii_case(y))){tool_locks.push(open_input(&checked(&p)?)?);}}
  c.lock_ancestors(&checked(bin)?)?;c.lock_ancestors(&checked(&work.dir)?)?;
  for p in [sysroot.join("include"),sysroot.join("x86_64-w64-mingw32/include"),sysroot.join("x86_64-w64-mingw32/usr/include")]{if p.is_dir(){roots.insert(checked(&p)?);}}
  for p in fs::read_dir(sysroot.join("lib/clang")).map_err(|e|e.to_string())?{let p=p.map_err(|e|e.to_string())?.path().join("include");if p.is_dir(){roots.insert(checked(&p)?);}}
  for root in roots{c.dir(&root)?;}
  let scratch=checked(&work.dir)?;let virtual_scratch=tool_path(&checked(&work.root)?).join("hermetic-virtual-inputs-v1");
  // The virtual staging name is stable across private run directories. Only
  // exact regular staged inputs present before any worker starts are admitted.
  for e in fs::read_dir(&scratch).map_err(|e|e.to_string())?{let e=e.map_err(|e|e.to_string())?;let p=e.path();if plain_metadata(&p).map_err(|e|e.to_string())?.is_file(){
    // Only compiler-owned private staging gets a fixed timestamp, to keep
    // generated bytes' virtual identity stable across repeated runs.
    let f=OpenOptions::new().write(true).open(&p).map_err(|e|e.to_string())?;f.set_times(FileTimes::new().set_modified(UNIX_EPOCH+Duration::from_secs(FIXED_TIME))).map_err(|e|e.to_string())?;drop(f);c.file(&p,name(&virtual_scratch.join(e.file_name()))?)?;
  }}
  c.finish_files(options.jobs.unwrap_or_else(||std::thread::available_parallelism().map_or(1,usize::from)))?;
  for (dir,prior) in &c.dirs{let mut now=Vec::new();for e in fs::read_dir(dir).map_err(|e|e.to_string())?{let e=e.map_err(|e|e.to_string())?;if c.reserved.include_child(&e.path())?{now.push(e.file_name())}}now.sort();if &now!=prior{return Err("hermetic input namespace changed during capture".into())}}
  // If an initially absent reserved output appeared during capture, fail
  // rather than silently admitting a new/unverified alias. No lookup in the
  // closed VFS can see later creation of a reserved output.
  for (key,p) in &reserved_files{if let Some(f)=reserved_locks.get(key){verify_handle(f,p,false)?;}else{match plain_metadata(p){Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{},_=>return Err("hermetic reserved output appeared during capture".into())}}}
  c.source_locks.extend(reserved_locks.into_values());
  let mut h=blake3::Hasher::new();h.update(POLICY);
  h.update(&(c.reserved.workspace.len() as u64).to_le_bytes());h.update(c.reserved.workspace.as_bytes());
  h.update(&(c.reserved.outputs.len() as u64).to_le_bytes());for p in &c.reserved.outputs{h.update(&(p.len() as u64).to_le_bytes());h.update(p.as_bytes());}
  for e in c.entries.values(){let n=e.virtual_name.as_bytes();h.update(&(n.len() as u64).to_le_bytes());h.update(n);h.update(&[u8::from(e.physical.is_some())]);h.update(&e.length.to_le_bytes());h.update(&e.digest);h.update(&e.modified.to_le_bytes());}
  Ok(Self{digest:*h.finalize().as_bytes(),virtual_scratch,entries:c.entries,scratch,materialized:OnceLock::new(),asm_system_paths:OnceLock::new(),_tool_locks:tool_locks,_dir_locks:c.dir_locks,_source_locks:c.source_locks})
 }
 // The bundled driver normally forwards user and implicit include search
 // dirs to cc1 for C input; its .i driver path drops those flags. Recover
 // the actual locked resource directory and restore only this SDK's exact
 // observed MinGW search order for the uncached assembler fallback.
 pub(super) fn asm_system_paths(&self,tools:&Toolchain)->Result<&[PathBuf],String>{
  self.asm_system_paths.get_or_init(||{
   let bin=Path::new(&tools.driver).parent().ok_or("missing bundled C bin")?;
   let sysroot=checked(bin.parent().ok_or("missing bundled C sysroot")?)?;
   let output=tools.command(&self.scratch).arg("-print-resource-dir").output().map_err(|e|e.to_string())?;
   if !output.status.success(){return Err("cannot query locked bundled C resource directory".into())}
   let text=String::from_utf8(output.stdout).map_err(|_|"invalid bundled C resource directory")?;
   let text=text.trim();if text.is_empty()||text.lines().count()!=1{return Err("unexpected bundled C resource directory".into())}
   let resource=checked(Path::new(text))?;
   let clang_root=checked(&sysroot.join("lib/clang"))?;
   let resource_parent=resource.parent().ok_or("missing bundled C resource parent")?;
   if !name(resource_parent)?.eq_ignore_ascii_case(&name(&clang_root)?){return Err("bundled C resource directory escaped locked SDK".into())}
   let mut paths=Vec::new();
   for (i,p) in [resource.join("include"),sysroot.join("x86_64-w64-mingw32/include"),sysroot.join("x86_64-w64-mingw32/usr/include"),sysroot.join("include")].into_iter().enumerate(){
    match plain_metadata(&p){
     Ok(m) if m.is_dir()=>{let p=checked(&p)?;let key=name(&p)?.to_ascii_lowercase();if !self.entries.get(&key).is_some_and(|e|e.physical.is_none()){return Err("bundled assembler search directory was not captured".into())}paths.push(p);},
     Err(e) if i!=0&&e.kind()==std::io::ErrorKind::NotFound=>{},
     Ok(_)=>return Err("bundled assembler search path is not a directory".into()),Err(e)=>return Err(e.to_string())
    }
   }
   Ok(paths)
  }).as_ref().map(Vec::as_slice).map_err(Clone::clone)
 }
 pub(super) fn overlay(&self)->Result<&Path,String>{self.materialized.get_or_init(||self.materialize()).as_ref().map(|x|x.overlay.as_path()).map_err(Clone::clone)}
 fn materialize(&self)->Result<Materialized,String>{
  let mut tree=Tree::default();
  for e in self.entries.values(){let names=e.virtual_name.split('/').collect::<Vec<_>>();tree.insert(&names,e.physical.clone())?;}
  // Clang on Windows does not accept a nested virtual drive-root entry.
  // Emit explicit top-level absolute subtrees, preserving exact file roots.
  let mut roots=Vec::new();for (drive,t) in tree.children{if t.file.is_some(){return Err("invalid drive-root input".into())}for (n,t) in t.children{roots.push(t.json(format!("{drive}/{n}")));}}
  let overlay=self.scratch.join("hermetic-overlay.json");let mut f=OpenOptions::new().write(true).create_new(true).open(&overlay).map_err(|e|e.to_string())?;let bytes=serde_json::to_vec(&json!({"version":0,"case-sensitive":false,"use-external-names":false,"redirecting-with":"redirect-only","roots":roots})).map_err(|e|e.to_string())?;f.write_all(&bytes).map_err(|e|e.to_string())?;drop(f);let mut f=open_input(&overlay)?;let mut check=Vec::new();f.read_to_end(&mut check).map_err(|e|e.to_string())?;if check!=bytes{return Err("hermetic overlay changed before use".into())}Ok(Materialized{overlay:tool_path(&overlay).into_owned(),_lock:f})
 }
}
// Only exact closed instruction templates from the bundled MinGW intrinsics
// and ordinary symbol aliases are admitted. Unknown/escaped assembler is
// compiled through the ordinary uncached path, never given a fast reference.
fn closed_template(b:&[u8])->bool{
 // Exact project-vendored Zstd unity decoder/encoder templates. Alignment
 // directives are numeric-only; cpuid and cmp/cmov encode no file operations.
 // The one raw escaped literal sequence is matched byte-for-byte, not decoded
 // as a general C string. Unknown escapes/directives remain uncached.
 matches!(b,b"cpuid"|b".p2align 3"|b".p2align 4"|b".p2align 5"|b".p2align 6"|br"cmp %1, %2\ncmova %3, %0\n"|b""|b"bsf{l %[Mask],%[Index] | %[Index],%[Mask]}"|b"bsf{q %[Mask],%[Index] | %[Index],%[Mask]}"|b"bsr{l %[Mask],%[Index] | %[Index],%[Mask]}"|b"bsr{q %[Mask],%[Index] | %[Index],%[Mask]}"|b"btc{l %[Offset],%[Base] | %[Base],%[Offset]}"|b"btc{q %[Offset],%[Base] | %[Base],%[Offset]}"|b"btr{l %[Offset],%[Base] | %[Base],%[Offset]}"|b"btr{q %[Offset],%[Base] | %[Base],%[Offset]}"|b"bts{l %[Offset],%[Base] | %[Base],%[Offset]}"|b"bts{q %[Offset],%[Base] | %[Base],%[Offset]}"|b"bt{l %[Offset],%[Base] | %[Base],%[Offset]}"|b"bt{q %[Offset],%[Base] | %[Base],%[Offset]}"|b"encls"|b"enclu"|b"enclv"|b"hreset $0"|b"int {$}0x29"|b"int {$}0x2c"|b"int {$}3"|b"lock btc{l %[Offset],%[Base] | %[Base],%[Offset]}"|b"lock btc{q %[Offset],%[Base] | %[Base],%[Offset]}"|b"lock btr{l %[Offset],%[Base] | %[Base],%[Offset]}"|b"lock btr{q %[Offset],%[Base] | %[Base],%[Offset]}"|b"lock bts{l %[Offset],%[Base] | %[Base],%[Offset]}"|b"lock bts{q %[Offset],%[Base] | %[Base],%[Offset]}"|b"mov{b %%gs:%a[offset], %[ret] | %[ret], gs:[%[offset]] }"|b"mov{b %[Data], %%gs:%a[offset] | gs:[%[offset]], %[Data] }"|b"mov{l %%gs:%a[offset], %[ret] | %[ret], gs:[%[offset]] }"|b"mov{l %[Data], %%gs:%a[offset] | gs:[%[offset]], %[Data] }"|b"mov{q %%gs:%a[offset], %[ret] | %[ret], gs:[%[offset]] }"|b"mov{q %[Data], %%gs:%a[offset] | gs:[%[offset]], %[Data] }"|b"mov{w %%gs:%a[offset], %[ret] | %[ret], gs:[%[offset]] }"|b"mov{w %[Data], %%gs:%a[offset] | gs:[%[offset]], %[Data] }"|b"pconfig"|b"rep movs{b|b}"|b"rep movs{l|d}"|b"rep movs{q|q}"|b"rep movs{w|w}"|b"rep stos{b|b}"|b"rep stos{l|d}"|b"rep stos{q|q}"|b"rep stos{w|w}")
}
pub(super) fn closed_asm(p:&Path)->bool{
 let Ok(b)=fs::read(p)else{return false};let mut i=0;let ident=|c:u8|c.is_ascii_alphanumeric()||c==b'_'||c==b'$';let ws=|i:&mut usize|while b.get(*i).is_some_and(u8::is_ascii_whitespace){*i+=1;};
 while i<b.len(){
   if matches!(b[i],b'\"'|b'\''){let q=b[i];i+=1;while i<b.len(){let c=b[i];i+=1;if c==q{break}if c==b'\\'{i=i.saturating_add(1)}}}
   else if b.get(i..i+2)==Some(b"/*"){i+=2;while i+1<b.len()&&b.get(i..i+2)!=Some(b"*/"){i+=1;}i=i.saturating_add(2);}
   else if b.get(i..i+2)==Some(b"//"){i+=2;while i<b.len()&&b[i]!=b'\n'{i+=1;}}
   else if ident(b[i]){let a=i;while i<b.len()&&ident(b[i]){i+=1}if !matches!(&b[a..i],b"asm"|b"__asm"|b"__asm__"){continue;}
    ws(&mut i);let mut volatile=false;for word in [b"__volatile__".as_slice(),b"__volatile",b"volatile"]{if b.get(i..i+word.len())==Some(word)&&!b.get(i+word.len()).is_some_and(|c|ident(*c)){i+=word.len();volatile=true;break;}}
    ws(&mut i);if b.get(i)!=Some(&b'('){return false}i+=1;ws(&mut i);if b.get(i)!=Some(&b'\"'){return false}let mut text=Vec::new();
    while b.get(i)==Some(&b'\"'){i+=1;while b.get(i).is_some_and(|c|*c!=b'\"'){let c=b[i];if !c.is_ascii()||c==b'\n'||c==b'\r'||text.len()>=256{return false}if c==b'\\'{if b.get(i+1)!=Some(&b'n')||text.len()>=255{return false}text.extend_from_slice(b"\\n");i+=2;continue;}text.push(c);i+=1;}if b.get(i)!=Some(&b'\"'){return false}i+=1;ws(&mut i);}
    if b.get(i)==Some(&b')')&&!volatile&&text.iter().all(|c|ident(*c)||*c==b'.'||*c==b'@'){continue;}
    if !matches!(b.get(i),Some(b')'|b':'))||!closed_template(&text){return false;}
   }else{i+=1}
 }true
}
