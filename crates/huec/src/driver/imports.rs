use std::{collections::BTreeSet, ffi::OsString, fs, io::Read, path::{Path, PathBuf}};
use sha2::{Digest, Sha256};
use hue::{diag::{Diagnostic, Sources, Span}, target::{FirmwareTarget, SourceOs}, ShaderBackend};
use serde_json::json;
use super::toolchain;

pub(crate) fn run(mut args: impl Iterator<Item=OsString>) -> Result<bool,String> {
    let mut path = None;
    let mut files_list = None;
    let mut target = None;
    let mut firmware = None;
    let mut shader = None;
    let mut dxc = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--json") => (),
            Some("--files-list") if files_list.is_none() => files_list=Some(PathBuf::from(args.next().ok_or("--files-list needs a JSON file")?)),
            Some("--format") if args.next().as_deref()==Some(std::ffi::OsStr::new("json")) => (),
            Some("--target") if target.is_none() => target=Some(PathBuf::from(args.next().ok_or("--target needs a TOML file")?)),
            Some("--firmware") if firmware.is_none() => firmware=Some(args.next().as_deref().and_then(std::ffi::OsStr::to_str).and_then(FirmwareTarget::from_name).ok_or("--firmware expects x86_64-qemu")?),
            Some("--shader-backend") if shader.is_none() => shader=Some(args.next().and_then(|v|v.into_string().ok()).ok_or("--shader-backend needs vulkan, metal or d3d12")?),
            Some("--dxc") if dxc.is_none() => dxc=Some(PathBuf::from(args.next().ok_or("--dxc needs an absolute executable path")?)),
            Some(flag) if flag.starts_with('-') => return Err(format!("invalid imports option '{flag}'")),
            _ if path.is_none() => path=Some(PathBuf::from(arg)),
            _ => return Err("imports expects exactly one authored .hue file".into())
        }
    }
    if path.is_some() && files_list.is_some() {return Err("choose one authored .hue file or --files-list LIST.json".into());}
    if path.is_none() && files_list.is_none() {return Err("imports expects one authored .hue file or --files-list LIST.json".into());}
    if path.as_ref().is_some_and(|p|p.extension().and_then(std::ffi::OsStr::to_str)!=Some("hue")) { return Err("imports requires a .hue source entry, not a package or directory".into()); }
    if target.is_some() && firmware.is_some() {return Err("choose --target FILE or --firmware".into());}
    let shader = match (shader.as_deref(),dxc) {
        (None,None)=>None,
        (Some("vulkan"),None)=>Some(ShaderBackend::Vulkan),
        (Some("metal"),None)=>Some(ShaderBackend::Metal),
        (Some("d3d12"),Some(dxc)) if dxc.is_absolute() && dxc.is_file()=>Some(ShaderBackend::D3d12{dxc}),
        _=>return Err("--shader-backend expects vulkan, metal or d3d12 (requires --dxc absolute executable path)".into()),
    };
    let external=match target.as_ref().map(|p|toolchain::Target::load(p)).transpose() {
        Ok(v)=>v,
        Err(message)=>{
            if files_list.is_some() {
                return Ok(batch_error(json!({"code":"HUE-TARGET001","path":target,"message":message})));
            }
            println!("{}",json!({"schema":1,"ok":false,"imports":[],"diagnostics":[{"code":"HUE-TARGET001","path":target,"message":message}]}));
            return Ok(false)
        }
    };
    if let Some(list) = files_list {
        return Ok(run_batch(&list,external.as_ref(),firmware,shader.as_ref()));
    }
    let path=path.expect("one source path");
    let mut sources=Sources::default();
    let file=match fs::read_to_string(&path) {
        Ok(text)=>sources.add(path,text),
        Err(error)=>{
            let file=sources.add(path,String::new());
            let d=Diagnostic::error("HUE-I001",format!("Cannot read authored source: {error}"),Span::new(file,0,0));
            println!("{}",json!({"schema":1,"ok":false,"imports":[],"diagnostics":[d.json(&sources)]}));
            return Ok(false)
        }
    };
    let (report,diagnostics)=hue::resolve::authored_imports(&sources,file,
        external.as_ref().map_or_else(SourceOs::default, |t|t.os),
        external.as_ref().map(|t|&t.frontend),firmware,shader.as_ref());
    println!("{report}");
    Ok(diagnostics.is_empty())
}

// Batch admission caps are explicit rather than silently truncating a graph.
// The source limit is applied to the actual read, not only metadata length.
const MAX_FILES: usize = 4096;
const MAX_LIST_BYTES: usize = 4 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_SOURCE_BYTES: usize = 128 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>,String> {
    if !fs::metadata(path).map_err(|e|e.to_string())?.is_file() {
        return Err("expected a regular file".into());
    }
    let file=fs::File::open(path).map_err(|e|e.to_string())?;
    if !file.metadata().map_err(|e|e.to_string())?.is_file() {
        return Err("expected a regular file".into());
    }
    let mut bytes=Vec::new();
    file.take(limit as u64+1).read_to_end(&mut bytes).map_err(|e|e.to_string())?;
    if bytes.len()>limit {return Err(format!("file exceeds the {limit}-byte batch read limit"));}
    Ok(bytes)
}

fn batch_error(diagnostic: serde_json::Value) -> bool {
    println!("{}",json!({"schema":1,"ok":false,"files":[],"diagnostics":[diagnostic]}));
    false
}

fn list_error(path: &Path, message: impl Into<String>) -> bool {
    batch_error(json!({"code":"HUE-I002","path":path,"message":message.into()}))
}

fn file_error(index: usize, path: &Path, message: impl Into<String>) -> bool {
    batch_error(json!({"code":"HUE-I002","index":index,"path":path,"message":message.into()}))
}

fn run_batch(list: &Path, external: Option<&toolchain::Target>,
    firmware: Option<FirmwareTarget>, shader: Option<&ShaderBackend>) -> bool {
    let bytes=match read_bounded(list,MAX_LIST_BYTES) {
        Ok(bytes)=>bytes,
        Err(e)=>return list_error(list,format!("Cannot read authored files list: {e}")),
    };
    let names:Vec<String>=match serde_json::from_slice(&bytes) {
        Ok(names)=>names,
        Err(e)=>return list_error(list,format!("Expected a UTF-8 JSON array of source path strings: {e}")),
    };
    if names.is_empty() || names.len()>MAX_FILES {
        return list_error(list,format!("Authored files list must contain 1 to {MAX_FILES} paths"));
    }
    let mut canonical_paths=BTreeSet::new();
    let mut admitted=Vec::with_capacity(names.len());
    for (index,name) in names.into_iter().enumerate() {
        let path=PathBuf::from(name);
        if path.as_os_str().is_empty() || path.extension().and_then(std::ffi::OsStr::to_str)!=Some("hue")
            || path.to_str().is_none_or(|s|s.contains('\0') || s.len()>32768) {
            return file_error(index,&path,"Expected a UTF-8 .hue source file path");
        }
        let canonical=match fs::canonicalize(&path) {
            Ok(p)=>p,
            Err(e)=>return file_error(index,&path,format!("Cannot resolve authored source path: {e}")),
        };
        let Some(canonical_text)=canonical.to_str() else {
            return file_error(index,&path,"Canonical source path is not UTF-8");
        };
        // Windows accepts case-insensitive path aliases. Fail closed on
        // case-folded collisions even on a case-sensitive Windows directory.
        let key=if cfg!(windows) {canonical_text.to_lowercase()} else {canonical_text.to_owned()};
        if !canonical_paths.insert(key) {
            return file_error(index,&path,"Duplicate canonical authored source path");
        }
        admitted.push((path,canonical));
    }
    let mut source_bytes=0usize;
    let mut metadata_bytes=0usize;
    let mut files=Vec::with_capacity(admitted.len());
    for (index,(path,canonical)) in admitted.into_iter().enumerate() {
        let limit=MAX_FILE_BYTES.min(MAX_SOURCE_BYTES-source_bytes);
        let bytes=match read_bounded(&canonical,limit) {
            Ok(bytes)=>bytes,
            Err(e)=>return file_error(index,&path,format!("Cannot read authored source: {e}")),
        };
        source_bytes+=bytes.len();
        let sha=format!("{:x}",Sha256::digest(&bytes));
        // Hash the exact bytes consumed by the parser, without a second read
        // or newline/encoding normalization.
        let text=match String::from_utf8(bytes) {
            Ok(text)=>text,
            Err(e)=>return file_error(index,&path,format!("Authored source is not UTF-8: {e}")),
        };
        let mut sources=Sources::default();
        let file=sources.add(path.clone(),text);
        let (mut row,diagnostics)=hue::resolve::authored_imports_bounded(&sources,file,
            external.map_or_else(SourceOs::default, |t|t.os),
            external.map(|t|&t.frontend),firmware,shader,MAX_OUTPUT_BYTES-metadata_bytes);
        if !diagnostics.is_empty() {
            let mut d=diagnostics[0].json(&sources);
            d["index"]=json!(index);
            d["path"]=json!(path);
            return batch_error(d);
        }
        row["content_sha256"]=json!(sha);
        row["canonical_source"]=json!(canonical);
        let cost=serde_json::to_vec(&row).expect("serialize authored file metadata").len().saturating_add(1);
        // Reserve space for the aggregate wrapper and separators.
        if cost>MAX_OUTPUT_BYTES.saturating_sub(metadata_bytes).saturating_sub(128) {
            return file_error(index,&path,"Authored batch metadata exceeds the output budget");
        }
        metadata_bytes+=cost;
        files.push(row);
    }
    println!("{}",json!({"schema":1,"ok":true,"files":files,"diagnostics":[]}));
    true
}
