//! A target is an explicit local input. Frontend checks may run its header parser.
//! Keep compiler-facing facts separate from paths to proprietary SDK files.
use hue::{
    ffi::{CAbi, bindgen::ExternalParser},
    target::{ExternalTarget, SourceOs},
    resolve::TargetKind,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u32,
    name: String,
    arch: String,
    abi: String,
    data_layout: String,
    os: String,
    environment: String,
    backend: String,
    capabilities: BTreeSet<String>,
    #[serde(default)]
    features: BTreeSet<String>,
    #[serde(default)]
    modules: BTreeMap<String, String>,
    entry: String,
    entry_symbol: Option<String>,
    toolchain: Tools,
    #[serde(default)]
    reviewed_provider: Option<ReviewedProviderManifest>,
    #[serde(default)]
    package: Vec<Step>,
    #[serde(default)]
    deploy: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewedProviderManifest {
    module: String,
    provider: String,
    method: String,
    symbol: String,
    object: String,
    blake3: String,
    contract: String,
}

/// GNU driver or a command prefix, e.g. ["zig", "cc", "-target", "x86_64-linux-gnu"].
/// Never split whitespace in a path or pass arguments through a shell.
#[derive(Default, Clone, Deserialize)]
#[serde(try_from = "CommandSpec")]
pub(crate) struct Driver {
    pub program: String,
    pub args: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CommandSpec {
    Name(String),
    Prefix(Vec<String>),
}

impl TryFrom<CommandSpec> for Driver {
    type Error = String;

    fn try_from(value: CommandSpec) -> Result<Self, String> {
        let mut args = match value {
            CommandSpec::Name(name) => vec![name],
            CommandSpec::Prefix(args) => args,
        }
        .into_iter();
        let program = args
            .next()
            .filter(|s| !s.trim().is_empty())
            .ok_or("empty toolchain command")?;
        Ok(Self {
            program,
            args: args.collect(),
        })
    }
}

#[derive(Deserialize, Default, Clone)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Tools {
    pub cc: Driver,
    pub cxx: Driver,
    pub linker: Driver,
    pub sysroot: Option<String>,
    pub header_clang: Option<String>,
    pub header_target: Option<String>,
    pub sources: Vec<String>,
    pub startup: Vec<String>,
    pub includes: Vec<String>,
    pub library_paths: Vec<String>,
    pub libraries: Vec<String>,
    pub flags: Vec<String>,
    pub cflags: Vec<String>,
    pub cxxflags: Vec<String>,
    pub ldflags: Vec<String>,
    /// Optional exact argv template for SDK linkers which are not GNU drivers.
    /// Each template argument expands to one argv item per value, never a shell.
    pub link_arguments: Vec<String>,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Step {
    pub program: String,
    pub args: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct Target {
    pub manifest: PathBuf,
    pub name: String,
    pub os: SourceOs,
    pub frontend: ExternalTarget,
    pub vendor_entry: Option<String>,
    pub generate_main: bool,
    pub vendor_main: bool,
    pub tools: Tools,
    pub package: Vec<Step>,
    pub deploy: Vec<Step>,
}

fn expand(value: &str, base: &Path) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = value;
    while let Some((prefix, suffix)) = rest.split_once("${") {
        out.push_str(prefix);
        let (name, tail) = suffix
            .split_once('}')
            .ok_or("unterminated ${VAR} in target")?;
        if !identifier(name) {
            return Err(format!("invalid environment variable '{name}'"));
        }
        let value = if name == "HUE_TARGET_DIR" {
            base.to_str().ok_or("target directory is not valid UTF-8")?.to_owned()
        } else {
            std::env::var(name)
                .ok()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("set local environment variable {name} for this target"))?
        };
        out.push_str(&value);
        rest = tail;
    }
    out.push_str(rest);
    Ok(out)
}

fn identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|c| c == b'_' || c.is_ascii_alphabetic())
        && bytes.all(|c| c == b'_' || c.is_ascii_alphanumeric())
}

fn label(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A single placeholder per argv item. Prefix/suffix are literal, and list
/// expansion emits one argument per item even when paths contain whitespace.
pub(crate) fn link_slot(arg: &str) -> Result<Option<(&str, &str, &str)>, String> {
    let Some((before, tail)) = arg.split_once('{') else {
        return if arg.contains('}') { Err(format!("invalid SDK link argument '{arg}'")) } else { Ok(None) };
    };
    let (name, after) = tail.split_once('}').ok_or_else(|| format!("unclosed SDK link argument '{arg}'"))?;
    if before.contains('}') || after.contains(['{','}']) || !matches!(name,
        "output"|"objects"|"startup"|"library_paths"|"libraries"|"archives"|"static_libraries"|"dynamic_libraries") {
        return Err(format!("invalid SDK link argument '{arg}'"));
    }
    if matches!(name, "objects"|"startup"|"archives") && (!before.is_empty() || !after.is_empty()) {
        return Err(format!("SDK link placeholder {{{name}}} must be a standalone argument"));
    }
    Ok(Some((before,name,after)))
}

impl Target {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let manifest = std::path::absolute(path).map_err(|e| e.to_string())?;
        let m: Manifest = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if m.format != 1 || !label(&m.name) {
            return Err(
                "expected target format = 1 and a simple alphanumeric name (also - or _)".into(),
            );
        }
        if hue::target::reserved_provider_target_name(&m.name) {
            return Err(format!("external target name '{}' is reserved for a built-in target selector", m.name));
        }
        if !matches!(m.arch.as_str(), "x86_64" | "aarch64") || m.backend != "c" {
            return Err("external targets require arch = 'x86_64' or 'aarch64', backend = 'c'".into());
        }
        let environment=match m.environment.as_str() {
            "hosted"=>TargetKind::Hosted,
            "freestanding"=>TargetKind::Freestanding,
            _=>return Err("external target environment must be 'hosted' or 'freestanding'".into()),
        };
        let (abi, os) = match (m.abi.as_str(), m.data_layout.as_str(), m.os.as_str()) {
            ("win64", "llp64-le", "windows") => (CAbi::Win64, SourceOs::Windows),
            ("sysv64", "lp64-le", "linux") => (CAbi::Sysv64, SourceOs::Linux),
            ("win64", "llp64-le", "none") => (CAbi::Win64, SourceOs::Other),
            ("sysv64", "lp64-le", "none") => (CAbi::Sysv64, SourceOs::Other),
            ("aapcs64", "lp64-le", "linux") => (CAbi::Aapcs64, SourceOs::Linux),
            ("aapcs64", "lp64-le", "none") => (CAbi::Aapcs64, SourceOs::Other),
            ("apple_arm64", "lp64-le", "macos") => (CAbi::AppleArm64, SourceOs::Macos),
            _ => return Err("incompatible target ABI, data_layout or os: use win64/llp64-le/windows, sysv64/lp64-le/linux, aapcs64/lp64-le/linux, or apple_arm64/lp64-le/macos; os = 'none' is also allowed for non-Apple ABIs".into()),
        };
        if environment==TargetKind::Freestanding {
            if os!=SourceOs::Other || !matches!(abi,CAbi::Sysv64|CAbi::Aapcs64) {
                return Err("external freestanding targets currently require os = 'none' and a supported ELF LP64 ABI".into());
            }
            if m.entry!="vendor-main" {
                return Err("external freestanding targets currently require entry = 'vendor-main' and an explicit entry_symbol".into());
            }
            if m.capabilities.contains("heap") {
                return Err("external freestanding targets currently support allocation-free Hue code; heap capability cannot supply an allocator".into());
            }
        }
        if m.capabilities.contains("static_slots")
            && (environment != TargetKind::Freestanding || m.reviewed_provider.is_some())
        {
            return Err("static_slots requires a pure external freestanding target without a reviewed native provider".into());
        }
        if m.arch != abi.architecture() { return Err(format!("target arch '{}' is incompatible with {} ABI (requires {})", m.arch, abi.name(), abi.architecture())); }
        if m.capabilities.contains("virtual_data_stack")
            && (abi != CAbi::Win64 || os != SourceOs::Windows)
        {
            return Err("virtual_data_stack is currently verified only for hosted Windows x86_64".into());
        }
        let vendor_entry = match (m.entry.as_str(), m.entry_symbol) {
            ("hue", None) => None,
            ("vendor" | "c-main" | "vendor-main", Some(symbol)) if identifier(&symbol) => Some(symbol),
            _ => return Err("entry must be 'hue' without entry_symbol, or 'vendor' / 'c-main' / 'vendor-main' with a C entry_symbol".into()),
        };
        let base = manifest.parent().ok_or("target file has no parent")?;
        let resolve = |raw: &str| -> Result<String, String> {
            let raw = expand(raw, base)?;
            if raw.trim().is_empty() {
                return Err("target paths cannot be empty".into());
            }
            Ok(base.join(raw).to_string_lossy().into_owned())
        };
        let tool = |raw: &str| -> Result<String, String> {
            let tool = expand(raw, base)?;
            if tool.trim().is_empty() {
                return Err("specify an external compiler and linker driver".into());
            }
            if Path::new(&tool).components().count() > 1 {
                Ok(base.join(tool).to_string_lossy().into_owned())
            } else {
                Ok(tool)
            }
        };
        if m.features.len() > 256 || m.features.iter().any(|name| !hue::target::valid_feature_name(name)) {
            return Err("target features require at most 256 lowercase ASCII identifiers, each at most 64 bytes".into());
        }
        let mut modules = BTreeMap::new();
        for (name, file) in m.modules {
            if !identifier(&name) || name == "std" {
                return Err(format!("invalid target module name '{name}'"));
            }
            modules.insert(name, PathBuf::from(resolve(&file)?));
        }
        let reviewed_provider = if let Some(review)=m.reviewed_provider {
            if environment!=TargetKind::Freestanding || review.contract!="write-buffer-noalloc-v1"
                || !modules.contains_key(&review.module) || !identifier(&review.provider)
                || !identifier(&review.method) || !identifier(&review.symbol)
                || review.blake3.len()!=64 || !review.blake3.bytes().all(|b|b.is_ascii_digit()||matches!(b,b'a'..=b'f'))
            {
                return Err("reviewed_provider requires a freestanding target, registered module, exact identifiers, lowercase BLAKE3 digest and contract = 'write-buffer-noalloc-v1'".into());
            }
            Some(hue::target::ReviewedProvider {
                module:review.module,provider:review.provider,method:review.method,symbol:review.symbol,
                object:PathBuf::from(resolve(&review.object)?),blake3:review.blake3,
            })
        } else { None };
        let mut tools = m.toolchain;
        if environment==TargetKind::Freestanding {
            if tools.startup.is_empty() || tools.link_arguments.is_empty() {
                return Err("external freestanding targets require explicit startup objects and toolchain.link_arguments".into());
            }
            if !tools.sources.is_empty() || !tools.libraries.is_empty() || !tools.library_paths.is_empty() {
                return Err("external freestanding targets currently accept pure Hue plus explicit startup objects; native SDK sources and libraries require a reviewed target boundary".into());
            }
        }
        if let Some(triple) = &tools.header_target {
            let windows = triple
                .split('-')
                .any(|s| matches!(s, "windows" | "win32" | "mingw32"));
            let apple = triple.split('-').any(|s| matches!(s, "apple" | "darwin" | "macos" | "ios"));
            let arch_ok=triple.starts_with(&format!("{}-", abi.architecture()))
                || (abi==CAbi::AppleArm64 && triple.starts_with("arm64-"));
            if !arch_ok || windows != (abi == CAbi::Win64)
                || (apple && abi != CAbi::AppleArm64) || (abi==CAbi::AppleArm64 && !apple) {
                return Err(format!(
                    "header_target '{triple}' is incompatible with the selected {} ABI",
                    abi.name()
                ));
            }
        }
        tools.cc.program = tool(&tools.cc.program)?;
        tools.linker.program = tool(&tools.linker.program)?;
        if !tools.cxx.program.is_empty() {
            tools.cxx.program = tool(&tools.cxx.program)?;
        }
        if let Some(parser) = &mut tools.header_clang {
            *parser = tool(parser)?;
        }
        if let Some(dir) = &mut tools.sysroot {
            *dir = resolve(dir)?;
        }
        for path in tools
            .sources
            .iter_mut()
            .chain(&mut tools.startup)
            .chain(&mut tools.includes)
            .chain(&mut tools.library_paths)
        {
            *path = resolve(path)?;
        }
        for path in &tools.sources {
            match Path::new(path).extension().and_then(|x| x.to_str()) {
                Some("c") => (),
                Some("cpp" | "cxx" | "cc") if !tools.cxx.program.is_empty() => (),
                _ => {
                    return Err(format!(
                        "expected .c or .cpp/.cc/.cxx with a cxx compiler: {path}"
                    ));
                }
            }
        }
        for lib in &tools.libraries {
            if lib.starts_with('-')
                || lib.is_empty()
                || !lib
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
            {
                return Err(format!("expected a library name for -l, got '{lib}'"));
            }
        }
        for flag in tools
            .flags
            .iter_mut()
            .chain(&mut tools.cflags)
            .chain(&mut tools.cxxflags)
            .chain(&mut tools.ldflags)
            .chain(&mut tools.link_arguments)
            .chain(&mut tools.cc.args)
            .chain(&mut tools.cxx.args)
            .chain(&mut tools.linker.args)
        {
            *flag = expand(flag, base)?;
            // No object format records all of these choices. Reject known
            // incompatible overrides even if the final image would link.
            if flag.starts_with("-mabi=")
                || flag.starts_with("-fpack-struct")
                || matches!(
                    flag.as_str(),
                    "-m32"
                        | "-mx32"
                        | "-funsigned-char"
                        | "-fshort-enums"
                        | "-fpcc-struct-return"
                        | "-freg-struct-return"
                        | "-mrtd"
                        | "-mregparm"
                        | "-fleading-underscore"
                )
            {
                return Err(format!("unsupported ABI override '{flag}' in target flags"));
            }
        }
        if !tools.link_arguments.is_empty() {
            let mut seen = BTreeSet::new();
            for arg in &tools.link_arguments {
                if let Some((_,name,_))=link_slot(arg)? {
                    if !seen.insert(name) { return Err(format!("duplicate SDK link placeholder {{{name}}}")); }
                }
            }
            for (name, required) in [("output",true),("objects",true),("startup",!tools.startup.is_empty()),
                ("library_paths",!tools.library_paths.is_empty()),("libraries",!tools.libraries.is_empty())] {
                if required && !seen.contains(name) { return Err(format!("missing SDK link placeholder {{{name}}}")); }
            }
        }
        Ok(Self {
            manifest,
            name: m.name.clone(),
            os,
            frontend: ExternalTarget {
                abi,
                environment,
                name: Some(m.name),
                capabilities: m.capabilities,
                features: m.features,
                modules,
                reviewed_provider,
            },
            vendor_entry,
            generate_main: m.entry == "c-main",
            vendor_main: m.entry == "vendor-main",
            tools,
            package: m.package,
            deploy: m.deploy,
        })
    }

    pub fn parser(&self) -> ExternalParser {
        ExternalParser {
            triple: self.tools.header_target.clone().unwrap_or_default(),
            sysroot: self.tools.sysroot.as_ref().map(PathBuf::from),
            flags: self
                .tools
                .flags
                .iter()
                .chain(&self.tools.cflags)
                .cloned()
                .collect(),
        }
    }

    pub fn has_native_inputs(&self) -> bool {
        !self.tools.sources.is_empty()
            || !self.tools.startup.is_empty()
            || !self.tools.libraries.is_empty()
    }

    pub fn input_inventory(&self) -> Value {
        // Avoid publishing local SDK paths or flag values in review baselines.
        let digest = |file: &Path| {
            fs::read(file)
                .ok()
                .map(|data| blake3::hash(&data).to_hex().to_string())
        };
        json!({
            "manifest_blake3": digest(&self.manifest),
            "adapter_blake3": self.tools.sources.iter().map(|path| digest(Path::new(path))).collect::<Vec<_>>(),
            "startup_blake3": self.tools.startup.iter().map(|path| digest(Path::new(path))).collect::<Vec<_>>(),
            "libraries": self.tools.libraries,
            "reviewed_provider_expected_blake3":self.frontend.reviewed_provider.as_ref().map(|r|&r.blake3),
        })
    }

    pub fn summary(&self) -> Value {
        json!({
            "name": self.name, "arch":self.frontend.abi.architecture(), "abi":self.frontend.abi.name(),
            "data_layout": if self.frontend.abi == CAbi::Win64 { "llp64-le" } else { "lp64-le" },
            "os":self.os.name(), "environment":if self.frontend.environment==TargetKind::Freestanding {"freestanding"} else {"hosted"}, "backend":"c",
            "capabilities":self.frontend.capabilities,
            "features":self.frontend.features,
            "modules":self.frontend.modules.keys().collect::<Vec<_>>(),
            "reviewed_provider": self.frontend.reviewed_provider.as_ref().map(|r|json!({
                "module":r.module,"provider":r.provider,"method":r.method,"symbol":r.symbol,
                "contract":"write-buffer-noalloc-v1","blake3":r.blake3,
                "trust":"conditional native memory, no-allocation and behavior contract, not independently proven"
            })),
            "entry": if self.vendor_main { "vendor-main" } else if self.generate_main { "c-main" } else if self.vendor_entry.is_some() { "vendor" } else { "hue" },
            "entry_symbol":self.vendor_entry,
            "link_mode":if self.tools.link_arguments.is_empty(){"gnu-driver"}else{"sdk-template"},
        })
    }

    pub fn protect(&self, output: &Path) -> Result<(), String> {
        let Ok(output) = fs::canonicalize(output) else {
            return Ok(());
        };
        for path in [&self.manifest]
            .into_iter()
            .chain(self.frontend.modules.values())
            .chain(self.frontend.reviewed_provider.iter().map(|r|&r.object))
            .map(PathBuf::as_path)
            .chain(
                self.tools
                    .sources
                    .iter()
                    .chain(&self.tools.startup)
                    .chain([
                        &self.tools.cc.program,
                        &self.tools.cxx.program,
                        &self.tools.linker.program,
                    ])
                    .chain(&self.tools.header_clang)
                    .map(Path::new),
            )
        {
            if fs::canonicalize(path).is_ok_and(|p| p == output) {
                return Err(format!(
                    "output would overwrite a target input: {}",
                    path.display()
                ));
            }
        }
        Ok(())
    }

    pub fn step_command(
        &self,
        step: &Step,
        artifact: &Path,
    ) -> Result<std::process::Command, String> {
        let base = self.manifest.parent().unwrap();
        let mut program = PathBuf::from(expand(&step.program, base)?);
        if program.components().count() > 1 {
            program = base.join(program);
        }
        let mut cmd = std::process::Command::new(program);
        cmd.current_dir(base);
        for arg in &step.args {
            cmd.arg(expand(arg, base)?.replace("{artifact}", &artifact.to_string_lossy()));
        }
        Ok(cmd)
    }
}
