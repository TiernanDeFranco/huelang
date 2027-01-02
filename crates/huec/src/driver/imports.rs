use std::{ffi::OsString, fs, path::PathBuf};
use hue::{diag::{Diagnostic, Sources, Span}, target::{FirmwareTarget, SourceOs}, ShaderBackend};
use serde_json::json;
use super::toolchain;

pub(crate) fn run(mut args: impl Iterator<Item=OsString>) -> Result<bool,String> {
    let mut path = None;
    let mut target = None;
    let mut firmware = None;
    let mut shader = None;
    let mut dxc = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--json") => (),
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
    let path=path.ok_or("imports expects one authored .hue file")?;
    if path.extension().and_then(std::ffi::OsStr::to_str)!=Some("hue") { return Err("imports requires a .hue source entry, not a package or directory".into()); }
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
            println!("{}",json!({"schema":1,"ok":false,"imports":[],"diagnostics":[{"code":"HUE-TARGET001","path":target,"message":message}]}));
            return Ok(false)
        }
    };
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
