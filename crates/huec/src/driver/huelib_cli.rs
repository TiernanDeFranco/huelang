//! Build individual native slices, then package them without a host linker or SDK.
use hue::{
    Session,
    huelib::{Kind, MAX_CONTRACT_BYTES, Package, Target, sidecar_path},
    resolve::{PackageGraph, PackageKind, SourcePackage, TargetKind},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

const HELP: &str = "Usage:
  hue lib build FILE.hue --kind static|dynamic --out NATIVE_FILE
  hue lib pack NAME --kind static|dynamic --header FILE.h --windows FILE --linux FILE --macos FILE [--import-lib FILE.lib] --out FILE.huelib
  hue lib inspect FILE.huelib
  hue lib extract FILE.huelib --target windows-x64|linux-x64|macos-arm64 --out NEW_DIRECTORY
All commands accept --json. Dynamic packages require --import-lib.
Analyze the same source without building with hue check FILE.hue --library.
For exports with contracts, keep all three NATIVE_FILE.contracts.json files beside their native files when packing.";

pub(super) fn run(args: impl Iterator<Item = OsString>) -> Result<bool, String> {
    let mut args: Vec<_> = args.collect();
    let json = args.iter().any(|arg| arg == "--json");
    args.retain(|arg| arg != "--json");
    if args.is_empty() || matches!(args[0].to_str(), Some("--help" | "-h" | "help")) {
        println!("{HELP}");
        return Ok(true);
    }
    match execute(args.into_iter()) {
        Ok(report) => {
            if json {
                println!("{report}");
            } else if let Some(path) = report["output"].as_str() {
                println!("Wrote {path}");
            } else {
                println!(
                    "{} ({})",
                    report["name"].as_str().unwrap(),
                    report["kind"].as_str().unwrap()
                );
                for target in TARGETS {
                    println!(
                        "  {}: {} bytes",
                        target.as_str(),
                        report["targets"][target.as_str()]
                    );
                }
                println!("\n{}", report["header"].as_str().unwrap());
                if let Some(source) = report["bindings"]["source"].as_str() {
                    println!(
                        "Generated import declarations (not implementation source; review before trusted = true):\n{source}"
                    );
                }
                if !report["contracts"].is_null() {
                    println!(
                        "Contract table (native implementation requires trust):\n{}",
                        serde_json::to_string_pretty(&report["contracts"]).unwrap()
                    );
                }
            }
            Ok(true)
        }
        Err(message) => {
            if json {
                println!(
                    "{}",
                    json!({"status":"REJECTED","diagnostics":[{"code":"HUE-LIB001","message":message}]})
                );
            } else {
                eprintln!("error[HUE-LIB001]: {message}");
            }
            Ok(false)
        }
    }
}

const TARGETS: [Target; 3] = [Target::Windows, Target::Linux, Target::Macos];

fn execute(mut args: impl Iterator<Item = OsString>) -> Result<Value, String> {
    let action = args.next().unwrap();
    let input = args.next().ok_or(HELP)?;
    let mut options = BTreeMap::new();
    while let Some(arg) = args.next() {
        let flag = arg.to_str().filter(|s| s.starts_with("--")).ok_or(HELP)?;
        let value = args
            .next()
            .filter(|s| !s.to_string_lossy().starts_with("--"))
            .ok_or_else(|| format!("{flag} requires a value"))?;
        if options.insert(flag.to_owned(), value).is_some() {
            return Err(format!("duplicate option {flag}"));
        }
    }
    let mut required = |key: &str| {
        options
            .remove(key)
            .ok_or_else(|| format!("missing required option {key}"))
    };
    let action = action.to_str().ok_or(HELP)?;
    let mut output = None;
    if matches!(action, "build" | "pack" | "extract") {
        output = Some(PathBuf::from(required("--out")?));
    }
    let kind = if matches!(action, "pack" | "build") {
        match required("--kind")?.to_str() {
            Some("static") => Kind::Static,
            Some("dynamic") => Kind::Dynamic,
            _ => return Err("--kind must be static or dynamic".into()),
        }
    } else {
        Kind::Static
    };
    match action {
        "pack" => {
            let path = output.unwrap();
            if path
                .extension()
                .is_none_or(|extension| extension != "huelib")
            {
                return Err("a library package requires a .huelib output path".into());
            }
            let header = PathBuf::from(required("--header")?);
            let win = PathBuf::from(required("--windows")?);
            let linux = PathBuf::from(required("--linux")?);
            let macos = PathBuf::from(required("--macos")?);
            let import = if kind == Kind::Dynamic {
                Some(PathBuf::from(required("--import-lib")?))
            } else {
                None
            };
            check_extra(&options)?;
            let mut budget = 512 * 1024 * 1024;
            let mut read = |file: &Path, limit: u64| -> Result<Vec<u8>, String> {
                if path.exists() && fs::canonicalize(&path).ok() == fs::canonicalize(file).ok() {
                    return Err("the package output must not replace an input file".into());
                }
                let data = read_bounded(file, limit.min(budget))?;
                budget -= data.len() as u64;
                Ok(data)
            };
            let public = String::from_utf8(read(&header, 4 * 1024 * 1024)?)
                .map_err(|_| "the header must be UTF-8")?;
            // Binary symbol tables cannot carry the full C signature. If the
            // slices retain their Hue-generated companion headers, require the
            // same declarations and layout checks before packaging any bytes.
            for slice in [&win, &linux, &macos] {
                let sibling = slice.with_extension("h");
                if sibling.try_exists().map_err(|e| e.to_string())? {
                    let bytes = read_bounded(&sibling, 4 * 1024 * 1024)?;
                    if bytes.starts_with(b"/* Generated by Hue. C11 public interface. */")
                        && !std::str::from_utf8(&bytes)
                            .is_ok_and(|text| text.lines().eq(public.lines()))
                    {
                        return Err(format!(
                            "generated interface {} differs from --header {}",
                            sibling.display(),
                            header.display()
                        ));
                    }
                }
            }
            let mut package = Package {
                contracts: None,
                name: input.into_string().map_err(|_| "invalid package name")?,
                kind,
                header: public,
                windows: read(&win, u64::MAX)?,
                linux: read(&linux, u64::MAX)?,
                macos: read(&macos, u64::MAX)?,
                import_lib: import
                    .as_deref()
                    .map(|file| read(file, u64::MAX))
                    .transpose()?,
            };
            let [win_meta, linux_meta, mac_meta] = [&win, &linux, &macos].map(|p| sidecar_path(p));
            let sidecars = [&win_meta, &linux_meta, &mac_meta];
            let mut present = 0;
            for file in sidecars {
                match fs::symlink_metadata(file) {
                    Ok(_) => present += 1,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("cannot inspect {}: {e}", file.display())),
                }
            }
            match present {
                0 if !package.header.contains("Hue contracts required:") => {}
                3 => {
                    let mut inputs = Vec::new();
                    for file in sidecars {
                        inputs.push(read_bounded(file, MAX_CONTRACT_BYTES as u64)?);
                    }
                    package.bind_sidecars([&inputs[0], &inputs[1], &inputs[2]])?;
                }
                _ => return Err("contracted exports require a matching .contracts.json sidecar beside all three native slices".into()),
            }
            package.write(&path)?;
            Ok(
                json!({"output":path,"name":package.name,"version":package.version(),"kind":kind.as_str()}),
            )
        }
        "inspect" => {
            check_extra(&options)?;
            let package = Package::read(Path::new(&input))?;
            let mut targets = json!({});
            let (bindings, binding_error) = match package.bindings() {
                Ok(bindings) => (Some(bindings), None),
                Err(reason) => (None, Some(reason)),
            };
            for t in TARGETS {
                targets[t.as_str()] = json!(package.payload(t).len());
            }
            Ok(
                json!({"name":package.name,"kind":package.kind.as_str(),"version":package.version(),"contracts":package.contracts,"header":package.header,"bindings":bindings,"binding_error":binding_error,"targets":targets,"windows_import_bytes":package.import_lib.as_ref().map(Vec::len)}),
            )
        }
        "extract" => {
            let wanted = required("--target")?;
            let target = TARGETS
                .into_iter()
                .find(|t| t.as_str() == wanted)
                .ok_or("choose windows-x64, linux-x64, or macos-arm64")?;
            check_extra(&options)?;
            let package = Package::read(Path::new(&input))?;
            let out = output.unwrap();
            extract(&package, target, &out)?;
            Ok(
                json!({"name":package.name,"kind":package.kind.as_str(),"target":target.as_str(),"output":out}),
            )
        }
        "build" => {
            check_extra(&options)?;
            let entry = PathBuf::from(input);
            let out = output.unwrap();
            let graph = library_graph(&entry)?;
            let result = Session::check_native_library(&graph);
            if !result.diagnostics.is_empty() {
                return Err(result
                    .diagnostics
                    .iter()
                    .map(|d| d.render(&result.sources))
                    .collect::<Vec<_>>()
                    .join("\n"));
            }
            if result.project.target != TargetKind::Hosted {
                return Err("native library builds require a hosted target".into());
            }
            super::huelib_producer::produce(&result, kind, &out)?;
            let sidecar = sidecar_path(&out);
            Ok(
                json!({"output":out,"header":out.with_extension("h"),"kind":kind.as_str(),"contract_sidecar":sidecar.is_file().then_some(&sidecar)}),
            )
        }
        _ => Err(HELP.into()),
    }
}

pub(super) fn library_graph(path: &Path) -> Result<PackageGraph, String> {
    if path.extension().is_none_or(|e| e != "hue") || path.is_dir() {
        return Err("native library analysis and lib build require a .hue source entry".into());
    }
    let entry = path
        .canonicalize()
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let source_root = entry.parent().ok_or("invalid source entry")?.to_path_buf();
    Ok(PackageGraph {
        name: "library".into(),
        root: SourcePackage {
            entry,
            source_root: source_root.clone(),
            kind: PackageKind::Lib,
            dependencies: Default::default(),
        },
        dependencies: Default::default(),
        target: Some(TargetKind::Hosted),
        firmware: None,
        ape: false,
        forbid_heap: false,
        asset_limits: Default::default(),
        native_interfaces: Default::default(),
        package_dirs: [source_root].into_iter().collect(),
    })
}

fn check_extra(options: &BTreeMap<String, OsString>) -> Result<(), String> {
    if let Some(key) = options.keys().next() {
        return Err(format!("unexpected option {key}"));
    }
    Ok(())
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    if !fs::metadata(path)
        .map_err(|e| format!("cannot inspect {}: {e}", path.display()))?
        .is_file()
    {
        return Err(format!("expected a regular file: {}", path.display()));
    }
    let file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(format!(
            "invalid or oversized library input: {}",
            path.display()
        ));
    }
    let mut data = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() as u64 > limit {
        return Err("library input grew beyond size limit".into());
    }
    Ok(data)
}

fn extract(package: &Package, target: Target, dir: &Path) -> Result<(), String> {
    let name = &package.name;
    let filename = match (package.kind, target) {
        (Kind::Static, Target::Windows) => format!("{name}.lib"),
        (Kind::Static, _) => format!("lib{name}.a"),
        (Kind::Dynamic, Target::Windows) => format!("{name}.dll"),
        (Kind::Dynamic, Target::Linux) => format!("lib{name}.so"),
        (Kind::Dynamic, Target::Macos) => format!("lib{name}.dylib"),
    };
    fs::create_dir(dir)
        .map_err(|e| format!("choose a new extraction directory {}: {e}", dir.display()))?;
    let write = |file: String, bytes: &[u8]| -> Result<(), String> {
        use std::io::Write;
        let path = dir.join(file);
        File::create_new(&path)
            .and_then(|mut f| f.write_all(bytes))
            .map_err(|e| format!("cannot extract {}: {e}", path.display()))
    };
    write(format!("{name}.h"), package.header.as_bytes())?;
    if let Some(bytes) = package.sidecar(target)? {
        write(format!("{filename}.contracts.json"), &bytes)?;
    }
    write(filename, package.payload(target))?;
    if target == Target::Windows
        && let Some(import) = &package.import_lib
    {
        write(format!("{name}.lib"), import)?;
    }
    Ok(())
}
