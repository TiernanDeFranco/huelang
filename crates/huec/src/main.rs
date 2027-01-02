use hue::{
    Check, Session, Settings, diag::Sources, ir::Terminator, syntax, target::FirmwareTarget,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

#[path = "driver/assert_tests.rs"]
mod assert_tests;
#[path = "driver/audit.rs"]
mod audit;
#[path = "driver/audit_policy.rs"]
mod audit_policy;
#[path = "driver/build.rs"]
mod build;
#[path = "driver/cache_inventory.rs"]
mod cache_inventory;
#[path = "driver/huelib_cli.rs"]
mod huelib_cli;
#[path = "driver/huelib_producer.rs"]
mod huelib_producer;
#[path = "driver/lint.rs"]
mod lint;
#[path = "driver/package.rs"]
mod package;
#[path = "driver/schedule.rs"]
mod schedule;
#[path = "driver/shader.rs"]
mod shader;
#[path = "driver/size.rs"]
mod size;
#[path = "driver/imports.rs"]
mod imports;
#[path = "driver/installed_toolchain.rs"]
mod installed_toolchain;
#[path = "driver/toolchain.rs"]
mod toolchain;

const USAGE: &str = "Hue compiler
Usage: hue <check|verify|expand|ir|symbols|doc> [project-or-package] [options]
       hue <lex|parse> FILE [options]
       hue imports FILE.hue | --files-list LIST.json [--json] [--target FILE|--firmware x86_64-qemu] [--shader-backend NAME]
       hue highlight <file.hue|->
       hue shader FILE.huesl [--root SOURCE_DIR] [--reachable-draw] [--out FILE.hsp|FILE.spv|FILE.hcr]
       hue shader FILE.huesl --backend d3d12 --dxc FILE [--reachable-draw] --out FILE.hdx|FILE.hue|FILE.hcr
       hue shader FILE.huesl --backend metal [--reachable-draw] --out FILE.metallib
       hue shader FILE.huesl --backend metal-bindless [--reachable-draw] --out FILE.metallib
       hue shader --builtin indexed-compaction [--backend vulkan|d3d12] [--dxc FILE] --out FILE.hcp
       hue test FILE.hue [--json]
       hue lint <file-or-project> [--fix] [options]
       hue query <file-or-project> <name> [options]
       hue build [project-or-package] [--all] [--out FILE] [options]
       hue bundle [project-or-package] [--out FILE.com] [--install-ape] [options]
       hue run [project-or-package] [options] [-- program-arguments]
       hue size FILE [--compare FILE] [--map FILE] [--compare-map FILE] [--top N] [--json]
       hue lib <build|pack|inspect|extract> [options] (see hue lib --help)
       hue lock [project-or-hue.toml] [--json]
       hue toolchain <status|install|update> [PORTABLE_DIR] [--data-root DIR] [--json]
       hue cache <stats|prune> FILE [--json]
       hue cache <inventory|audit> [DIR] [--json]
       hue bindgen <header.h> [--abi sysv64|win64|aapcs64|apple_arm64] [--ast ast.json] [--json]
  --events                     Stream versioned compiler events as JSON lines (check/verify)
  --json                       Emit structured JSON
  --symbols-prefix PREFIX      List only qualified symbols with this prefix
  --library                    Analyze FILE.hue as for lib build (check, verify, symbols, doc, lint)
  --memory                     Report source-level storage reservations (check or verify)
  --timings                    Report phase times and verification cache counts
  --repeat N                   Check N times in one session
  --shared-cache DIR           Override the installed per-user proof and object cache
                               (or set HUE_CACHE_DIR to a trusted local directory)
  --proof-cache FILE           Reuse verified proofs from a trusted local file
  --proof-cache-budget BYTES   Set the proof snapshot budget (0..16777216)
  --cache-explain              Report each function's verification cache decision
  --clean                      Check with fresh caches and skip the persistent file
  --c-include DIRECTORY        Add a C include search directory (repeatable)
  --c-clang PATH               Select the development C header parser
  --c-library-path DIRECTORY   Add a C library search directory (build only, repeatable)
  --c-define NAME[=VALUE]       Define a foreign C preprocessor macro (repeatable)
  --c-cache                    Reuse eligible native C objects (Windows or Apple Silicon)
  --c-hermetic-cache           Windows: closed snapshot of external C inputs; skip repeat preprocessing
  --c-hermetic-root DIRECTORY  Add explicit snapshot-only directory (repeatable; not a C include flag)
  --debug-artifact FILE        Save an unstripped copy of the release image
  --link-map FILE              Save the native link map
  --deny-trusted-c              Deny trusted C at build time
  --instrument-trust            Trap on false local premises or unsigned FFI result comparisons (build or ir --cranelift)
  --allow-trusted-c MODULE      Permit this exact Hue module under a deny-by-default build policy
  --allow-c-interface NAME    Restrict explicit trusted C declarations to listed Hue names
  --extern NAME=FILE           Load a separate Hue package (repeatable)
  --locked                     Require the local manifest graph to match hue.lock
  --package NAME               Select a package from an explicit or current project
  --all                        Build every package in dependency order
  --target-cpu baseline|native  Opt in to detected host CPU features (portable default: baseline)
  --backend c|cranelift        Override the backend (Cranelift on x64 Windows/Linux, C for ape and firmware)
  --shader-backend vulkan|d3d12|metal Select native bytecode for .huesl imports
  --dxc FILE                   Explicit SDK compiler for D3D12 shader imports
  --emit-header                Generate a C/C++ bridge header with a host build
  --target NAME|FILE           Select a project/installed target name or external C toolchain TOML
  --package-target             Run the selected target's packaging steps after linking
  --deploy                     Run the selected target's deployment steps after linking
  --install-ape                Allow a missing portable compiler SDK to be downloaded and installed
  --firmware x86_64-qemu      Link a freestanding Multiboot image (C backend; explicit --out)
  --release                    Build with the release profile
  --jobs N                     Set the build job budget (default: available CPUs)
  --linker TOOL                Select a target-compatible linker
  --test                       Verify marked examples (doc only)
  --dot                        Emit CFGs as Graphviz DOT (ir only)
  --optimized                  Show verified, optimized Hue IR (ir only)
  --cranelift                  Show lowered Cranelift IR (ir only)
  --no-storage-elision         Keep eligible local addresses in native IR for comparison
  --retain-unused-verified     Benchmark whole-function retention (hosted executable only)
  --assume-allocation-success  Verify allocation's normal path under this build assumption
  --audit                      Emit a verification trust and assumption audit (verify only)
  --audit-baseline FILE        Reject new or changed trust and expanded dependencies
  --audit-diff FILE            Report proof/effect/guard differences without authorizing trust
  --deny-trust                 Reject verify when the audit finds conditional trust
  --deny-unchecked             Reject verify for explicit unchecked operations

Optional developer tools are separate from the compiler. From a source checkout:
  cargo run --manifest-path tools/Cargo.toml --bin hue-tools";

fn main() -> ExitCode {
    match run() {
        Ok(ok) => {
            if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(message) => {
            eprintln!("{message}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<bool, String> {
    let mut args = env::args_os().skip(1);
    let Some(command) = args.next() else {
        println!("{USAGE}");
        return Ok(true);
    };
    let command = command.to_str().ok_or("command must be UTF-8")?;
    let bundle = command == "bundle";
    // A bundle is a native APE build. Share all package selection, policy,
    // checking, diagnostics and emission with the manifest-selected target.
    let command = if bundle { "build" } else { command };
    if matches!(command, "--help" | "-h" | "help") {
        println!("{USAGE}");
        return Ok(true);
    }
    if command == "--version" {
        if args.next().as_deref() == Some(std::ffi::OsStr::new("--json")) {
            println!(
                "{}",
                json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "compiler_build": env!("HUE_PROOF_BUILD"),
                    "std_sha256": env!("HUE_STD_SHA256"),
                })
            );
        } else {
            println!("hue {}", env!("CARGO_PKG_VERSION"));
        }
        return Ok(true);
    }
    if command == "imports" {
        return imports::run(args);
    }
    if command == "bindgen" {
        return run_bindgen(args);
    }
    if command == "toolchain" {
        return installed_toolchain::run(args);
    }
    if command == "cache" {
        return run_cache(args);
    }
    if command == "lib" {
        return huelib_cli::run(args);
    }
    if command == "lock" {
        return package::run_lock(args);
    }
    if command == "test" {
        return assert_tests::run(args);
    }
    if command == "size" {
        return size::run(args);
    }
    if command == "shader" {
        return shader::run(args);
    }
    if command == "highlight" {
        let input = args.next().ok_or("highlight expects a Hue file or '-'")?;
        if args.next().is_some() {
            return Err("highlight expects exactly one input".into());
        }
        let source = if input == "-" {
            let mut source = String::new();
            io::stdin()
                .read_to_string(&mut source)
                .map_err(|error| error.to_string())?;
            source
        } else {
            fs::read_to_string(input).map_err(|error| error.to_string())?
        };
        println!(
            "{}",
            serde_json::to_string(&syntax::highlight(&source)).map_err(|error| error.to_string())?
        );
        return Ok(true);
    }
    if !matches!(
        command,
        "lex"
            | "parse"
            | "expand"
            | "check"
            | "lint"
            | "ir"
            | "verify"
            | "symbols"
            | "doc"
            | "build"
            | "run"
            | "query"
    ) {
        return Err(format!("unknown command '{command}'"));
    }
    let mut path = None;
    let mut selected_package = None;
    let mut all = false;
    let mut program_args = Vec::new();
    let mut query = None;
    let mut symbols_prefix: Option<String> = None;
    let mut json = false;
    let mut library = false;
    let mut fix = false;
    let mut dot = false;
    let mut optimized_ir = false;
    let mut cranelift_ir = false;
    let mut selected_backend = false;
    let mut timings = false;
    let mut events = false;
    let mut memory = false;
    let mut audit = false;
    let mut audit_baseline = None;
    let mut audit_diff = None;
    let mut deny_trust = false;
    let mut deny_unchecked = false;
    let mut test_docs = false;
    let mut proof_cache = None;
    let mut proof_budget = None;
    let mut native = build::Options::default();
    let mut external_path = None;
    let mut shader_backend = None;
    let mut shader_dxc = None;
    let mut c_clang = None;
    let mut explain_cache = false;
    let mut clean = false;
    let mut locked = false;
    let mut externs = BTreeMap::new();
    let mut repeat = 1;
    let mut settings = Settings::default();
    let building = matches!(command, "build" | "run");
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--") if command == "run" => {
                program_args.extend(args);
                break;
            }
            Some("--all") => all = true,
            Some("--shader-backend") if shader_backend.is_none() => {
                shader_backend=Some(args.next().ok_or("--shader-backend expects vulkan, d3d12 or metal")?);
            }
            Some("--dxc") if shader_dxc.is_none() => {
                shader_dxc=Some(PathBuf::from(args.next().ok_or("--dxc expects an absolute executable path")?));
            }
            Some("--target") => {
                if external_path.is_some() {
                    return Err("select one --target NAME|FILE".into());
                }
                external_path = Some(PathBuf::from(
                    args.next().ok_or("--target needs a declared name or TOML file")?,
                ));
            }
            Some("--emit-header") => native.emit_header = true,
            Some("--package-target") => native.package_target = true,
            Some("--deploy") => native.deploy = true,
            Some("--install-ape") => native.install_ape = true,
            Some("--package") => {
                if selected_package.is_some() {
                    return Err("select one package with --package NAME".into());
                }
                selected_package = Some(
                    args.next()
                        .and_then(|name| name.into_string().ok())
                        .filter(|name| !name.is_empty())
                        .ok_or("--package needs a package name")?,
                );
            }
            Some("--symbols-prefix") => {
                if command != "symbols" || symbols_prefix.is_some() {
                    return Err("--symbols-prefix applies once to the symbols command".into());
                }
                symbols_prefix = Some(args.next().and_then(|value| value.into_string().ok())
                    .filter(|prefix| !prefix.is_empty())
                    .ok_or("--symbols-prefix needs a nonempty qualified name prefix")?);
            }
            Some("--json") => json = true,
            Some("--events") => events = true,
            Some("--library") => library = true,
            Some("--fix") => fix = true,
            Some("--dot") => dot = true,
            Some("--optimized") => optimized_ir = true,
            Some("--cranelift") => cranelift_ir = true,
            Some("--no-storage-elision") => native.optimizations.storage_elision = false,
            Some("--retain-unused-verified") => native.optimizations.retain_unused_verified = true,
            Some("--target-cpu")=>{
                native.optimizations.target_cpu=match args.next().as_deref().and_then(std::ffi::OsStr::to_str){
                    Some("baseline")=>hue::native::TargetCpu::Baseline,
                    Some("native")=>hue::native::TargetCpu::Native,
                    _=>return Err("--target-cpu expects baseline or native".into()),
                };
            }
            Some("--backend") => {
                selected_backend = true;
                native.backend = match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
                    Some("c") => build::Backend::C,
                    Some("cranelift") => build::Backend::Cranelift,
                    _ => return Err("--backend expects c or cranelift".into()),
                };
            }
            Some("--timings") => timings = true,
            Some("--memory") => memory = true,
            Some("--audit") => audit = true,
            Some("--audit-baseline") => {
                if audit_baseline.is_some() {
                    return Err("choose one --audit-baseline FILE".into());
                }
                audit_baseline = Some(PathBuf::from(
                    args.next().ok_or("--audit-baseline needs a JSON file")?,
                ));
                audit = true;
            }
            Some("--audit-diff") => {
                if audit_diff.is_some() {return Err("choose one --audit-diff FILE".into());}
                audit_diff=Some(PathBuf::from(args.next().ok_or("--audit-diff needs a JSON file")?));
                audit=true;
            }
            Some("--deny-trust") => deny_trust = true,
            Some("--deny-unchecked") => deny_unchecked = true,
            Some("--test") => test_docs = true,
            Some("--shared-cache") => {
                if native.shared_cache.is_some() {
                    return Err("choose one --shared-cache DIR".into());
                }
                native.shared_cache = Some(PathBuf::from(
                    args.next().ok_or("--shared-cache needs a directory")?,
                ));
            }
            Some("--proof-cache") => {
                proof_cache = Some(PathBuf::from(
                    args.next().ok_or("--proof-cache needs a file path")?,
                ));
            }
            Some("--proof-cache-budget") => {
                proof_budget = Some(
                    args.next()
                        .and_then(|bytes| bytes.to_str()?.parse::<usize>().ok())
                        .filter(|bytes| *bytes <= hue::DEFAULT_PROOF_CACHE_BYTES)
                        .ok_or("--proof-cache-budget needs a byte count from 0 to 16777216")?,
                );
            }
            Some("--firmware") => {
                native.firmware = Some(
                    args.next()
                        .as_deref()
                        .and_then(std::ffi::OsStr::to_str)
                        .and_then(FirmwareTarget::from_name)
                        .ok_or("--firmware expects x86_64-qemu")?,
                );
            }
            Some("--out") => native.output = Some(args.next().ok_or("--out needs a path")?.into()),
            Some("--debug-artifact") => {
                native.debug_artifact =
                    Some(args.next().ok_or("--debug-artifact needs a path")?.into());
            }
            Some("--link-map") => {
                native.link_map = Some(args.next().ok_or("--link-map needs a path")?.into());
            }
            Some("--cc") if cfg!(windows) => {
                return Err("Windows builds use the native tools shipped with Hue".into());
            }
            Some("--cc") => native.cc = Some(args.next().ok_or("--cc needs a tool path")?),
            Some("--linker") => {
                native.linker = Some(
                    args.next()
                        .filter(|tool| !tool.is_empty())
                        .ok_or("--linker needs a target-compatible linker")?,
                );
            }
            Some("--release") => native.release = true,
            Some("--c-include") => native
                .c_includes
                .push(args.next().ok_or("--c-include needs a directory")?.into()),
            Some("--c-clang") => {
                c_clang = Some(args.next().ok_or("--c-clang needs a path to Clang")?.into());
            }
            Some("--c-library-path") => native.c_library_paths.push(
                args.next()
                    .ok_or("--c-library-path needs a directory")?
                    .into(),
            ),
            Some("--c-define") => {
                let definition = args.next().ok_or("--c-define needs NAME[=VALUE]")?;
                let name = definition
                    .to_str()
                    .and_then(|text| text.split('=').next())
                    .ok_or("--c-define needs a UTF-8 NAME[=VALUE] argument")?;
                let mut bytes = name.bytes();
                if !bytes
                    .next()
                    .is_some_and(|byte| byte == b'_' || byte.is_ascii_alphabetic())
                    || !bytes.all(|byte| byte == b'_' || byte.is_ascii_alphanumeric())
                {
                    return Err(
                        "--c-define needs a C identifier followed by an optional value".into(),
                    );
                }
                native.c_defines.push(definition);
            }
            Some("--c-cache") => native.c_cache = true,
            Some("--c-hermetic-cache") => {native.c_cache = true;native.c_hermetic_cache = true;},
            Some("--c-hermetic-root") => native.c_hermetic_roots.push(args.next().filter(|v| !v.is_empty()).ok_or("--c-hermetic-root needs a directory")?.into()),
            Some("--deny-trusted-c") => native.deny_trusted_c = true,
            Some("--instrument-trust") => native.optimizations.instrument_trust = true,
            Some("--allow-trusted-c") => {
                let module = args
                    .next()
                    .and_then(|name| name.into_string().ok())
                    .filter(|name| !name.is_empty())
                    .ok_or("--allow-trusted-c needs a qualified Hue module name")?;
                native.deny_trusted_c = true;
                native.allow_trusted_c.push(module);
            }
            Some("--allow-c-interface") => {
                native.allow_c_interfaces.push(
                    args.next()
                        .and_then(|name| name.into_string().ok())
                        .filter(|name| name.contains("::"))
                        .ok_or("--allow-c-interface needs a qualified Hue function name")?,
                );
            }
            Some("--jobs") => {
                native.jobs = Some(
                    args.next()
                        .and_then(|jobs| jobs.to_str()?.parse::<usize>().ok())
                        .filter(|jobs| *jobs > 0)
                        .ok_or("--jobs needs a positive worker count")?,
                );
            }
            Some("--cache-explain") => explain_cache = true,
            Some("--clean") => clean = true,
            Some("--locked") => locked = true,
            Some("--extern") => {
                let specification = args.next().ok_or("--extern needs NAME=FILE")?;
                let (name, entry) = specification
                    .to_str()
                    .and_then(|value| value.split_once('='))
                    .filter(|(name, entry)| !name.is_empty() && !entry.is_empty())
                    .ok_or("--extern needs a UTF-8 NAME=FILE argument")?;
                if externs
                    .insert(name.to_owned(), PathBuf::from(entry))
                    .is_some()
                {
                    return Err(format!(
                        "--extern package '{name}' is declared more than once"
                    ));
                }
            }
            Some("--assume-allocation-success") => settings.assume_allocation_success = true,
            Some("--repeat") => {
                repeat = args
                    .next()
                    .and_then(|n| n.to_str()?.parse::<usize>().ok())
                    .filter(|n| *n > 0)
                    .ok_or("--repeat needs a positive integer")?;
            }
            Some(flag) if flag.starts_with('-') => return Err(format!("unknown option '{flag}'")),
            _ if path.is_none() => path = Some(PathBuf::from(arg)),
            Some(name) if command == "query" && query.is_none() => query = Some(name.to_owned()),
            _ => return Err("expected one entry file or project directory".into()),
        }
    }
    if native.emit_header && (!building || bundle || native.firmware.is_some()) {
        return Err("--emit-header requires a hosted build".into());
    }
    if (native.package_target || native.deploy) && (command != "build" || external_path.is_none()) {
        return Err("--package-target and --deploy require build --target NAME|FILE".into());
    }
    if let Some(file) = external_path {
        if all
            || bundle
            || library
            || native.firmware.is_some()
            || native.install_ape
            || matches!(command, "lex" | "parse")
            || cranelift_ir
            || selected_backend && native.backend != build::Backend::C
            || native.cc.is_some()
            || native.linker.is_some()
            || native.c_cache
            || native.debug_artifact.is_some()
            || native.link_map.is_some()
            || c_clang.is_some()
        {
            return Err("--target requires one C project executable; configure tools in the target, without other backend, cache, debug or linker options".into());
        }
        let mut alias = None;
        let file = if let Some(name) = file.to_str().filter(|name| package::target_label(name)) {
            // Mirror the project's existing shorthand: an omitted path or a
            // bare package name uses the nearest workspace manifest.
            let current = env::current_dir().map_err(|error| error.to_string())?;
            let project = match path.as_ref() {
                Some(p) if p.is_dir() && p.join(hue::resolve::PACKAGE_MANIFEST).is_file() => Some(p.clone()),
                Some(p) if p.file_name().is_some_and(|n| n == hue::resolve::PACKAGE_MANIFEST) => Some(p.clone()),
                None => package::nearest_manifest(&current),
                Some(p) if selected_package.is_none() && p.extension().is_none()
                    && p.components().count() == 1
                    && matches!(p.components().next(), Some(std::path::Component::Normal(_))) => package::nearest_manifest(&current),
                _ => None,
            };
            let Some(project) = project else {
                return Err("named targets require a hue.toml project; use --target ./file.toml instead".into());
            };
            alias = Some(name.to_owned());
            match package::named_target(&project, name) {
                Ok(path) => path,
                Err(error) => return Ok(error.report(json)),
            }
        } else { file };
        let external = match toolchain::Target::load(&file).and_then(|target| {
            if let Some(alias) = &alias && alias != &target.name {
                return Err(format!("target alias '{alias}' must match manifest name '{}' to keep artifact namespaces unambiguous", target.name));
            }
            Ok(target)
        }) {
            Ok(t) => t,
            Err(message) => {
                if json {
                    println!(
                        "{}",
                        json!({"ok":false,"status":"REJECTED","diagnostics":[{"code":"HUE-TARGET001","path":file,"message":message}]})
                    );
                } else {
                    eprintln!("error[HUE-TARGET001]: {}: {message}", file.display());
                }
                return Ok(false);
            }
        };
        if command == "run"
            && (external.os != hue::target::SourceOs::default()
                || external.os == hue::target::SourceOs::Other
                || external.frontend.abi.architecture() != env::consts::ARCH)
        {
            return Err("cannot run this external target on the build host; use build".into());
        }
        if external.frontend.environment==hue::resolve::TargetKind::Freestanding
            && building && native.output.is_none()
        {
            return Err("external freestanding builds require explicit --out (linked ELF image)".into());
        }
        if native.package_target && external.package.is_empty()
            || native.deploy && external.deploy.is_empty()
        {
            return Err(
                "the selected target has no steps for the requested packaging or deployment action"
                    .into(),
            );
        }
        native
            .c_includes
            .extend(external.tools.includes.iter().map(PathBuf::from));
        if building {
            native
                .c_library_paths
                .extend(external.tools.library_paths.iter().map(PathBuf::from));
        }
        c_clang = external.tools.header_clang.as_ref().map(PathBuf::from);
        native.external = Some(external);
        native.emit_header = true;
        selected_backend = building;
    }
    let library = if library {
        if !matches!(command, "check" | "verify" | "symbols" | "doc" | "lint") {
            return Err("--library requires check, verify, symbols, doc or lint. Use hue lib build to publish a native library".into());
        }
        if selected_package.is_some() || locked || !externs.is_empty() {
            return Err(
                "--library requires a standalone .hue file without --package, --locked or --extern"
                    .into(),
            );
        }
        if settings.assume_allocation_success
            || native.release
            || c_clang.is_some()
            || !native.c_includes.is_empty()
            || !native.c_defines.is_empty()
        {
            return Err("--library uses lib build settings and cannot override allocation assumptions, the build profile or C headers".into());
        }
        Some(huelib_cli::library_graph(
            path.as_deref()
                .ok_or("--library requires a .hue source entry")?,
        )?)
    } else {
        None
    };
    if bundle && (all || native.firmware.is_some()) {
        return Err(
            "bundle builds one hosted APE executable; choose a package without --all or --firmware"
                .into(),
        );
    }
    if native.install_ape && (!building || all) {
        return Err("--install-ape requires one bundle, APE build or APE run".into());
    }
    if all
        && (command != "build"
            || selected_package.is_some()
            || native.output.is_some()
            || native.debug_artifact.is_some()
            || native.link_map.is_some()
            || proof_cache.is_some())
    {
        return Err("--all requires build with automatic package outputs and caches".into());
    }
    if native.firmware.is_some() && (command != "build" || native.output.is_none()) {
        return Err("--firmware requires build with an explicit --out path".into());
    }
    if events && (audit || deny_trust || deny_unchecked) {
        return Err("use verify --json for audit policies instead of --events".into());
    }
    if events
        && (!matches!(command, "check" | "verify")
            || json
            || memory
            || timings
            || repeat != 1
            || library.is_some())
    {
        return Err("--events requires a single check or verify without --json, --memory, --timings or --library".into());
    }
    if command == "run" && json {
        return Err("run streams program output and does not accept --json".into());
    }
    if fix && (command != "lint" || repeat != 1) {
        return Err("--fix requires a single lint pass".into());
    }
    if command == "query" && query.is_none() {
        return Err("query requires a record or function name after the entry path".into());
    }
    if building {
        if repeat != 1 {
            return Err("build and run check each selected package once".into());
        }
    } else if selected_backend
        || native.output.is_some()
        || native.debug_artifact.is_some()
        || native.link_map.is_some()
        || native.cc.is_some()
        || native.linker.is_some()
        || native.jobs.is_some()
        || !native.c_library_paths.is_empty()
        || native.c_cache
        || !native.c_hermetic_roots.is_empty()
        || native.deny_trusted_c
        || !native.allow_c_interfaces.is_empty()
    {
        return Err(
            "native output, toolchain, C flags and trust policy options require build".into(),
        );
    }
    if native.shared_cache.is_some() && proof_cache.is_some() {
        return Err("choose --shared-cache DIR or --proof-cache FILE".into());
    }
    let adaptive_default_shared=native.shared_cache.is_none()&&proof_cache.is_none()
        &&proof_budget.is_none()&&!clean&&!explain_cache;
    if native.shared_cache.is_none() && proof_cache.is_none() && !matches!(command, "lex" | "parse")
    {
        native.shared_cache = match env::var_os("HUE_CACHE_DIR") {
            Some(path) => (!path.is_empty()).then(|| PathBuf::from(path)),
            None if !clean && matches!(command, "build" | "run" | "check" | "verify" | "ir") => {
                hue::installation::installed_cache_root()
            }
            None => None,
        };
    }
    if proof_budget.is_some() && proof_cache.is_none() && native.shared_cache.is_none() {
        return Err(
            "--proof-cache-budget requires --proof-cache FILE or --shared-cache DIR".into(),
        );
    }
    if clean {
        native.shared_cache = None;
    }
    if native.shared_cache.is_some(){
        if let Some(cap)=hue::cache_limits::configured()?{
            let budget=hue::cache_limits::allocate(hue::cache_limits::PROOFS,cap) as usize;
            proof_budget=Some(proof_budget.unwrap_or(hue::DEFAULT_PROOF_CACHE_BYTES).min(budget));
        }
    }
    if memory && !matches!(command, "check" | "verify") {
        return Err("--memory requires check or verify".into());
    }
    if audit_diff.is_some() && audit_baseline.is_some() { return Err("choose --audit-diff or --audit-baseline".into()); }
    if audit && command != "verify" {
        return Err("--audit requires verify".into());
    }
    if deny_trust && command != "verify" {
        return Err("--deny-trust requires verify".into());
    }
    if deny_unchecked && command != "verify" {
        return Err("--deny-unchecked requires verify".into());
    }
    audit |= deny_trust || deny_unchecked;
    if test_docs && command != "doc" {
        return Err("--test requires doc".into());
    }
    if dot && (command != "ir" || json) {
        return Err("--dot requires ir and cannot be combined with --json".into());
    }
    if (optimized_ir || cranelift_ir) && (command != "ir" || dot || optimized_ir && cranelift_ir) {
        return Err("choose one of --dot, --optimized or --cranelift with ir".into());
    }
    if native.optimizations.target_cpu==hue::native::TargetCpu::Native {
        if !(building || command=="ir" && cranelift_ir) || !native.optimizations.target_cpu.supported() || native.external.is_some() || native.ape || native.firmware.is_some(){
            return Err("--target-cpu native requires hosted x86-64 Windows/Linux build, run or ir --cranelift".into());
        }
    }
    if native.optimizations.instrument_trust && !(building || command == "ir" && cranelift_ir) {
        return Err("--instrument-trust requires build, run or ir --cranelift".into());
    }
    if native.optimizations.retain_unused_verified && !building {
        return Err("--retain-unused-verified requires a hosted executable build or run".into());
    }
    if !native.optimizations.storage_elision
        && !building
        && !(command == "ir" && (optimized_ir || cranelift_ir))
    {
        return Err("--no-storage-elision requires build or an optimized native IR view".into());
    }

    if matches!(command, "lex" | "parse") {
        let path = path.ok_or("missing entry path")?;
        if selected_package.is_some() {
            return Err("--package requires a project command such as check or build".into());
        }
        if native.release
            || c_clang.is_some()
            || !native.c_includes.is_empty()
            || !native.c_defines.is_empty()
        {
            return Err("C header options require a project command such as check or build".into());
        }
        if !externs.is_empty() || locked {
            return Err(
                "--extern and --locked require a project command such as check or verify".into(),
            );
        }
        if timings
            || repeat != 1
            || settings.assume_allocation_success
            || proof_cache.is_some()
            || native.shared_cache.is_some()
            || explain_cache
            || clean
        {
            return Err(
                "timing, cache, repeat and allocation options require expand, check, ir, verify, symbols or doc".into(),
            );
        }
        let text = fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        let mut sources = Sources::default();
        let file = sources.add(path, text);
        let source = &sources.files[file].text;
        let (tokens, mut diagnostics) = syntax::lex(file, source);
        let output = if command == "lex" {
            let entries: Vec<_> = tokens.iter().map(|token| {
                json!({"kind": format!("{:?}", token.kind), "span": token.span, "text": &source[token.span.start..token.span.end]})
            }).collect();
            if !json {
                for token in &entries {
                    println!(
                        "{} {} {:?}",
                        token["span"],
                        token["kind"].as_str().unwrap(),
                        token["text"].as_str().unwrap()
                    );
                }
            }
            Value::Array(entries)
        } else {
            let (module, parse_diagnostics) = syntax::parse_tokens(&tokens, source);
            diagnostics.extend(parse_diagnostics);
            let ast = format!("{module:#?}");
            if !json {
                println!("{ast}");
            }
            Value::String(ast)
        };
        if json {
            let diagnostics: Vec<_> = diagnostics.iter().map(|d| d.json(&sources)).collect();
            println!("{}", json!({"diagnostics":diagnostics,"output":output}));
        } else {
            for diagnostic in &diagnostics {
                eprint!("{}", diagnostic.render(&sources));
            }
        }
        return Ok(diagnostics.is_empty());
    }

    let package_started = std::time::Instant::now();
    let current_manifest = if path.is_none()
        || selected_package.is_none()
            && path.as_ref().is_some_and(|path| {
                path.extension().is_none()
                    && matches!(
                        path.components().next(),
                        Some(std::path::Component::Normal(_))
                    )
                    && path.components().count() == 1
                    && !path.join(hue::resolve::PACKAGE_MANIFEST).is_file()
            }) {
        package::nearest_manifest(&env::current_dir().map_err(|error| error.to_string())?)
    } else {
        None
    };
    let path = match (path, current_manifest) {
        (Some(name), Some(manifest)) => {
            selected_package = Some(
                name.into_os_string()
                    .into_string()
                    .map_err(|_| "package name must be UTF-8")?,
            );
            manifest
        }
        (None, Some(manifest)) => manifest,
        (Some(path), None) => path,
        (None, None) => return Err("no hue.toml found in this directory or its parents".into()),
    };
    let source_os = native.external.as_ref().map(|t| t.os).unwrap_or_default();
    let project = match package::Project::load_for(&path, locked, source_os) {
        Ok(project) => project,
        Err(error) => return Ok(error.report(json)),
    };
    let shader_backend=match shader_backend.as_deref().map(|v|v.to_str().ok_or("shader backend must be UTF-8")).transpose()? {
        None if shader_dxc.is_none()=>None,
        None=>return Err("--dxc requires --shader-backend d3d12".into()),
        Some("vulkan") if shader_dxc.is_none()=>Some(hue::ShaderBackend::Vulkan),
        Some("vulkan")=>return Err("--dxc requires --shader-backend d3d12".into()),
        Some("metal") if shader_dxc.is_none()=>Some(hue::ShaderBackend::Metal),
        Some("metal")=>return Err("--dxc requires --shader-backend d3d12".into()),
        Some("d3d12")=>{
            let dxc=shader_dxc.ok_or("--shader-backend d3d12 requires --dxc <absolute executable path>")?;
            if !dxc.is_absolute()||!dxc.is_file(){return Err("explicit absolute path to DXC required".into());}
            Some(hue::ShaderBackend::D3d12{dxc})
        }
        _=>return Err("--shader-backend expects vulkan, d3d12 or metal".into()),
    };
    let request = TargetCommand {
        shader_backend,
        command,
        library,
        query: query.as_deref(),
        symbols_prefix: symbols_prefix.as_deref(),
        json,
        fix,
        dot,
        optimized_ir,
        cranelift_ir,
        timings,
        events,
        memory,
        audit,
        audit_baseline,
        audit_diff,
        deny_trust,
        deny_unchecked,
        test_docs,
        proof_budget,
        adaptive_default_shared,
        c_clang,
        explain_cache,
        clean,
        externs,
        repeat,
        settings,
    };

    let available_jobs = || std::thread::available_parallelism().map_or(1, usize::from);
    let Some(project) = project else {
        if let Some(ext) = &native.external {
            // Generated SDK entry files may use the same explicit external
            // source dependencies as normal loose-source builds. Named
            // profiles, packaging/deploy and workspace locks still need a project.
            if locked || native.package_target || native.deploy || path.is_dir()
                || (building && native.output.is_none())
            {
                return Err("a loose --target entry requires one .hue file, explicit --out for builds, and no project-only options".into());
            }
            if let Some(output) = &native.output { ext.protect(output)?; }
        }
        if bundle || native.install_ape {
            return Err("bundle and --install-ape require a hue.toml executable project".into());
        }
        if all || selected_package.is_some() {
            return Err("package selection requires a hue.toml project".into());
        }
        let default_output = building && native.output.is_none();
        if default_output {
            let (root, entry) = if path.is_dir() {
                (
                    path.as_path(),
                    hue::resolve::conventional_entry(&path, None, false)?,
                )
            } else {
                (
                    path.parent().unwrap_or_else(|| Path::new(".")),
                    path.clone(),
                )
            };
            let mut filename = entry
                .file_stem()
                .ok_or("choose a source file or provide --out FILE")?
                .to_os_string();
            filename.push(env::consts::EXE_SUFFIX);
            native.output = Some(
                root.join(".output")
                    .join(build_profile(native.release))
                    .join(filename),
            );
        }
        if building {
            if !selected_backend {
                native.select_default_backend();
            }
            native.jobs = Some(native.jobs.unwrap_or_else(available_jobs));
        }
        if let Some(root) = &native.shared_cache {
            proof_cache = Some(root.join("proofs-v1.json"));
        }
        request.validate_build(&mut native, proof_cache.as_deref())?;
        if default_output {
            create_parent(native.output.as_deref().expect("default source output"))?;
        }
        let executable = native.output.clone();
        let ok = run_target(
            &request,
            &path,
            None,
            native,
            proof_cache,
            package_started.elapsed(),
            None,
        )?;
        return run_program(command, ok, executable.as_deref(), &program_args, false);
    };
    if !request.externs.is_empty() {
        return Err("declare project dependencies in hue.toml".into());
    }
    let mut targets = match project.select(selected_package.as_deref(), all) {
        Ok(targets) => targets,
        Err(error) => return Ok(error.report(json)),
    };
    if let Some(ext) = &native.external {
        let target = &mut targets[0];
        if target.kind != hue::resolve::PackageKind::Exe
            || target.build.firmware.is_some()
            || target.build.ape
            || target.build.environment.is_some_and(|environment| environment!=ext.frontend.environment)
            || !target.build.huelibs.is_empty()
        {
            return Err("external targets require an executable with matching environment, without built-in firmware, APE or prebuilt host .huelib dependencies".into());
        }
        target.packages.target = Some(ext.frontend.environment);
        // Preserve explicit project policy. Session independently audits all
        // external targets without the heap capability. Only an explicitly
        // reviewed provider may request the separate conditional native
        // policy; the strict default and explicit forbid remain unchanged.
        if ext.frontend.reviewed_provider.is_none() {
            target.packages.forbid_heap |= !ext.frontend.capabilities.contains("heap") && !ext.frontend.static_slots();
        }
        target.build.c_cache = Some(false);
    }
    if bundle {
        targets[0].select_bundle()?;
    }
    // APE is a delivery format, not a third source OS. Resolve the other
    // host independently, including transitive dependency lists.
    let alternate_project = if targets.iter().any(|target| target.build.ape) {
        let os = hue::target::SourceOs::default()
            .counterpart()
            .ok_or("APE requires a Windows or Linux build host")?;
        let other = match package::Project::load_for(&path, locked, os) {
            Ok(Some(project)) => project,
            Ok(None) => return Err("missing APE project".into()),
            Err(error) => return Ok(error.report(json)),
        };
        for target in targets.iter_mut().filter(|target| target.build.ape) {
            let mut selected = match other.select(Some(&target.name), false) {
                Ok(targets) => targets,
                Err(error) => return Ok(error.report(json)),
            };
            let mut projection = selected.remove(0);
            projection.select_bundle()?;
            target.merge_bundle_libraries(&projection)?;
            target.alternate = Some(projection.packages);
        }
        Some(other)
    } else {
        None
    };
    let package_time = package_started.elapsed();
    let jobs = native.jobs.or(project.jobs).unwrap_or_else(available_jobs);
    let mut prepared = Vec::with_capacity(targets.len());
    for target in &targets {
        let mut options = native.clone();
        apply_build_defaults(&mut options, &target.build, selected_backend);
        let mut cache = proof_cache.clone().or_else(|| {
            options
                .shared_cache
                .as_ref()
                .map(|root| root.join("proofs-v1.json"))
        });
        if building {
            options.jobs = Some(options.jobs.unwrap_or(jobs));
            options.library = target.kind == hue::resolve::PackageKind::Lib;
            if options.firmware.is_some() && command == "run" {
                return Err(format!(
                    "package '{}' builds a firmware image. Use hue build and run the image in QEMU",
                    target.name
                ));
            }
            if options.library && command == "run" {
                return Err(format!(
                    "package '{}' is a library. Select an executable to run",
                    target.name
                ));
            }
            if options.output.is_none() {
                options.package_workspace = true;
                let (dir, artifact) = if let Some(ext) = &options.external {
                    let suffix = if ext.frontend.abi == hue::ffi::CAbi::Win64 {
                        ".exe"
                    } else {
                        ""
                    };
                    (
                        project.executable_dir().join(&ext.name),
                        format!("{}{suffix}", target.name),
                    )
                } else if options.library {
                    (
                        project.output_dir().to_owned(),
                        format!("lib{}.a", target.name),
                    )
                } else if options.ape {
                    (
                        project.output_dir().to_owned(),
                        format!("{}.com", target.name),
                    )
                } else if options.firmware.is_some() {
                    (
                        project.output_dir().to_owned(),
                        format!("{}.bin", target.name),
                    )
                } else {
                    (
                        project.executable_dir().to_owned(),
                        format!("{}{}", target.name, env::consts::EXE_SUFFIX),
                    )
                };
                options.output = Some(dir.join(build_profile(options.release)).join(artifact));
            }
            if !clean && cache.is_none() {
                cache = Some(
                    project
                        .output_dir()
                        .join("cache")
                        .join(format!("{}.proof", target.name)),
                );
            }
        }
        for output in options
            .output
            .iter()
            .chain(options.debug_artifact.iter())
            .chain(options.link_map.iter())
            .chain(cache.iter().filter(|_| !clean))
        {
            if let Some(other) = &alternate_project
                && let Err(error) = other.protect(output)
            {
                return Ok(error.report(json));
            }
            if let Some(ext) = &options.external {
                ext.protect(output)?;
            }
            if let Err(error) = project.protect(output) {
                return Ok(error.report(json));
            }
        }
        request.validate_build(&mut options, cache.as_deref())?;
        if native.install_ape && !options.ape {
            return Err("--install-ape requires hue bundle or a project targeting ape".into());
        }
        if building && options.ape && !options.find_ape_sdk(!json && !all) {
            // Verification and lowering must succeed before we offer an SDK.
            // Do not write a proof cache or create target directories on refusal.
            prepared.push((options, None));
            continue;
        }
        if building && native.output.is_none() {
            create_parent(options.output.as_deref().expect("project output"))?;
        }
        if !clean
            && proof_cache.is_none()
            && options.shared_cache.is_none()
            && let Some(cache) = &cache
        {
            create_parent(cache)?;
        }
        prepared.push((options, cache));
    }

    let run_package = |index: usize, workers: Option<usize>| -> Result<(bool, Value), String> {
        let target = &targets[index];
        let (mut options, cache) = prepared[index].clone();
        if let Some(workers) = workers {
            options.jobs = Some(workers);
        }
        let mut report = Value::Null;
        let ok = run_target(
            &request,
            &target.packages.root.entry,
            Some(target),
            options,
            cache,
            if index == 0 {
                package_time
            } else {
                std::time::Duration::ZERO
            },
            (building && json).then_some(&mut report),
        )?;
        if building
            && json
            && let Some(version) = &target.version
        {
            report["version"] = json!(version);
        }
        Ok((ok, report))
    };

    if !all {
        let (ok, report) = run_package(0, None)?;
        if building && json {
            println!("{report}");
        }
        let options = &prepared[0].0;
        return run_program(
            command,
            ok,
            options.output.as_deref(),
            &program_args,
            options.ape,
        );
    }

    let dependencies = package::build_dependencies(&targets);
    let limits: Vec<_> = prepared
        .iter()
        .map(|(options, _)| options.jobs.unwrap_or(jobs))
        .collect();
    let outcomes = schedule::run(&dependencies, &limits, jobs, |index, workers| {
        let result = run_package(index, Some(workers));
        let success = result.as_ref().is_ok_and(|(ok, _)| *ok);
        (result, success)
    });
    let mut success = true;
    let mut reports = Vec::with_capacity(outcomes.len());
    for (index, outcome) in outcomes.into_iter().enumerate() {
        match outcome {
            schedule::Outcome::Finished(result) => {
                let (ok, report) = result?;
                success &= ok;
                if json {
                    reports.push(report);
                }
            }
            schedule::Outcome::Skipped(dependency) => {
                success = false;
                let package = &targets[index].name;
                let dependency = &targets[dependency].name;
                if json {
                    reports.push(
                        json!({"package": package, "status": "SKIPPED", "dependency": dependency}),
                    );
                } else {
                    eprintln!(
                        "Skipped package '{package}' after dependency '{dependency}' failed."
                    );
                }
            }
        }
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "status": if success { "BUILT" } else { "REJECTED" },
                "jobs": jobs,
            "project": project.root(),
            "targets": reports
            }))
            .expect("serialize project build")
        );
    }
    Ok(success)
}

fn build_profile(release: bool) -> &'static str {
    if release { "release" } else { "dev" }
}

fn create_parent(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    Ok(())
}

fn run_program(
    command: &str,
    ok: bool,
    executable: Option<&Path>,
    arguments: &[std::ffi::OsString],
    ape: bool,
) -> Result<bool, String> {
    if command != "run" || !ok {
        return Ok(ok);
    }
    let executable = executable.expect("successful run build has an executable");
    let executable = fs::canonicalize(executable)
        .map_err(|error| format!("{}: {error}", executable.display()))?;
    // Linux may not have binfmt support, and WSL can route MZ files to
    // Windows. Ask Bash to enter the APE Unix path explicitly on Linux.
    let mut program = if ape && cfg!(target_os = "linux") {
        let mut shell = Command::new("/bin/bash");
        shell.arg(&executable);
        shell
    } else {
        Command::new(&executable)
    };
    let status = program
        .args(arguments)
        .status()
        .map_err(|error| format!("cannot run {}: {error}", executable.display()))?;
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    #[cfg(unix)]
    let interrupted = 128 + status.signal().unwrap_or_default();
    #[cfg(not(unix))]
    let interrupted = 1;
    std::process::exit(status.code().unwrap_or(interrupted));
}

struct TargetCommand<'a> {
    shader_backend: Option<hue::ShaderBackend>,
    command: &'a str,
    library: Option<hue::resolve::PackageGraph>,
    query: Option<&'a str>,
    symbols_prefix: Option<&'a str>,
    json: bool,
    fix: bool,
    dot: bool,
    optimized_ir: bool,
    cranelift_ir: bool,
    timings: bool,
    events: bool,
    memory: bool,
    audit: bool,
    audit_baseline: Option<PathBuf>,
    audit_diff: Option<PathBuf>,
    deny_trust: bool,
    deny_unchecked: bool,
    test_docs: bool,
    proof_budget: Option<usize>,
    adaptive_default_shared:bool,
    c_clang: Option<PathBuf>,
    explain_cache: bool,
    clean: bool,
    externs: BTreeMap<String, PathBuf>,
    repeat: usize,
    settings: Settings,
}

impl TargetCommand<'_> {
    fn validate_build(
        &self,
        options: &mut build::Options,
        cache: Option<&Path>,
    ) -> Result<(), String> {
        if options.emit_header
            && (options.ape || options.firmware.is_some() || options.library || options.c_cache)
        {
            return Err(
                "--emit-header requires a hosted executable without the foreign object cache"
                    .into(),
            );
        }
        if options.ape {
            options.validate_ape()?;
            if self.c_clang.is_some() {
                return Err("target 'ape' does not support a host header parser".into());
            }
        }
        if matches!(self.command, "build" | "run") {
            if !options.c_hermetic_roots.is_empty() && !options.c_hermetic_cache {return Err("hermetic C roots require --c-hermetic-cache or build.c_hermetic_cache=true".into());}
            #[cfg(windows)]
            if options.c_hermetic_cache {build::validate_hermetic_roots(&options.c_hermetic_roots)?;}
            if options.c_hermetic_cache && (!cfg!(windows) || self.clean || options.external.is_some() || options.ape || options.firmware.is_some() || options.emit_header || options.shared_cache.is_none()) {return Err("--c-hermetic-cache requires Windows hosted build with shared cache, not --clean or external target".into());}
            if self.clean {
                options.c_cache = false;
            } else if let Some(cache) = cache {
                options.check_cache_path(cache)?;
            }
            if options.c_cache && !cfg!(any(windows, all(target_os = "macos", target_arch = "aarch64"))) {
                return Err("the C object cache requires the bundled Windows or stock Apple Silicon C toolchain".into());
            }
        }
        Ok(())
    }
}

fn apply_build_defaults(
    options: &mut build::Options,
    defaults: &package::BuildConfig,
    selected_backend: bool,
) {
    if !selected_backend && let Some(backend) = &defaults.backend {
        options.backend = if backend == "cranelift" {
            build::Backend::Cranelift
        } else {
            build::Backend::C
        };
    }
    options.firmware = options.firmware.or(defaults.firmware);
    options.ape = defaults.ape;
    options.huelibs = defaults.huelibs.clone();
    options.release |= defaults.release.unwrap_or(false);
    if !selected_backend && defaults.backend.is_none() {
        options.select_default_backend();
    }
    options.jobs = options.jobs.or(defaults.jobs);
    options.c_hermetic_cache |= defaults.c_hermetic_cache.unwrap_or(false);
    options.c_cache |= defaults.c_cache.unwrap_or(false) || options.c_hermetic_cache;
    options.c_hermetic_roots.splice(..0, defaults.c_hermetic_roots.iter().cloned());
    options
        .c_includes
        .splice(..0, defaults.c_includes.iter().cloned());
    options
        .c_library_paths
        .splice(..0, defaults.c_library_paths.iter().cloned());
    options
        .c_defines
        .splice(..0, defaults.c_defines.iter().cloned());
}

fn run_target(
    request: &TargetCommand<'_>,
    path: &Path,
    target: Option<&package::Target>,
    mut native: build::Options,
    proof_cache: Option<PathBuf>,
    package_time: std::time::Duration,
    build_report: Option<&mut Value>,
) -> Result<bool, String> {
    let TargetCommand {
        ref shader_backend,
        command,
        ref library,
        query,
        symbols_prefix,
        json,
        fix,
        dot,
        optimized_ir,
        cranelift_ir,
        timings,
        events,
        memory,
        audit,
        ref audit_baseline,
        ref audit_diff,
        deny_trust,
        deny_unchecked,
        test_docs,
        proof_budget,
        adaptive_default_shared,
        ref c_clang,
        explain_cache,
        clean,
        ref externs,
        repeat,
        settings,
    } = *request;
    native.detailed_timings=timings;
    let packages = target.map(|target| &target.packages);
    // Apply the same policy to fresh checks, cache hits and proposed lint edits.
    // Library analysis validates the in-memory header and contract table without
    // invoking a native compiler or publishing any of the producer's artifacts.
    let analyze = |session: &mut Session, edit: Option<String>| {
        if let Some(backend)=shader_backend {
            session.set_shader_backend(backend.clone());
        } else {
            session.use_native_shader_default();
        }
        if let Some(ext) = &native.external {
            session.set_source_os(ext.os);
            session.set_external_target(ext.frontend.clone());
        }
        if let Some(graph) = library {
            let mut checked = session.check_native_library_source(graph, edit);
            if checked.diagnostics.is_empty()
                && let Err(error) = hue::native::c_library_interface(&checked)
            {
                checked.diagnostics.push(error);
            }
            return checked;
        }
        match (packages, edit) {
            (Some(graph), Some(text)) => session.check_edited_package(graph, settings, text),
            (Some(graph), None) => session.check_package(graph, settings),
            (None, Some(text)) => session.check_edited_entry(path, settings, externs, text),
            (None, None) => session.check_with_externs(path, settings, externs),
        }
    };
    let mut session = if clean || repeat == 1 {
        Session::one_shot()
    } else {
        Session::default()
    };
    let cache_mode = if clean {
        "clean"
    } else if native.shared_cache.is_some() && proof_cache.is_some() {
        "shared"
    } else if proof_cache.is_some() {
        "persistent"
    } else {
        "session"
    };
    if !clean && let Some(proof_cache) = proof_cache {
        if native.shared_cache.is_some() {
            if adaptive_default_shared{session.set_default_shared_proof_cache_path(proof_cache);}
            else{session.set_shared_proof_cache_path(proof_cache);}
        } else {
            session.set_proof_cache_path(proof_cache);
        }
        if let Some(bytes) = proof_budget {
            session.set_proof_cache_budget(bytes);
        }
    }
    let mut measurements = Vec::new();
    let c_options = hue::ffi::bindgen::HeaderOptions {
        contracts: target
            .map(|t| t.build.c_contracts.clone())
            .unwrap_or_default(),
        include_dirs: native.c_includes.clone(),
        defines: native.c_defines.clone(),
        release: native.release,
        clang: c_clang.clone(),
        external: native.external.as_ref().map(toolchain::Target::parser),
    };
    let mut last = None;
    for pass in 1..=repeat {
        if clean {
            session = Session::one_shot();
        }
        session.set_detailed_timings(timings);
        if let Some(jobs) = native.jobs {
            session.set_verification_jobs(jobs);
        }
        session.explain_cache(explain_cache);
        session.set_c_header_options(c_options.clone());
        // The manifest profile travels with the graph (including lint/doc
        // rechecks). Supply a session override only for explicit CLI selection.
        if packages.and_then(|graph| graph.firmware) != native.firmware {
            session.set_firmware_target(native.firmware);
        }
        if events {
            let write_result = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
            let error = write_result.clone();
            session.set_compiler_events(move |event| {
                let mut error = error.lock().unwrap();
                if error.is_none() {
                    let mut out = io::stdout().lock();
                    if let Err(problem) = serde_json::to_writer(&mut out, &event.to_json())
                        .map_err(io::Error::other)
                        .and_then(|_| out.write_all(b"\n"))
                        .and_then(|_| out.flush())
                    {
                        *error = Some(problem.to_string());
                    }
                }
            });
            let result = analyze(&mut session, None);
            if let Some(error) = write_result.lock().unwrap().take() {
                return Err(format!("could not write compiler events: {error}"));
            }
            return Ok(result.diagnostics.is_empty());
        }
        let result = analyze(&mut session, None);
        if timings {
            let mut measured = measure(&result);
            measured["manifest_ms"] = json!(if pass == 1 { ms(package_time) } else { 0.0 });
            if explain_cache {
                measured["verification_cache"] = cache_output(&result, cache_mode);
            }
            let inventory = session.cache_inventory();
            measured["cache_inventory"] = json!(inventory);
            if !json {
                eprintln!(
                    "cache entries  parsed {} ({} source bytes)  typed {}  proof {}  std {} (relocated {})  macro {}  staged {}",
                    inventory.parsed_files,
                    inventory.parsed_source_bytes,
                    inventory.typed_bodies,
                    inventory.function_reports,
                    inventory.portable_std_reports,
                    inventory.portable_std_relocated_reports,
                    inventory.macro_entries,
                    inventory.staged_expressions,
                );
            }
            if !json {
                let t = &result.timings;
                eprintln!(
                    "pass {pass}  load {:.3} ms  C headers {:.3} ms  std discovery {:.3} ms  lex {:.3} ms  parse {:.3} ms  resolve {:.3} ms  types {:.3} ms  verify {:.3} ms  verify cache {} hit / {} miss  parse cache {} hit / {} miss  type cache {} hit / {} miss  macro cache {} hit / {} miss  std proof cache {} hit / {} miss  cache {:.3} ms  diagnostics {:.3} ms",
                    ms(t.load),
                    ms(result.project.c_header_time),
                    ms(t.std_discovery),
                    ms(t.lex),
                    ms(t.parse),
                    ms(t.resolve),
                    ms(t.types),
                    ms(t.verify),
                    result.cache.hits,
                    result.cache.misses,
                    result.project.parse_cache_hits,
                    result.project.parse_cache_misses,
                    result.type_cache.hits,
                    result.type_cache.misses,
                    result.project.expansion_cache_hits,
                    result.project.expansion_cache_misses,
                    result.std_cache.hits,
                    result.std_cache.misses,
                    ms(t.cache),
                    ms(t.diagnostics),
                );
            }
            measurements.push(measured);
        }
        if !json && (explain_cache || result.persistent_cache.is_some()) {
            if let Some(stats) = result.persistent_cache {
                let cheap_suffix=if stats.skipped_cheap>0{
                    format!("  {} cheap bypass",stats.skipped_cheap)
                }else{String::new()};
                eprintln!(
                    "pass {pass}  persistent proof cache {}  {} hit / {} miss  {} written{}{}",
                    stats.status,
                    stats.hits,
                    stats.misses,
                    stats.stored,
                    if stats.write_failed {
                        "  write failed"
                    } else {
                        ""
                    },
                    cheap_suffix
                );
            }
            for (id, &decision) in result.cache_decisions.iter().enumerate() {
                eprintln!("pass {pass}  {}: {decision}", qualified_name(&result, id));
            }
        }
        last = Some(result);
    }
    let mut result = last.unwrap();
    if !native.huelibs.is_empty()
        && (native.firmware.is_some()
            || result.project.target == hue::resolve::TargetKind::Freestanding)
    {
        result.diagnostics.push(hue::diag::Diagnostic::error(
            "HUE-PKG004",
            "freestanding targets cannot use hosted .huelib dependencies",
            hue::diag::Span::default(),
        ));
    }
    let mut alternate = None;
    if let Some(graph) = target.and_then(|t| t.alternate.as_ref()) {
        if result.diagnostics.is_empty() {
            // Never reuse typed trees, entry IDs, proof summaries or source
            // spans between OS projections, even under the same APE ABI.
            let mut other = Session::one_shot();
            other.set_source_os(hue::target::SourceOs::default().counterpart().unwrap());
            if let Some(jobs) = native.jobs {
                other.set_verification_jobs(jobs);
            }
            let mut checked = other.check_package(graph, settings);
            if checked.diagnostics.is_empty() && matches!(command, "build" | "run") {
                alternate =
                    build::lower_alternate(&mut checked, &native, result.sources.files.len());
            }
            if !checked.diagnostics.is_empty() {
                result = checked;
            } else if alternate.is_some() {
                // Include both source sets in the build output collision guard.
                result.sources.files.extend(checked.sources.files);
            }
        }
        for diagnostic in &mut result.diagnostics {
            diagnostic.message = format!(
                "{}: {}",
                result.project.source_os.name(),
                diagnostic.message
            );
        }
    }
    if command == "lint" {
        return lint::run(result, json, fix, timings.then_some(measurements), |text| {
            let mut candidate = Session::one_shot();
            candidate.set_c_header_options(c_options);
            analyze(&mut candidate, Some(text))
        });
    }
    if let Some(name) = query {
        return Ok(run_query(&result, name, timings.then_some(measurements)));
    }
    if matches!(command, "build" | "run") {
        let cache = cache_output(&result, cache_mode);
        return Ok(build::run(
            result,
            alternate,
            native,
            json,
            timings.then_some(measurements),
            cache,
            target.map(|target| target.name.as_str()),
            build_report,
        ));
    }
    if command == "doc" {
        return run_doc(
            &result,
            library.is_some(),
            settings,
            externs,
            packages,
            json,
            test_docs,
            timings.then_some(measurements),
            (cache_mode != "session" || explain_cache).then(|| cache_output(&result, cache_mode)),
        );
    }
    let mut runtime_ir = None;
    if result.diagnostics.is_empty() && (optimized_ir || cranelift_ir) {
        let dump = if optimized_ir {
            hue::native::optimized_ir_with_options(&result, native.optimizations)
                .map(|functions| format!("{functions:#?}"))
        } else {
            hue::native::emit_cranelift_with_options(
                &result,
                native.release,
                true,
                native.optimizations,
            )
            .map(|output| output.code.ir.unwrap_or_default())
        };
        match dump {
            Ok(dump) => runtime_ir = Some(dump),
            Err(diagnostic) => result.diagnostics.push(diagnostic),
        }
    }
    let (mut audit_output, audit_locations) = if audit {
        let (mut manifest, locations) = audit::manifest(&result, native.external.as_ref());
        if let Some(ext) = &native.external {
            manifest["target"]["external"] = ext.summary();
        }
        (Some(manifest), locations)
    } else {
        (None, audit::Locations::default())
    };
    if let (Some(path), Some(manifest)) = (audit_baseline, audit_output.as_mut())
        && result.diagnostics.is_empty()
        && let Some(diagnostic) = audit_policy::enforce(&result, manifest, &audit_locations, path)
    {
        result.diagnostics.push(diagnostic);
    }
    if let (Some(path),Some(manifest))=(audit_diff,audit_output.as_mut())
        && result.diagnostics.is_empty()
        && let Some(diagnostic)=audit_policy::report_diff(manifest,path)
    {
        result.diagnostics.push(diagnostic);
    }
    if deny_trust && let Some(span) = audit_locations.first {
        result.diagnostics.push(hue::diag::Diagnostic::error(
            "HUE-V015",
            "verification audit found conditional trust or external-code assumptions; --deny-trust rejects this build",
            span,
        ));
        if let Some(audit) = audit_output.as_mut() {
            audit["status"] = Value::String("REJECTED".into());
            audit["policy"]["denied"] = Value::Bool(true);
            audit["policy"]["diagnostic"] = Value::String("HUE-V015".into());
            audit["policy"]["first_offending_location"] = result.sources.location(span);
        }
    }
    if deny_unchecked && let Some(span) = audit_locations.first_unchecked {
        result.diagnostics.push(hue::diag::Diagnostic::error(
            "HUE-V018",
            "verification audit found an unchecked operation prohibited by --deny-unchecked",
            span,
        ));
        if let Some(audit) = audit_output.as_mut() {
            audit["status"] = json!("REJECTED");
            audit["policy"]["denied"] = json!(true);
            audit["policy"]["diagnostic"] = json!("HUE-V018");
            audit["policy"]["first_unchecked_location"] = result.sources.location(span);
        }
    }
    let ok = result.diagnostics.is_empty();
    let relies_on_allocation = result
        .summaries
        .iter()
        .any(|summary| summary.assumes_allocation_success);
    let uses_foreign_trust = result.assumes_foreign_contracts()
        || native
            .external
            .as_ref()
            .is_some_and(toolchain::Target::has_native_inputs);
    let uses_local_trust = result.assumes_local_trust();
    let has_unchecked = result.has_unchecked_operations();
    let status = if !ok {
        "REJECTED"
    } else if has_unchecked {
        "UNVERIFIED"
    } else if relies_on_allocation || uses_foreign_trust || uses_local_trust {
        "CONDITIONAL"
    } else {
        "VERIFIED"
    };
    let verification: Vec<_> = result.reports.iter().enumerate().filter(|(id, _)| symbols_prefix.is_none_or(|prefix| qualified_name(&result, *id).starts_with(prefix))).map(|(id, report)| {
        let mut entry = json!({"function": qualified_name(&result, id),  "proven":report.proven,"states":report.states,
            "errors": report.diagnostics.len(), "summary": result.summaries[id],"direct_effects":result.functions[id].effects,"callees":result.functions[id].callees.iter().map(|&callee| qualified_name(&result, callee)).collect::<Vec<_>>()});
        entry["trusted_c"] = json!(report.trusted_c.iter().map(|&span| result.sources.location(span)).collect::<Vec<_>>());
        entry["local_trust"] = json!(report.local_trust.iter().map(|&span| result.sources.location(span)).collect::<Vec<_>>());
        entry["unchecked_bounds"] = json!(report.unchecked_bounds.iter().map(|&span| result.sources.location(span)).collect::<Vec<_>>());
        if command == "verify" {
            entry["proof_only"] = json!(result.project.functions[id].function.kind == hue::syntax::FunctionKind::Lemma);
            entry["proven_sites"] = json!(report.proven_sites);
            entry["proven_branches"] = json!(result.proven_branches(id));
            entry["body_allocation"] = json!(result.functions[id].signature.body_allocation);
            if result.functions[id].signature.foreign.is_some() {
                entry["foreign_effects"] = json!(result.functions[id].signature.permission_frame);
            } else if result.functions[id].signature.permission_frame.is_some() {
                entry["checked_effects"] = json!(result.functions[id].signature.permission_frame);
            }
            entry["read_footprint"] = json!(report.read_footprint);
            entry["iteration_bound"] = json!(result.functions[id].iteration_bound);

            entry["write_footprint"] = json!(report.write_footprint);
            entry["static_effects"] = json!({
                "reads": report.static_reads().collect::<Vec<_>>(),
                "writes": report.static_writes().collect::<Vec<_>>(),
                "unknown": report.unknown_static_effects()
            });
            if let Some(origin) = report.allocation_origin {
                entry["allocation_origin"] = result.sources.location(origin);
            }
            entry["allocation_assumptions"] = json!(report.allocation_assumptions.iter()
                .map(|&span| result.sources.location(span)).collect::<Vec<_>>());
            let signature = &result.functions[id].signature;
            entry["ffi"] = json!(signature.ffi);
            entry["foreign_declaration"] = signature.foreign.map_or(Value::Null, |foreign| json!({"abi": foreign.abi, "trust": foreign.trust}));
            entry["foreign_assumptions"] = json!(report.reached_calls.iter().filter_map(|call| {
                let target = &result.functions[call.callee].signature;
                let foreign = target.foreign?;
                let contract = foreign.trust?;
                Some(json!({"contract": contract, "location": result.sources.location(call.span),
                    "declaration": result.sources.location(target.declaration), "trust_location": foreign.trust_span.map(|span| result.sources.location(span)),
                    "function": qualified_name(&result, call.callee), "interface": target.ffi}))
            }).collect::<Vec<_>>());
            let predicates = |expressions: &[hue::ir::Expr]| -> Vec<_> {
                expressions.iter().map(|expr| {
                    let span = expr.span;
                    &result.sources.files[span.file].text[span.start..span.end]
                }).collect()
            };
            if signature.ffi.as_ref().is_some_and(|interface| interface.trusted_caller) {
                entry["native_caller_assumptions"] = json!({
                    "requires": predicates(&signature.requires),
                    "storage_valid_for_call": true,
                    "no_conflicting_concurrent_access": true,
                });
                if signature.allocation == hue::syntax::AllocationEffect::MayAllocate
                    && signature.params.iter().all(|p| matches!(p.ty, hue::ir::Type::Int(_) | hue::ir::Type::CFloat(_)))
                    && matches!(signature.ret, hue::ir::Type::Int(_) | hue::ir::Type::CFloat(_) | hue::ir::Type::Unit)
                {
                    entry["native_caller_assumptions"]["private_allocating_scalar_contract"]=json!(
                        "Executable-internal scalar entry; normal verified allocation/cleanup obligations apply. The hosted allocator must support concurrent calls. No public library/header contract is emitted.");
                }
                let spans=signature.params.iter().enumerate()
                    .filter_map(|(index,p)|p.ty.is_native_byte_span().then_some(index)).collect::<Vec<_>>();
                if !spans.is_empty() {
                    entry["native_caller_assumptions"]["byte_span_parameters"]=json!(spans);
                    entry["native_caller_assumptions"]["byte_span_contract"]=json!("Executable-internal read-only data and u64 byte length. Native caller must provide a valid initialized contiguous byte extent, kept alive and immutable for the entire call; no public C header contract is emitted.");
                }
                let owners=signature.params.iter().enumerate()
                    .filter_map(|(index,p)|p.ty.is_opaque_owner_transfer().then_some(index))
                    .collect::<Vec<_>>();
                let returns_owner=signature.ret.is_opaque_owner_transfer();
                let borrowed_owners = signature.params.iter().enumerate()
                    .filter_map(|(index,p)|p.ty.is_opaque_owner_borrow().then_some(index))
                    .collect::<Vec<_>>();
                if !borrowed_owners.is_empty() {
                    entry["native_caller_assumptions"]["opaque_borrow_parameters"]=json!(borrowed_owners);
                    entry["native_caller_assumptions"]["opaque_borrow_contract"]=json!("The native pointer names a live initialized Hue-owned record; its complete transitive storage is read-only and remains alive throughout this call. Native code must not interpret the private layout.");
                }
                if !owners.is_empty() || returns_owner {
                    entry["native_caller_assumptions"]["opaque_owner_parameters"]=json!(owners);
                    entry["native_caller_assumptions"]["opaque_owner_return"]=json!(returns_owner);
                    entry["native_caller_assumptions"]["opaque_owner_contract"]=json!("A non-null transferred owner is live, unique and uses the same Hue allocator. Native code must transfer it exactly once, never copy or interpret its private payload.");
                }
            }
            entry["requires"] = if signature.inferred_requirement { json!([]) } else { json!(predicates(&signature.requires)) };
            entry["inferred_requires"] = json!(result.inferred_requirements[id].as_slice());
            entry["inferred_ensures"] = json!(result.inferred_contracts[id].as_slice());
            let summary = result.summaries[id];
            entry["verified_ensures"] = if summary.independently_verified() {
                json!(predicates(&signature.ensures))
            } else {
                Value::Array(Vec::new())
            };
            entry["conditional_ensures"] = if summary.status == hue::VerificationStatus::Verified && summary.has_assumptions() {
                json!(predicates(&signature.ensures))
            } else { json!([]) };
        }
        entry
    }).collect();
    if json {
        let diagnostics: Vec<_> = result
            .diagnostics
            .iter()
            .map(|d| d.json(&result.sources))
            .collect();
        let mut response = json!({"ok":ok,"status":status,"diagnostics":diagnostics,"verification":verification,
            "assume_allocation_success":settings.assume_allocation_success});
        if let Some(package) = target {
            response["package"] = json!(package.name);
            if let Some(version) = &package.version {
                response["version"] = json!(version);
            }
        }
        let target = match result.project.target {
            hue::resolve::TargetKind::Hosted => "hosted",
            hue::resolve::TargetKind::Freestanding => "freestanding",
        };
        let allocator = if let Some(selection) = &result.project.allocator {
            let mode = result.project.default_allocator_mode();
            json!({"kind":if mode.is_some() { "selected" } else { "custom" },"provider":mode,"path":selection.path,"span":selection.span})
        } else if result.project.target == hue::resolve::TargetKind::Hosted {
            json!({"kind":"target_default","provider":result.project.default_allocator_mode()})
        } else {
            Value::Null
        };
        let links: Vec<Value> = result.project.links.iter().map(|(name, (kind, span))|
            json!({"name":name, "kind":kind, "location":result.sources.location(*span)})).collect();
        let assets = result.project.assets.iter().map(|(name, asset)| {
            json!({"name":name,"path":asset.path,"bytes":asset.bytes.len(),"sha256":asset.sha256,
                "location":result.sources.location(asset.span)})
        }).collect::<Vec<_>>();
        response["configuration"] = json!({"target":target,"allocator":allocator,"c_abi":result.project.c_abi,"c_build":result.project.c_build,"links":links,"assets":assets});
        if let Some(icon) = &result.project.application_icon {
            response["configuration"]["application_icon"] = json!({"path":icon.path,"sha256":icon.sha256,"bytes":icon.bytes,"width":icon.width});
        }
        if library.is_some() {
            response["configuration"]["native_library"] = json!(true);
        }
        if let Some(ext) = &native.external {
            response["configuration"]["build_target"] = ext.summary();
        }
        if result.project.ape {
            response["configuration"]["build_target"] = json!("ape");
        }
        if command == "verify" {
            let modules: Vec<_> = result.project.module_allocator_selections().map(|(module, directive, provider)| {
                json!({"module":result.project.qualified_module(module),"provider":provider,"location":result.sources.location(directive.span)})
            }).collect();
            if !modules.is_empty() {
                response["configuration"]["module_allocators"] = json!(modules);
            }
        }
        if memory {
            response["memory"] = memory_report(&result);
        }
        response["assumes_foreign_contracts"] = json!(uses_foreign_trust);
        response["assumes_local_trust"] = json!(uses_local_trust);
        response["has_unchecked_operations"] = json!(has_unchecked);
        response["c_modules"] = json!(result.project.c_modules.iter().map(|(&id, module)| json!({
            "module": result.project.qualified_module(id),
            "sources": module.sources.iter().map(|(path, span)| json!({"path": path, "location":result.sources.location(*span)})).collect::<Vec<_>>(),
            "headers": module.headers.iter().map(|(path, span)| json!({"path": path, "location":result.sources.location(*span)})).collect::<Vec<_>>(),
            "blocks": module.blocks.iter().map(|source| result.sources.location(source.span)).collect::<Vec<_>>(),
        })).collect::<Vec<_>>());
        response["c_bindings"] = c_bindings(&result);
        response["c_header_diagnostics"] = c_header_diagnostics(&result);
        if cache_mode != "session" || explain_cache {
            response["verification_cache"] = cache_output(&result, cache_mode);
        }
        if timings {
            response["timings"] = Value::Array(measurements);
        }
        if command == "verify" {
            let layers: Vec<Vec<Vec<_>>> = result
                .verification_layers
                .iter()
                .map(|layer| {
                    layer
                        .iter()
                        .map(|group| {
                            group
                                .iter()
                                .map(|&id| qualified_name(&result, id))
                                .collect()
                        })
                        .collect()
                })
                .collect();
            response["verification_layers"] = json!(layers);
        }
        if audit {
            response["audit"] = audit_output.take().expect("audit output requested");
        }
        if command == "expand" {
            let expansions: Vec<_> = result
                .project
                .expansions
                .iter()
                .map(|expansion| {
                    let mut item = serde_json::to_value(expansion).expect("serialize expansion");
                    item["text"] = result.sources.files[expansion.generated_file]
                        .text
                        .as_str()
                        .into();
                    item["origins"] = result.sources.expansion_origins(expansion.generated_file);
                    item
                })
                .collect();
            response["expansions"] = json!(expansions);
        }
        if command == "symbols" {
            response["symbols"] = json!(project_symbols(&result, |name| symbols_prefix.is_none_or(|prefix| name.starts_with(prefix))));
            response["enum_layouts"] = json!(hue::adt_layout::enum_layouts(
                &result.project,
                &result.functions
            ));
        }
        if command == "ir" {
            response["ir"] = if optimized_ir || cranelift_ir {
                json!(runtime_ir)
            } else {
                json!(format!("{:#?}", result.functions))
            };
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&response).expect("serialize frontend output")
        );
    } else {
        for diagnostic in &result.project.c_header_diagnostics {
            eprint!(
                "{}",
                diagnostic
                    .render(&result.sources)
                    .replacen("error[", "warning[", 1)
            );
        }
        for diagnostic in &result.diagnostics {
            eprint!("{}", diagnostic.render(&result.sources));
        }
        if memory {
            let report = memory_report(&result);
            println!(
                "Source storage reservations  data-stack {} regions / {} B  scalar statics {} B",
                report["data_stack_region_count"],
                report["data_stack_reserved_bytes"],
                report["scalar_static_payload_bytes"],
            );
            for region in report["data_stacks"].as_array().unwrap() {
                println!(
                    "  {}::{}  {} elements / {} B  alignment {} B",
                    region["function"].as_str().unwrap(),
                    region["binding"].as_str().unwrap(),
                    region["capacity_elements"],
                    region["reserved_bytes"],
                    region["alignment_bytes"],
                );
            }
            println!("Native frame size and peak live bytes unavailable.");
        }
        if command == "expand" {
            for expansion in &result.project.expansions {
                let generated = &result.sources.files[expansion.generated_file];
                println!("{}\n{}", generated.path.display(), generated.text);
            }
        } else if command == "symbols" {
            for item in project_symbols(&result, |name| symbols_prefix.is_none_or(|prefix| name.starts_with(prefix))) {
                println!(
                    "{} {}",
                    item["kind"].as_str().unwrap(),
                    item["name"].as_str().unwrap()
                );
            }
            for layout in hue::adt_layout::enum_layouts(&result.project, &result.functions) {
                if let (Some(stride), Some(align), Some(tag)) =
                    (layout.stride, layout.align, layout.tag_bytes)
                {
                    println!(
                        "  layout {}: {stride} bytes per element, alignment {align}, {tag}-byte tag",
                        layout.name
                    );
                }
                if let Some(advisory) = layout.advisory {
                    println!(
                        "    {} waste up to {} bytes per element. {}",
                        advisory.variants.join(", "),
                        advisory.maximum_wasted_bytes,
                        advisory.help
                    );
                }
            }
        } else if command == "ir" && dot {
            print_dot(&result);
        } else if command == "ir" && (optimized_ir || cranelift_ir) {
            if let Some(ir) = runtime_ir {
                println!("{ir}");
            }
        } else if command == "ir" {
            for function in &result.functions {
                println!("{}\n{function:#?}", qualified_name(&result, function.id));
            }
        } else if command == "verify" {
            if audit && let Some(manifest) = &audit_output {
                audit::print(manifest);
            }
            if relies_on_allocation {
                println!("Assumption: the hosted allocator succeeds at reached allocation sites.");
            }
            if has_unchecked {
                println!(
                    "Unverified operations are present. Use --audit for the exact sites and affected callers."
                );
            }
            if uses_local_trust {
                println!(
                    "Assumption: reached local #trust premises hold. Use --audit for scope and reasons."
                );
            }
            if uses_foreign_trust {
                println!(
                    "Assumption: foreign implementations and native callers honor their declared contracts."
                );
            }
            for &id in result.verification_layers.iter().flatten().flatten() {
                let report = &result.reports[id];
                let status = if !report.diagnostics.is_empty() {
                    "REJECTED"
                } else if result.functions[id].signature.foreign.is_some() {
                    "FOREIGN DECLARATION"
                } else if result.summaries[id].status == hue::VerificationStatus::Unverified {
                    "UNVERIFIED"
                } else if result.summaries[id].status == hue::VerificationStatus::Unavailable {
                    "UNAVAILABLE PROVIDER"
                } else if result.summaries[id].status == hue::VerificationStatus::Declared {
                    "DEFERRED GENERIC BODY"
                } else if result.functions[id]
                    .signature
                    .ffi
                    .as_ref()
                    .is_some_and(|ffi| ffi.trusted_caller)
                {
                    "NATIVE CALLER CONTRACT"
                } else if result.summaries[id].assumes_local_trust {
                    "LOCAL TRUST ASSUMPTION"
                } else if result.summaries[id].assumes_foreign_contracts {
                    "FOREIGN CONTRACT ASSUMPTION"
                } else if result.summaries[id].assumes_allocation_success {
                    "ALLOCATION ASSUMPTION"
                } else {
                    "PROVEN"
                };
                println!(
                    "{}: {} ({} obligations proved, {} states)",
                    qualified_name(&result, id),
                    status,
                    report.proven,
                    report.states
                );
                if let Some(condition) = &result.inferred_requirements[id] {
                    println!("  inferred req {condition}");
                }
                if let Some(condition) = &result.inferred_contracts[id] {
                    println!("  inferred ens {condition}");
                }
                for &span in &report.trusted_c {
                    let location = result.sources.location(span);
                    if let Some(path) = location["path"].as_str() {
                        println!(
                            "  trusted C at {path}:{}:{}",
                            location["line"], location["column"]
                        );
                    }
                }
            }
        } else if ok {
            println!(
                "Checked {} function(s){}.",
                result.functions.len(),
                if relies_on_allocation {
                    " with allocation success assumed"
                } else {
                    ""
                }
            );
            if uses_foreign_trust {
                println!(
                    "Assumption: foreign implementations and native callers honor their declared contracts."
                );
            }
        }
    }
    Ok(ok)
}

fn run_cache(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<bool, String> {
    let operation = args.next().ok_or("cache needs stats, prune, inventory or audit")?;
    if operation == "inventory" || operation == "audit" {
        let rest=args.collect::<Vec<_>>();
        let (path,json)=match rest.as_slice(){
            []=>(None,false),[flag] if flag=="--json"=>(None,true),
            [path]=>(Some(PathBuf::from(path)),false),
            [path,flag] if flag=="--json"=>(Some(PathBuf::from(path)),true),
            _=>return Err("usage: hue cache <inventory|audit> [DIR] [--json]".into()),
        };
        let path=path.or_else(||match env::var_os("HUE_CACHE_DIR"){
            Some(x)=>(!x.is_empty()).then(||PathBuf::from(x)),
            None=>hue::installation::installed_cache_root(),
        }).ok_or("no installed shared cache is configured; specify DIR")?;
        return show_cache_inventory(&path,json,operation=="audit");
    }
    let path = PathBuf::from(args.next().ok_or("cache needs a proof cache file")?);
    let json = match args.next() {
        None => false,
        Some(flag) if flag == "--json" && args.next().is_none() => true,
        _ => return Err("usage: hue cache <stats|prune> FILE [--json]".into()),
    };
    if operation=="stats" && fs::symlink_metadata(&path).is_ok_and(|m|m.is_dir()){
        return show_cache_inventory(&path,json,false);
    }
    let inventory = match operation.to_str() {
        Some("stats") => hue::inspect_proof_cache(&path),
        Some("prune") => hue::prune_proof_cache(&path),
        _ => return Err("cache needs stats, prune, inventory or audit".into()),
    }
    .map_err(|error| format!("{}: {error}", path.display()))?;
    if json {println!("{}", json!(inventory));}
    else {println!("{}  {}  {} bytes  {} entries",path.display(),inventory.status,inventory.bytes,inventory.entries);}
    Ok(true)
}
fn show_cache_inventory(path:&Path,json:bool,deep:bool)->Result<bool,String>{
    hue::cache_limits::configured()?;
    let inventory=cache_inventory::inspect(path,deep).map_err(|e|format!("{}: {e}",path.display()))?;
    let ok=!deep || (inventory.skipped_redirects==0 && inventory.layers.iter().all(|l|!matches!(l.status,"not_directory"|"not_file")&&l.audit.as_ref().is_none_or(|a|a.invalid_files==0&&a.unavailable_files==0)));
    if json {println!("{}",json!(inventory));}
    else {
        println!("{}  {}  {} stored bytes ({} files)",path.display(),inventory.status,inventory.stored_bytes,inventory.artifact_files);
        for layer in &inventory.layers {
            println!("  {:26} {:13} {:>12} bytes  {:>5} files",layer.name,layer.status,layer.stored_bytes,layer.artifact_files);
            if let Some(a)=&layer.audit{println!("    checked {}: {} valid, {} stale, {} invalid, {} unavailable, {} vanished; {} decoded bytes",a.checked_files,a.valid_files,a.stale_files,a.invalid_files,a.unavailable_files,a.vanished_files,a.decoded_bytes);for issue in &a.issues{println!("    {}: {}",issue.file,issue.status);}}
        }
        println!("  staging {} bytes; locks {} bytes; {} ignored entries; {} skipped redirects",inventory.staging_bytes,inventory.lock_bytes,inventory.ignored_entries,inventory.skipped_redirects);
        println!("  publication budget {} bytes across layers",inventory.publication_budget_bytes);
    }
    Ok(ok)
}

fn ms(duration: std::time::Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn c_bindings(result: &Check) -> Value {
    json!(
        result
            .project
            .c_bindings
            .iter()
            .map(|binding| json!({
                "name": binding.name,
                "module": result.project.qualified_module(binding.module),
                "kind": binding.kind, "generated": binding.generated,
                "declaration": binding.declaration,
                "location": result.sources.location(binding.origin),
                "import": result.sources.location(binding.import),
            }))
            .collect::<Vec<_>>()
    )
}

fn c_header_diagnostics(result: &Check) -> Value {
    json!(
        result
            .project
            .c_header_diagnostics
            .iter()
            .map(|diagnostic| {
                let mut row = diagnostic.json(&result.sources);
                row["severity"] = "warning".into();
                row
            })
            .collect::<Vec<_>>()
    )
}

fn measure(result: &Check) -> Value {
    let t = result.timings;
    json!({"load_ms":ms(t.load),"c_header_ms":ms(t.c_header),"std_discovery_ms":ms(t.std_discovery),"cache_ms":ms(t.cache),"diagnostics_ms":ms(t.diagnostics),"lex_ms":ms(t.lex),"parse_ms":ms(t.parse),"syntax_cache_ms":ms(t.syntax_cache),"persistent_parse_hits":result.project.persistent_parse_hits,"resolve_ms":ms(t.resolve),
        "macro_expansion_scope_ms":ms(t.macro_expansion_scope),"generic_specialization_scope_ms":ms(t.generic_specialization_scope),"resolution_replay_wall_ms":ms(t.resolution_replay_wall),"resolution_replay_count":t.resolution_replay_count,"sema_lower_wall_ms":ms(t.sema_lower_wall),"type_ms":ms(t.types),"body_lowering_workers":result.body_lowering_workers,"verify_ms":ms(t.verify),"cache_hits":result.cache.hits,"cache_misses":result.cache.misses,"parse_cache_hits":result.project.parse_cache_hits,"parse_cache_misses":result.project.parse_cache_misses,"type_cache_hits":result.type_cache.hits,"persistent_type_hits":result.persistent_type_hits,"type_cache_misses":result.type_cache.misses,"expansion_cache_hits":result.project.expansion_cache_hits,"persistent_expansion_hits":result.project.persistent_expansion_hits,"expansion_cache_misses":result.project.expansion_cache_misses,"std_verify_hits":result.std_cache.hits,"std_verify_misses":result.std_cache.misses,"std_portable_hits":result.std_portable_hits,"persistent_cache":result.persistent_cache})
}

fn cache_output(result: &Check, mode: &str) -> Value {
    let decisions: Vec<_> = result
        .cache_decisions
        .iter()
        .enumerate()
        .map(|(id, decision)| json!({"function":qualified_name(result, id), "decision":decision}))
        .collect();
    json!({"mode": mode, "hits":result.cache.hits, "misses":result.cache.misses,
        "persistent":result.persistent_cache, "decisions":decisions})
}

fn run_doc(
    result: &Check,
    native_library: bool,
    settings: Settings,
    externs: &BTreeMap<String, PathBuf>,
    packages: Option<&hue::resolve::PackageGraph>,
    json: bool,
    test_docs: bool,
    timings: Option<Vec<Value>>,
    cache: Option<Value>,
) -> Result<bool, String> {
    let diagnostics: Vec<_> = result
        .diagnostics
        .iter()
        .map(|error| error.json(&result.sources))
        .collect();
    let documentation = if !diagnostics.is_empty() {
        None
    } else if native_library {
        Some(hue::huedoc::collect_native_library(result)?)
    } else {
        Some(hue::huedoc::collect(result)?)
    };
    let examples = if let Some(documentation) = &documentation
        && test_docs
    {
        documentation.verify_examples_with_sources(settings, externs, packages)?
    } else {
        Vec::new()
    };
    let ok = documentation.is_some() && examples.iter().all(|example| example.status != "REJECTED");
    if json {
        let mut output = json!({"ok": ok, "diagnostics": diagnostics, "documentation": documentation, "example_checks": examples});
        if let Some(timings) = timings {
            output["timings"] = json!(timings);
        }
        if let Some(cache) = cache {
            output["verification_cache"] = cache;
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&output).expect("serialize documentation")
        );
    } else {
        for error in &result.diagnostics {
            eprint!("{}", error.render(&result.sources));
        }
        if let Some(documentation) = documentation {
            print!("{}", documentation.markdown());
        }
        for example in &examples {
            if matches!(example.status, "CONDITIONAL" | "UNVERIFIED" | "REJECTED") {
                eprintln!(
                    "{} {} ({}:{})",
                    example.status,
                    example.item,
                    example.location["path"],
                    example.location["line"]
                );
                if let Some(expected) = &example.expected_failure {
                    eprintln!(
                        "  expected {} {} at example line {}",
                        expected.code, expected.status, expected.line
                    );
                }
                for diagnostic in &example.diagnostics {
                    eprintln!(
                        "  {} {} (example line {})",
                        diagnostic["code"], diagnostic["message"], diagnostic["location"]["line"]
                    );
                }
            }
        }
        if test_docs {
            let count = |status| {
                examples
                    .iter()
                    .filter(|example| example.status == status)
                    .count()
            };
            eprintln!(
                "Documentation examples: {} verified, {} expected failures, {} conditional, {} rejected, {} unverified.",
                count("VERIFIED"),
                count("EXPECTED_FAILURE"),
                count("CONDITIONAL"),
                count("REJECTED"),
                count("UNVERIFIED")
            );
        }
    }
    Ok(ok)
}

fn run_query(result: &Check, name: &str, timings: Option<Vec<Value>>) -> bool {
    let requested = |candidate: &str| {
        candidate == name || !name.contains("::") && candidate.rsplit("::").next() == Some(name)
    };
    let candidates = project_symbols(result, requested);
    let diagnostics: Vec<_> = result
        .diagnostics
        .iter()
        .map(|d| d.json(&result.sources))
        .collect();
    let mut response = json!({"version": 1, "query": name, "diagnostics": diagnostics});
    let complete = if let [item] = candidates.as_slice() {
        let mut found = item.clone();
        if item["kind"] == "function"
            && let Some(id) = result
                .project
                .functions
                .iter()
                .enumerate()
                .find_map(|(id, _)| {
                    (item["name"].as_str() == Some(&qualified_name(result, id))).then_some(id)
                })
        {
            if let Some(function) = result.functions.get(id) {
                let calls: Vec<_> = function
                    .callees
                    .iter()
                    .map(|&callee| qualified_name(result, callee))
                    .collect();
                let callers: Vec<_> = result
                    .functions
                    .iter()
                    .filter(|caller| caller.callees.contains(&id))
                    .map(|caller| qualified_name(result, caller.id))
                    .collect();
                let sources = &result.sources;
                let clauses = |expressions: &[hue::ir::Expr]| -> Vec<_> {
                    expressions
                        .iter()
                        .map(|expr| {
                            let span = expr.span;
                            let text = &sources.files[span.file].text[span.start..span.end];
                            json!({"text": text, "location": sources.location(span)})
                        })
                        .collect()
                };
                found["calls"] = json!(calls);
                found["callers"] = json!(callers);
                found["requires"] = if function.signature.inferred_requirement {
                    json!([])
                } else {
                    json!(clauses(&function.signature.requires))
                };
                found["ensures"] = json!(clauses(&function.signature.ensures));
                found["inferred_requires"] = json!(
                    result
                        .inferred_requirements
                        .get(id)
                        .and_then(Option::as_ref)
                );
                found["inferred_ensures"] =
                    json!(result.inferred_contracts.get(id).and_then(Option::as_ref));
                found["summary"] = json!(result.summaries.get(id));
                found["proof_only"] = json!(
                    result.project.functions[id].function.kind == hue::syntax::FunctionKind::Lemma
                );

                if function.signature.foreign.is_some() {
                    found["foreign_effects"] = json!(function.signature.permission_frame);
                } else if function.signature.permission_frame.is_some() {
                    found["checked_effects"] = json!(function.signature.permission_frame);
                }
                found["iteration_bound"] = json!(function.iteration_bound);
                if let Some(report) = result.reports.get(id) {
                    if function.signature.foreign.is_none() {
                        found["read_footprint"] = json!(report.read_footprint);
                        found["write_footprint"] = json!(report.write_footprint);
                    }
                    found["static_effects"] = json!({
                        "reads": report.static_reads().collect::<Vec<_>>(),
                        "writes": report.static_writes().collect::<Vec<_>>(),
                        "unknown": report.unknown_static_effects()
                    });
                    found["reached_calls"] = json!(report.reached_calls.iter().map(|call| {
                        json!({"name": qualified_name(result, call.callee), "location": sources.location(call.span)})
                    }).collect::<Vec<_>>());
                    found["proven_sites"] = json!(report.proven_sites.iter().map(|proof| {
                        json!({"code": proof.code, "location": sources.location(proof.span)})
                    }).collect::<Vec<_>>());
                    found["proven_branches"] = json!(result.proven_branches(id));
                    found["failed_proofs"] = json!(
                        report
                            .diagnostics
                            .iter()
                            .map(|d| d.json(sources))
                            .collect::<Vec<_>>()
                    );
                }
            }
            let module = result.project.functions[id].module;
            let mut seen = HashSet::new();
            found["module_dependencies"] = json!(result.project.dependencies.iter().filter(|edge| edge.from == module)
                .filter_map(|edge| {
                    let kind = match edge.kind {
                        hue::resolve::DependencyKind::Containment => "containment",
                        hue::resolve::DependencyKind::Import => "import",
                        hue::resolve::DependencyKind::Reference => "reference",
                    };
                    seen.insert((edge.to, kind, edge.span)).then(|| {
                        json!({"to": result.project.qualified_module(edge.to), "kind": kind, "location": result.sources.location(edge.span)})
                    })
                })
                .collect::<Vec<_>>());
        }
        response["item"] = found;
        true
    } else {
        response["candidates"] = json!(
            candidates
                .iter()
                .map(|item| &item["name"])
                .collect::<Vec<_>>()
        );
        response["error"] = json!(if candidates.is_empty() {
            "name not found"
        } else {
            "use a qualified name to resolve ambiguity"
        });
        false
    };
    let ok = complete && result.diagnostics.is_empty();
    response["ok"] = json!(ok);
    if let Some(timings) = timings {
        response["timings"] = json!(timings);
    }
    println!("{response}");
    ok
}

fn project_symbols(result: &Check, matches: impl Fn(&str) -> bool) -> Vec<Value> {
    let sources = &result.sources;
    let markers = |span| result.project.declaration_markers.get(&span).into_iter().flatten()
        .map(|marker| json!({"name": marker.name, "definition": sources.location(marker.definition), "location": sources.location(marker.invocation)}))
        .collect::<Vec<_>>();
    let (types, _) = hue::reflection::RecordTypes::resolve(&result.project);
    let records = types
        .records(&result.project)
        .filter(|record| matches(&record.name))
        .map(|record| {
            let fields: Vec<_> = record
                .fields
                .iter()
                .map(|field| {
                    let ty = field.type_span;
                    json!({
                        "name": field.name,

                        "visibility": field.visibility,
                        "type_syntax": &sources.files[ty.file].text[ty.start..ty.end],
                        "serialization": field.serialization,
                        "default": field.default.map(|expr| &sources.files[expr.span.file].text[expr.span.start..expr.span.end]),
                        "type": field.ty.to_string(),
                        "location": sources.location(field.span),
                    })
                })
                .collect();
            json!({
                "kind": "record",
                "name": record.name,

                        "visibility": record.visibility,
                "location": sources.location(record.span),
                "fields": fields,
                "markers": markers(record.span),
                "c_layout": record.c_layout,
            })
        });
    let functions = result.project.functions.iter().enumerate().filter_map(|(id, entry)| {
        let name = qualified_name(result, id);
        if !matches(&name) {
            return None;
        }
        let typed = result.functions.get(id).filter(|function| function.id == id);
        let bindings = |locals: &[hue::ir::Local]| -> Vec<Value> {
            locals.iter().filter(|local| !local.name.starts_with('<')).map(|local| json!({
                "name": local.name,
                "type": local.ty.to_string(),
                "mutable": local.mutable,
                "location": sources.location(local.span),
            })).collect()
        };
        Some(json!({
            "kind": "function",
            "name": name,

            "visibility": entry.visibility,
            "declared_method_visibility": result.project.declared_method_visibility(id),
            "generated_by": result.project.generated_origin(entry.span).map(|(name, expansion)| json!({
                "name": name, "definition": sources.location(expansion.definition), "location": sources.location(expansion.invocation)
            })),
            "location": sources.location(entry.span),
            "markers": markers(entry.span),
            "parameters": typed.map(|function| bindings(&function.signature.params)),
            "locals": typed.map(|function| bindings(&function.locals[function.signature.params.len()..])),
            "return": typed.map(|function| function.signature.ret.to_string()),
            "allocation": typed.map(|function| function.signature.allocation),
            "ffi": typed.and_then(|function| function.signature.ffi.as_deref()),
            "foreign": typed.and_then(|function| function.signature.foreign).map(|foreign| json!({"abi":foreign.abi, "trust":foreign.trust})) ,
        }))
    });
    records.chain(functions).collect()
}

fn run_bindgen(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<bool, String> {
    use hue::ffi::{CAbi, bindgen};
    let mut header = None;
    let mut ast = None;
    let mut clang = None;
    let mut abi = CAbi::default();
    let mut json = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--json") => json = true,
            Some("--abi") => {
                abi = match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
                    Some("win64") => CAbi::Win64,
                    Some("sysv64") => CAbi::Sysv64,
                    Some("aapcs64") => CAbi::Aapcs64,
                    Some("apple_arm64") => CAbi::AppleArm64,
                    _ => return Err("--abi expects sysv64, win64, aapcs64 or apple_arm64".into()),
                }
            }
            Some("--ast") => {
                ast = Some(PathBuf::from(
                    args.next().ok_or("--ast expects an AST file")?,
                ))
            }
            Some("--clang") if cfg!(windows) => {
                return Err(
                    "Windows binding generation uses the native tools shipped with Hue".into(),
                );
            }
            Some("--clang") => {
                clang = Some(PathBuf::from(
                    args.next().ok_or("--clang expects an executable path")?,
                ))
            }
            Some(flag) if flag.starts_with('-') => {
                return Err(format!("unknown bindgen option '{flag}'"));
            }
            _ if header.is_none() => header = Some(PathBuf::from(arg)),
            _ => return Err("bindgen expects one C header".into()),
        }
    }
    let header = header.ok_or("bindgen expects a C header")?;
    if clang.is_some() && ast.is_some() {
        return Err("choose one of --clang or --ast".into());
    }
    let text =
        fs::read_to_string(&header).map_err(|error| format!("{}: {error}", header.display()))?;
    let input = if let Some(ast) = ast {
        fs::read(&ast).map_err(|error| format!("{}: {error}", ast.display()))?
    } else {
        #[cfg(windows)]
        {
            bindgen::bundled_ast(&header, abi)?
        }
        #[cfg(not(windows))]
        bindgen::clang_ast(
            &clang.unwrap_or_else(|| PathBuf::from("clang")),
            &header,
            abi,
        )?
    };
    let output = bindgen::generate(&input, &header, &text, abi)?;
    let ok = output.diagnostics.is_empty();
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&output).expect("serialize C bindings")
        );
    } else {
        print!("{}", output.source);
        for diagnostic in output.diagnostics {
            eprintln!(
                "{}:{}:{} [{}] {}",
                diagnostic.path,
                diagnostic.line,
                diagnostic.column,
                diagnostic.code,
                diagnostic.message
            );
        }
    }
    Ok(ok)
}

fn memory_report(result: &Check) -> Value {
    let mut reserved = 0u64;
    let regions = result
        .data_stack_regions()
        .map(|region| {
            reserved += region.reserved_bytes;
            json!({
                "function": qualified_name(result, region.function),
                "binding": region.binding,
                "location": result.sources.location(region.span),
                "capacity_elements": region.capacity_elements,
                "alignment_bytes": region.alignment_bytes,
                "reserved_bytes": region.reserved_bytes,
            })
        })
        .collect::<Vec<_>>();
    let recursive_components = result
        .verification_layers
        .iter()
        .flatten()
        .filter(|component| {
            component.len() > 1
                || result.functions[component[0]]
                    .callees
                    .contains(&component[0])
        })
        .count();
    let entry_summary = result.runtime_entry_summary();
    json!({
        "scope": "typed_source_declarations",
        "data_stack_region_count": regions.len(),
        "data_stack_reserved_bytes": reserved,
        "data_stacks": regions,
        "scalar_static_payload_bytes": result.scalar_static_payload_bytes(),
        "native_stack_bytes": null,
        "peak_live_bytes": null,
        "recursive_call_components": recursive_components,
        "may_allocate_heap": entry_summary.map(|summary| summary.effects.may_allocate),
        "entry_assumes_foreign_contracts": entry_summary.map(|summary| summary.assumes_foreign_contracts),
        "entry_assumes_local_trust": entry_summary.map(|summary| summary.assumes_local_trust),
        "verification_passed": result.diagnostics.is_empty(),
    })
}

fn qualified_name(result: &Check, id: usize) -> String {
    let entry = &result.project.functions[id];
    if entry.trait_contract.is_some() {
        return entry.function.name.clone();
    }
    format!(
        "{}::{}",
        result.project.qualified_module(entry.module),
        entry.function.name
    )
}

fn print_dot(result: &Check) {
    println!("digraph hue {{");
    for function in &result.functions {
        let id = function.id;
        println!("  subgraph cluster_{id} {{");
        let label = qualified_name(result, id);
        println!("    label={label:?};");
        for (block, data) in function.blocks.iter().enumerate() {
            let label = format!("b{block} ({} instr)", data.instructions.len());
            println!("    f{id}b{block} [label={label:?}];");
            match &data.end {
                Terminator::Goto(dest) => println!("    f{id}b{block} -> f{id}b{dest};"),
                Terminator::Branch { yes, no, .. } => {
                    println!("    f{id}b{block} -> f{id}b{yes} [label=\"true\"];");
                    println!("    f{id}b{block} -> f{id}b{no} [label=\"false\"];");
                }
                Terminator::Return(_) | Terminator::Unreachable | Terminator::RequirementFailed => {
                }
            }
        }
        println!("  }}");
    }
    println!("}}");
}
