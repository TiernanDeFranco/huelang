use std::{
    ffi::OsString,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub fn run(mut args: impl Iterator<Item = OsString>) -> Result<bool, String> {
    let input = PathBuf::from(args.next().ok_or("shader expects a .huesl file")?);
    if input.as_os_str()=="--builtin" {return builtin(args);}
    if input.extension().is_none_or(|s| s != "huesl") {
        return Err("shader expects a .huesl file".into());
    }
    let mut root = None;
    let mut output = None;
    let mut backend = None;
    let mut dxc = None;
    let mut reachable_draw=false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--reachable-draw") if !reachable_draw => {reachable_draw=true;}
            Some("--root") if root.is_none() => {
                root = Some(PathBuf::from(
                    args.next().ok_or("--root needs a directory")?,
                ))
            }
            Some("--backend") if backend.is_none() => {
                backend = Some(args.next().ok_or("--backend needs vulkan, d3d12, metal or metal-bindless")?);
            }
            Some("--dxc") if dxc.is_none() => {
                dxc = Some(PathBuf::from(args.next().ok_or("--dxc needs an absolute executable path")?));
            }
            Some("--out") if output.is_none() => {
                output = Some(PathBuf::from(args.next().ok_or("--out needs a path")?))
            }
            _ => {
                return Err(format!(
                    "unexpected shader argument '{}'",
                    arg.to_string_lossy()
                ));
            }
        }
    }
    let parent = input
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let root = root.as_deref().unwrap_or(parent);
    match backend.as_ref().map(|v|v.to_str().ok_or("shader backend must be UTF-8")).transpose()?.unwrap_or("vulkan") {
        "d3d12" => {
            let dxc=dxc.ok_or("--backend d3d12 requires --dxc <absolute executable path>")?;
            let output=output.ok_or("--backend d3d12 requires --out <file.hdx>")?;
            let report=match (reachable_draw,output.extension().is_some_and(|x| x=="hue")){
                (true,true)=>hue::dxil_module_reachable_draw(&input,root,&output,&dxc)?,
                (true,false)=>hue::dxil_artifact_reachable_draw(&input,root,&output,&dxc)?,
                (false,true)=>hue::dxil_module(&input,root,&output,&dxc)?,
                (false,false)=>hue::dxil_artifact(&input,root,&output,&dxc)?,
            };
            println!("{report:#}");
            return Ok(true);
        }
        "metal" | "metal-bindless" => {
            if dxc.is_some() { return Err("--dxc is only valid for d3d12".into()); }
            let output = output.ok_or("--backend metal requires --out <file.metallib>")?;
            let native=backend.as_ref().is_some_and(|v|v=="metal-bindless");
            let report=if reachable_draw {hue::metal_artifact_reachable_draw(&input,root,&output,native)?} else if native { hue::metal_bindless_artifact(&input, root, &output)? } else { hue::metal_artifact(&input, root, &output)? };
            println!("{report:#}");
            return Ok(true);
        }
        "vulkan" => if dxc.is_some(){return Err("--dxc is only valid for d3d12".into());},
        _=>return Err("--backend requires vulkan, d3d12, metal or metal-bindless".into()),
    }
    let (report, data) = if reachable_draw {hue::shader_artifact_reachable_draw(&input,root)?} else {hue::shader_artifact(&input, root)?};
    if let Some(output) = output {
        let ext = if report["kind"] == "compute" {
            "spv"
        } else if report["kind"] == "resident_compute" {
            "hcr"
        } else {
            "hsp"
        };
        if output.extension().is_none_or(|v| v != ext) {
            return Err(format!("this shader requires a .{ext} output"));
        }
        if data.len() > 16 * 1024 * 1024 {
            return Err("shader output exceeds 16 MiB".into());
        }
        // Publish only complete artifacts, so the renderer can keep its live
        // pipeline across a failed compilation or an interrupted write.
        let tmp = output.with_extension(format!("{ext}.{}.tmp", std::process::id()));
        let mut file = fs::File::create_new(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        let result = file.write_all(&data);
        drop(file);
        if let Err(error) = result.and_then(|()| fs::rename(&tmp, &output)) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("{}: {error}", output.display()));
        }
    }
    println!("{report:#}");
    Ok(true)
}

// Explicit, sealed toolchain primitive export. No user source or custom
// compute profile goes through this path; ordinary .huesl behavior is unchanged.
fn builtin(mut args:impl Iterator<Item=OsString>)->Result<bool,String>{
    if args.next().as_deref()!=Some(std::ffi::OsStr::new("indexed-compaction")){return Err("unknown sealed shader builtin; expected indexed-compaction".into());}
    let (mut backend,mut dxc,mut out)=(None,None,None);
    while let Some(arg)=args.next(){match arg.to_str(){
        Some("--backend") if backend.is_none()=>backend=Some(args.next().ok_or("--backend needs a target")?),
        Some("--dxc") if dxc.is_none()=>dxc=Some(PathBuf::from(args.next().ok_or("--dxc needs an absolute executable path")?)),
        Some("--out") if out.is_none()=>out=Some(PathBuf::from(args.next().ok_or("--out needs a path")?)),
        _=>return Err(format!("unexpected sealed builtin argument '{}'",arg.to_string_lossy())),
    }}
    let out=out.ok_or("builtin indexed-compaction requires --out FILE.hcp")?;
    if out.extension().is_none_or(|x|x!="hcp"){return Err("sealed indexed-compaction output must have .hcp extension".into());}
    let backend=match backend.as_ref().map(|b|b.to_str().ok_or("shader backend must be UTF-8")).transpose()?.unwrap_or("vulkan"){
        "vulkan"=>{if dxc.is_some(){return Err("--dxc is only valid for d3d12".into());}hue::ShaderBackend::Vulkan},
        "d3d12"=>hue::ShaderBackend::D3d12{dxc:dxc.ok_or("--backend d3d12 requires --dxc <absolute executable path>")?},
        _=>return Err("sealed indexed-compaction requires vulkan or d3d12 backend".into()),
    };
    let (report,bytes)=hue::indexed_compaction_artifact(&backend)?;
    if bytes.len()>24*1024*1024+80{return Err("sealed compaction artifact exceeds bounded output".into());}
    let tmp=out.with_extension(format!("hcp.{}.tmp",std::process::id()));let mut file=fs::File::create_new(&tmp).map_err(|e|format!("{}: {e}",tmp.display()))?;
    let result=file.write_all(&bytes).and_then(|_|file.sync_all());drop(file);
    if let Err(e)=result.and_then(|_|fs::rename(&tmp,&out)){let _=fs::remove_file(&tmp);return Err(format!("{}: {e}",out.display()));}
    println!("{report:#}");Ok(true)
}
