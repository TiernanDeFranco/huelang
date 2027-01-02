//! Conservative translation from Clang's C AST. All output is declaration-only.
use super::CAbi;
use crate::{
    syntax::{TokenKind, lex},
    target::FirmwareTarget,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fmt::Write,
    io::{self, Read, Write as IoWrite},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

#[derive(Debug, Serialize)]
pub struct Generated {
    pub source: String,
    pub diagnostics: Vec<Unsupported>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub declarations: Vec<Binding>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Binding {
    pub name: String,
    pub source: String,
    pub path: String,
    pub line: usize,
    pub column: u64,
    pub kind: BindingKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingKind {
    Record,
    OpaqueRecord { tag: String, is_union: bool },
    Function,
    TypeAlias,
    Constant { value: i128, ty: String },
}

#[derive(Debug, Serialize)]
pub struct Unsupported {
    pub code: &'static str,
    pub name: String,
    pub path: String,
    pub line: usize,
    pub column: u64,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeaderOptions {
    /// Explicit reviewed clauses for generated prototypes, keyed by C symbol.
    pub contracts: std::collections::BTreeMap<String, String>,
    pub include_dirs: Vec<PathBuf>,
    pub defines: Vec<OsString>,
    pub release: bool,
    pub clang: Option<PathBuf>,
    /// Settings for a vendor-selected C parser.  A custom parser is always
    /// explicit so a host Clang or the bundled Windows tools cannot silently
    /// parse a header with a different target ABI.
    pub external: Option<ExternalParser>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MacroDefinition {
    name: String,
    line: usize,
    value: Option<(i128, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExternalParser {
    /// Clang target triple supplied by the vendor toolchain definition.
    pub triple: String,
    /// Optional SDK/sysroot root.  This path remains a local build setting.
    pub sysroot: Option<PathBuf>,
    /// Additional vendor compiler flags.  Language and target selection flags
    /// are rejected below because Hue owns those parts of the ABI contract.
    pub flags: Vec<String>,
}

impl ExternalParser {
    fn validate(&self) -> Result<(), String> {
        if self.triple.trim().is_empty() {
            return Err("external C header parser requires a non-empty target triple".into());
        }
        for flag in &self.flags {
            let normalized = flag.to_ascii_lowercase();
            if normalized == "-x"
                || normalized.starts_with("-x=")
                || normalized == "--target"
                || normalized.starts_with("--target=")
                || normalized == "-target"
                || normalized.starts_with("-target=")
                || normalized == "--sysroot"
                || normalized.starts_with("--sysroot=")
                || normalized == "-std"
                || normalized.starts_with("-std=")
                || normalized == "--std"
                || normalized.starts_with("--std=")
            {
                return Err(format!(
                    "external C header parser flag '{flag}' cannot override Hue's C language or target ABI"
                ));
            }
        }
        Ok(())
    }
}

pub fn clang_ast(clang: &Path, header: &Path, abi: CAbi) -> Result<Vec<u8>, String> {
    let target = match abi {
        CAbi::Sysv64 => "x86_64-unknown-linux-gnu",
        CAbi::Aapcs64 => "aarch64-unknown-linux-gnu",
        CAbi::AppleArm64 => "arm64-apple-darwin",
        CAbi::Win64 => "x86_64-pc-windows-msvc",
    };
    read_ast(
        Command::new(clang),
        header,
        target,
        &HeaderOptions::default(),
        false,
    )
}

#[cfg(windows)]
pub fn bundled_ast(header: &Path, abi: CAbi) -> Result<Vec<u8>, String> {
    let (cmd, target) = bundled_parser(abi, None)?;
    read_ast(cmd, header, target, &HeaderOptions::default(), false)
}

#[cfg(windows)]
fn bundled_parser(
    abi: CAbi,
    firmware: Option<FirmwareTarget>,
) -> Result<(Command, &'static str), String> {
    use crate::installation::{WINDOWS_C_TARGET, bundled_native_tools, configure_native_tool};

    let tools = bundled_native_tools()?;
    let clang = tools.join("clang.exe");
    if !clang.is_file() {
        return Err(
            "Hue's bundled native tools are incomplete. Extract the complete Hue Windows package."
                .into(),
        );
    }
    let mut command = Command::new(clang);
    configure_native_tool(&mut command, &tools);
    let target = match (firmware, abi) {
        (Some(firmware), _) => firmware.clang_triple(),
        (None, CAbi::Win64) => {
            let root = tools.parent().expect("tool bin directory has a parent");
            for (name, path) in [
                ("--sysroot=", root),
                ("--config-user-dir=", tools.as_path()),
                ("--config-system-dir=", tools.as_path()),
            ] {
                let mut arg = OsString::from(name);
                arg.push(c_path(path));
                command.arg(arg);
            }
            WINDOWS_C_TARGET
        }
        (None, CAbi::Sysv64) => "x86_64-unknown-linux-gnu",
        (None, CAbi::Aapcs64) => "aarch64-unknown-linux-gnu",
        (None, CAbi::AppleArm64) => "arm64-apple-darwin",
    };
    Ok((command, target))
}

pub fn imported_ast(header: &Path, abi: CAbi, options: &HeaderOptions) -> Result<Vec<u8>, String> {
    imported_ast_for_target(header, abi, options, None)
}

pub(crate) fn imported_ast_for_target(
    header: &Path,
    abi: CAbi,
    options: &HeaderOptions,
    firmware: Option<FirmwareTarget>,
) -> Result<Vec<u8>, String> {
    let (cmd, target) = parser_command(options, abi, firmware)?;
    read_ast(cmd, header, target, options, firmware.is_some())
}

fn parser_command(
    options: &HeaderOptions,
    abi: CAbi,
    firmware: Option<FirmwareTarget>,
) -> Result<(Command, &str), String> {
    if let Some(external) = &options.external {
        external.validate()?;
        let clang = options
            .clang
            .as_deref()
            .ok_or("external header imports require [toolchain].header_clang and header_target")?;
        let mut command = Command::new(clang);
        #[cfg(windows)]
        crate::installation::configure_if_bundled_native_tool(&mut command);
        return Ok((command, &external.triple));
    }
    #[cfg(windows)]
    if crate::installation::portable_root()?.is_some()
        || firmware.is_some()
            && options.clang.is_none()
            && crate::installation::bundled_native_tools().is_ok()
    {
        return bundled_parser(abi, firmware);
    }
    let clang = options.clang.as_deref().unwrap_or(Path::new("clang"));
    let target = match (firmware, abi) {
        (Some(firmware), _) => firmware.clang_triple(),
        (None, CAbi::Sysv64) => "x86_64-unknown-linux-gnu",
        (None, CAbi::Aapcs64) => "aarch64-unknown-linux-gnu",
        (None, CAbi::AppleArm64) => "arm64-apple-darwin",
        (None, CAbi::Win64) => "x86_64-w64-windows-gnu",
    };
    Ok((Command::new(clang), target))
}

fn read_ast(
    mut command: Command,
    header: &Path,
    target: &str,
    options: &HeaderOptions,
    freestanding: bool,
) -> Result<Vec<u8>, String> {
    let header = header.canonicalize().map_err(|error| error.to_string())?;
    configure_parser_command(&mut command, target, options, freestanding);
    command
        .args(["-fsyntax-only", "-Xclang", "-ast-dump=json", "--"])
        .arg(c_path(&header));
    capture_ast(&mut command, None)
}

fn configure_parser_command(
    command: &mut Command,
    target: &str,
    options: &HeaderOptions,
    freestanding: bool,
) {
    if let Some(external) = &options.external {
        if let Some(sysroot) = &external.sysroot {
            command.arg(format!("--sysroot={}", c_path(sysroot).display()));
        }
        for flag in &external.flags {
            command.arg(flag);
        }
    }
    for directory in &options.include_dirs {
        command.arg("-I").arg(c_path(directory));
    }
    for definition in &options.defines {
        let mut arg = OsString::from("-D");
        arg.push(definition);
        command.arg(arg);
    }
    if options.release {
        command.args(["-O2", "-fno-inline"]);
    } else {
        command.arg("-O0");
    }
    if freestanding {
        command.args(["-ffreestanding", "-mno-red-zone"]);
    }
    command.args([
        "-x",
        "c",
        "-std=c11",
        "-target",
        target,
        "-fsigned-char",
        "-fno-color-diagnostics",
    ]);
}

fn capture_ast(command: &mut Command, input: Option<&[u8]>) -> Result<Vec<u8>, String> {
    const AST_LIMIT: u64 = 32 * 1024 * 1024;
    const DIAGNOSTIC_LIMIT: u64 = 128 * 1024;
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not launch the C header parser: {error}"))?;
    let stdout = child.stdout.take().expect("configured Clang stdout pipe");
    let mut stderr = child.stderr.take().expect("configured Clang stderr pipe");
    let stdin = child.stdin.take();
    thread::scope(|scope| {
        // Clang can fill its diagnostic pipe while reading a long probe.
        let writer = scope.spawn(move || {
            if let (Some(mut pipe), Some(bytes)) = (stdin, input) {
                pipe.write_all(bytes)?;
            }
            Ok::<_, io::Error>(())
        });
        let read_diagnostics = scope.spawn(move || -> io::Result<Vec<u8>> {
            let mut bytes = Vec::new();
            stderr
                .by_ref()
                .take(DIAGNOSTIC_LIMIT)
                .read_to_end(&mut bytes)?;
            io::copy(&mut stderr, &mut io::sink())?;
            Ok(bytes)
        });
        let mut bytes = Vec::new();
        let read = stdout.take(AST_LIMIT + 1).read_to_end(&mut bytes);
        let oversized = bytes.len() as u64 > AST_LIMIT;
        if oversized || read.is_err() {
            let _ = child.kill();
        }
        let status = child
            .wait()
            .map_err(|error| format!("could not wait for the C header parser: {error}"))?;
        if oversized {
            return Err("C header AST exceeds 32 MiB; import a smaller declaration header or use the full header in a trusted C block".into());
        }
        read.map_err(|error| format!("could not read the C header AST: {error}"))?;
        if status.success() {
            writer
                .join()
                .expect("Clang input writer")
                .map_err(|e| format!("could not write C probe: {e}"))?;
            Ok(bytes)
        } else {
            let diagnostics = read_diagnostics
                .join()
                .expect("Clang diagnostic reader")
                .map_err(|error| error.to_string())?;
            Err(format!(
                "Could not parse the C header\n{}",
                String::from_utf8_lossy(&diagnostics)
            ))
        }
    })
}

fn c_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(path) = path.to_str() {
        if let Some(path) = path.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{path}"));
        }
        if let Some(path) = path.strip_prefix(r"\\?\") {
            return PathBuf::from(path);
        }
    }
    path.to_owned()
}

fn preprocess_macros(
    header: &Path,
    abi: CAbi,
    options: &HeaderOptions,
) -> Result<Vec<MacroDefinition>, String> {
    let canonical_path = header.canonicalize().map_err(|error| error.to_string())?;
    let (mut command, target) = parser_command(options, abi, None)?;
    configure_parser_command(&mut command, target, options, false);
    command
        .args(["-E", "-dD", "--"])
        .arg(c_path(&canonical_path));
    let bytes = capture_ast(&mut command, None)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|e| format!("C preprocessor output was not UTF-8: {e}"))?;
    // Clang has already joined continuations, selected conditional branches,
    // and removed comments. Honor line markers, redefinitions and #undefs.
    let mut local = false;
    let mut source_line = 1usize;
    let mut active = BTreeMap::new();
    let canonical = c_path(&canonical_path);
    for line in text.lines() {
        if let Some(marker) = line.strip_prefix("# ")
            && let Some((number, tail)) = marker.split_once(" \"")
            && let Ok(number) = number.parse()
            && let Some((file, _)) = tail.split_once('"')
        {
            source_line = number;
            let file = file.replace("\\\\", "\\");
            local = Path::new(&file) == canonical;
            continue;
        }
        if let Some(name) = line.strip_prefix("#undef ") {
            active.remove(name.trim());
        } else if let Some((name, replacement)) = parse_object_macro(line) {
            active.remove(&name);
            if local && checked_name(&name).is_ok() && integral_macro_text(&replacement) {
                active.insert(name, source_line);
            }
        }
        source_line += 1;
    }
    let mut result: Vec<_> = active
        .into_iter()
        .map(|(name, line)| MacroDefinition {
            name,
            line,
            value: None,
        })
        .collect();
    if !result.is_empty() {
        probe_macro_values(&canonical_path, abi, options, &mut result)?;
    }
    Ok(result)
}

fn parse_object_macro(line: &str) -> Option<(String, String)> {
    let rest = line.strip_prefix("#define")?;
    let rest = rest.strip_prefix(' ').or_else(|| rest.strip_prefix('\t'))?;
    let mut end = 0;
    for (index, byte) in rest.bytes().enumerate() {
        if !(byte == b'_' || byte.is_ascii_alphanumeric()) {
            end = index;
            break;
        }
    }
    if end == 0 {
        end = rest.len();
    }
    let name = &rest[..end];
    if name.is_empty() || rest.as_bytes().get(end) == Some(&b'(') {
        return None;
    }
    Some((name.to_owned(), rest[end..].trim().to_owned()))
}

fn integral_macro_text(text: &str) -> bool {
    // Only integer tokens and operators. Never evaluate arbitrary replacement
    // code, identifiers (including time-dependent builtins), or C function calls.
    text.bytes().any(|c| c.is_ascii_digit())
        && text
            .bytes()
            .all(|c| c.is_ascii_hexdigit() || b"xXuUlL \t()+-*/%~&|^!<>=?:".contains(&c))
        && !text.contains("++")
        && !text.contains("--")
}

fn probe_macro_values(
    header: &Path,
    abi: CAbi,
    options: &HeaderOptions,
    macros: &mut [MacroDefinition],
) -> Result<(), String> {
    let (mut command, target) = parser_command(options, abi, None)?;
    configure_parser_command(&mut command, target, options, false);
    command
        .args([
            "-fsyntax-only",
            "-Xclang",
            "-ast-dump=json",
            "-Wno-pragma-once-outside-header",
            "-Wno-fixed-enum-extension",
            "-Werror=integer-overflow",
            "-include",
        ])
        .arg(c_path(header))
        .args(["--", "-"]);
    let mut source = String::new();
    for (index, definition) in macros.iter().enumerate() {
        // Clang's fixed-underlying-type extension forces evaluation using
        // the expression's precise type, including C promotions and wrapping.
        writeln!(
            source,
            "enum : __typeof__(({0})) {{ __hue_macro_{index} = ({0}) }};",
            definition.name
        )
        .unwrap();
    }
    let bytes = capture_ast(&mut command, Some(source.as_bytes())).map_err(|e| {
        format!("cannot evaluate C integer macros; use a smaller wrapper header: {e}")
    })?;
    let ast: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("invalid C macro constant AST: {e}"))?;
    for decl in children(&ast).filter(|n| n["kind"] == "EnumDecl") {
        let Some(node) = children(decl).next() else {
            continue;
        };
        if let Some(index) = node["name"]
            .as_str()
            .and_then(|s| s.strip_prefix("__hue_macro_"))
            .and_then(|s| s.parse::<usize>().ok())
            && let Some(definition) = macros.get_mut(index)
            && let Some(value) = constant_integer(node)
            && let Ok(ty) = qualified_type(node)
        {
            definition.value = Some((value, ty.to_owned()));
        }
    }
    Ok(())
}

fn collect_macros(
    macros: &[MacroDefinition],
    types: &Types<'_>,
    provenance: &Provenance<'_>,
    generated: &mut Generated,
    names: &mut BTreeMap<String, usize>,
) {
    for definition in macros {
        let Some((value, c_type)) = definition.value.as_ref() else {
            continue;
        };
        let Ok(value) = types.integer(*value, c_type) else {
            continue;
        };
        let Ok(ty) = types.map(c_type, false, 0) else {
            continue;
        };
        insert(
            generated,
            names,
            Binding {
                name: definition.name.clone(),
                source: value.to_string(),
                path: provenance.path.into(),
                line: definition.line,
                column: 1,
                kind: BindingKind::Constant { value, ty },
            },
            true,
        );
    }
}

pub fn generate(input: &[u8], header: &Path, text: &str, abi: CAbi) -> Result<Generated, String> {
    collect(input, header, text, abi, true, &[])
}

pub fn generate_import(
    input: &[u8],
    header: &Path,
    text: &str,
    abi: CAbi,
) -> Result<Generated, String> {
    collect(input, header, text, abi, false, &[])
}

/// Generate bindings and import integral object-like macros from the selected
/// C parser. Macro extraction is intentionally opt-in through this API so the
/// existing AST-only bindgen path stays deterministic for saved AST files.
pub fn generate_import_with_options(
    input: &[u8],
    header: &Path,
    text: &str,
    abi: CAbi,
    options: &HeaderOptions,
) -> Result<Generated, String> {
    if !text.lines().any(|line| {
        line.trim_start()
            .strip_prefix('#')
            .is_some_and(|s| s.trim_start().starts_with("define"))
    }) {
        return generate_import(input, header, text, abi);
    }
    let macros = preprocess_macros(header, abi, options)?;
    collect(input, header, text, abi, false, &macros)
}

fn collect(
    input: &[u8],
    header: &Path,
    text: &str,
    abi: CAbi,
    std_names: bool,
    macros: &[MacroDefinition],
) -> Result<Generated, String> {
    let ast: Value =
        serde_json::from_slice(input).map_err(|error| format!("invalid Clang AST: {error}"))?;
    if ast["kind"] != "TranslationUnitDecl" {
        return Err("expected a Clang C translation unit".into());
    }
    let path = header.display().to_string();
    let provenance = Provenance { path: &path, text };
    let mut generated = Generated {
        source: format!("#[c_abi({})]\n\n", abi.name()),
        diagnostics: Vec::new(),
        declarations: Vec::new(),
    };
    let declarations: Vec<_> = children(&ast).filter(|decl| in_header(decl)).collect();
    let aliases = children(&ast)
        .filter(|decl| decl["kind"] == "TypedefDecl")
        .filter_map(|decl| Some((decl["name"].as_str()?, qualified_type(decl).ok()?)))
        .collect();
    let complete: BTreeSet<_> = declarations
        .iter()
        .filter(|decl| complete_struct(decl))
        .filter_map(|decl| decl["name"].as_str())
        .collect();
    let records = complete
        .iter()
        .copied()
        .filter(|name| checked_type_name(name).is_ok())
        .collect();
    let opaque = declarations
        .iter()
        .filter(|decl| named_record(decl) && !complete_struct(decl))
        .filter_map(|decl| decl["name"].as_str())
        .filter(|name| !complete.contains(name) && checked_type_name(name).is_ok())
        .collect();
    let enums = declarations
        .iter()
        .filter(|decl| decl["kind"] == "EnumDecl")
        .filter_map(|decl| {
            Some((
                decl["name"].as_str()?,
                decl["fixedUnderlyingType"]["qualType"].as_str()?,
            ))
        })
        .collect();
    let mut types = Types {
        abi,
        std_names,
        aliases,
        records,
        opaque,
        opaque_complete: BTreeSet::new(),
        complete,
        uses_opaque: Cell::new(false),
        enums,
    };
    // Repeatedly remove layouts that cannot be expressed. A declaration using
    // a skipped record then gets a foreign diagnostic instead of broken Hue.
    loop {
        let skipped: Vec<_> = declarations
            .iter()
            .filter(|decl| complete_struct(decl))
            .filter_map(|decl| {
                let name = decl["name"].as_str()?;
                (types.records.contains(name) && record(decl, &types).is_err()).then_some(name)
            })
            .collect();
        if skipped.is_empty() {
            break;
        }
        for name in skipped {
            types.records.remove(name);
        }
    }
    // The standalone output cannot materialize an opaque tag. Propagate this
    // dependency across complete record layouts before emitting any source.
    if std_names && !types.opaque.is_empty() {
        loop {
            let dependent: Vec<_> = declarations
                .iter()
                .filter(|decl| complete_struct(decl))
                .filter_map(|decl| {
                    let name = decl["name"].as_str()?;
                    if !types.records.contains(name) || types.opaque_complete.contains(name) {
                        return None;
                    }
                    types.uses_opaque.set(false);
                    (record(decl, &types).is_ok() && types.uses_opaque.get()).then_some(name)
                })
                .collect();
            if dependent.is_empty() {
                break;
            }
            types.opaque_complete.extend(dependent);
        }
    }

    let mut names = BTreeMap::<String, usize>::new();
    for declaration in declarations {
        if declaration["kind"] == "EnumDecl" {
            collect_enum(declaration, &types, &provenance, &mut generated, &mut names);
            continue;
        }
        let name = declaration["name"].as_str().unwrap_or("<anonymous>");
        types.uses_opaque.set(false);
        match render(declaration, &types) {
            Ok(Some((kind, code))) => {
                insert(
                    &mut generated,
                    &mut names,
                    provenance.binding(declaration, name, kind, code),
                    !std_names || !types.uses_opaque.get(),
                );
            }
            Ok(None) => {}
            Err(error) => generated
                .diagnostics
                .push(provenance.error(declaration, name, error)),
        }
    }
    if std_names && !types.opaque.is_empty() {
        let header = header.display().to_string().replace(['\r', '\n'], " ");
        writeln!(
            generated.source,
            "// Import {header} with use C to expose opaque records and their prototypes."
        )
        .unwrap();
    }
    collect_macros(macros, &types, &provenance, &mut generated, &mut names);
    Ok(generated)
}

struct Provenance<'a> {
    path: &'a str,
    text: &'a str,
}

impl Provenance<'_> {
    fn position(&self, value: &Value) -> (usize, u64) {
        let actual = value["loc"].get("expansionLoc").unwrap_or(&value["loc"]);
        let line = actual["line"]
            .as_u64()
            .map(|line| line as usize)
            .or_else(|| {
                let offset = usize::try_from(actual["offset"].as_u64()?).ok()?;
                Some(
                    self.text
                        .as_bytes()
                        .get(..offset)?
                        .iter()
                        .filter(|&&byte| byte == b'\n')
                        .count()
                        + 1,
                )
            })
            .unwrap_or(1);
        (line, actual["col"].as_u64().unwrap_or(1))
    }

    fn binding(&self, node: &Value, name: &str, kind: BindingKind, source: String) -> Binding {
        let (line, column) = self.position(node);
        Binding {
            name: name.into(),
            source,
            path: self.path.into(),
            line,
            column,
            kind,
        }
    }

    fn error(&self, node: &Value, name: &str, error: String) -> Unsupported {
        let (line, column) = self.position(node);
        Unsupported {
            code: "HUE-B001",
            name: name.into(),
            path: self.path.into(),
            line,
            column,
            message: format!("{name}: {error}"),
        }
    }
}

fn insert(
    generated: &mut Generated,
    names: &mut BTreeMap<String, usize>,
    binding: Binding,
    include_source: bool,
) {
    if let Some(&existing) = names.get(&binding.name) {
        let existing = &generated.declarations[existing];
        if existing.kind != binding.kind || existing.source != binding.source {
            generated.diagnostics.push(Unsupported {
                code: "HUE-B001",
                name: binding.name.clone(),
                path: binding.path,
                line: binding.line,
                column: binding.column,
                message: format!(
                    "{}: conflicting declaration in the Hue namespace",
                    binding.name
                ),
            });
        }
        return;
    }
    if include_source && matches!(binding.kind, BindingKind::Record | BindingKind::Function) {
        let path = binding.path.replace(['\r', '\n'], " ");
        writeln!(
            generated.source,
            "// C source {path}:{}:{}\n{}",
            binding.line, binding.column, binding.source,
        )
        .unwrap();
    }
    names.insert(binding.name.clone(), generated.declarations.len());
    generated.declarations.push(binding);
}

fn in_header(value: &Value) -> bool {
    let location = &value["loc"];
    let actual = location.get("expansionLoc").unwrap_or(location);
    value["isImplicit"] != true
        && actual.get("offset").is_some()
        && actual.get("includedFrom").is_none()
}

fn children(value: &Value) -> impl Iterator<Item = &Value> {
    value["inner"].as_array().into_iter().flatten()
}

fn checked_name(name: &str) -> Result<&str, String> {
    let (tokens, errors) = lex(0, name);
    if errors.is_empty()
        && tokens.len() == 2
        && tokens[0].kind == TokenKind::Ident
        && tokens[0].span.start == 0
        && tokens[0].span.end == name.len()
    {
        Ok(name)
    } else {
        Err(format!("name '{name}' is not a Hue identifier"))
    }
}

fn checked_type_name(name: &str) -> Result<&str, String> {
    let builtin = crate::traits::canonical_name(checked_name(name)?);
    if matches!(builtin, "bool" | "char" | "str" | "f32" | "f64")
        || matches!(
            builtin.as_bytes().split_first(),
            Some((b'i' | b'u', b"8" | b"16" | b"32" | b"64"))
        )
    {
        return Err(format!(
            "C type name '{name}' conflicts with a Hue primitive"
        ));
    }
    Ok(name)
}

fn complete_struct(decl: &Value) -> bool {
    named_struct(decl) && decl["completeDefinition"] == true
}

fn named_struct(decl: &Value) -> bool {
    decl["kind"] == "RecordDecl" && decl["tagUsed"] == "struct" && decl["name"].is_string()
}

fn named_union(decl: &Value) -> bool {
    decl["kind"] == "RecordDecl" && decl["tagUsed"] == "union" && decl["name"].is_string()
}

fn named_record(decl: &Value) -> bool {
    named_struct(decl) || named_union(decl)
}

fn function_parts(signature: &str) -> Result<(&str, &str), String> {
    let malformed = || "unsupported C function declarator".to_owned();
    let (result, parameters) = signature
        .strip_suffix(')')
        .and_then(|signature| signature.split_once('('))
        .ok_or_else(malformed)?;
    let mut depth = 0usize;
    for byte in parameters.bytes() {
        match byte {
            b'(' => depth += 1,
            b')' => depth = depth.checked_sub(1).ok_or_else(malformed)?,
            _ => {}
        }
    }
    if depth != 0 {
        return Err(malformed());
    }
    Ok((result.trim(), parameters.trim()))
}

fn record(decl: &Value, types: &Types<'_>) -> Result<String, String> {
    let name = checked_type_name(decl["name"].as_str().unwrap_or(""))?;
    let mut code = format!("#[abi(C)]\npub struct {name} {{\n");
    let mut fields = 0;
    for member in children(decl) {
        if member["kind"] != "FieldDecl" || member["isBitfield"] == true {
            return Err(
                "struct attributes, bit fields and nested declarations require manual binding"
                    .into(),
            );
        }
        let field = checked_name(member["name"].as_str().unwrap_or(""))?;
        let c_type = types.unalias(qualified_type(member)?);
        if c_type.starts_with("const ") && !c_type.contains('*') {
            return Err("read-only C struct field needs a manual binding".into());
        }
        let ty = types.map(c_type, true, 0)?;
        if ty
            .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
            .any(|token| token == name)
        {
            return Err("recursive C struct layout requires manual binding".into());
        }
        writeln!(code, "    pub {field}: {ty},").unwrap();
        fields += 1;
    }
    if fields == 0 {
        return Err("empty C struct".into());
    }
    code.push_str("}\n");
    Ok(code)
}

fn render(decl: &Value, types: &Types<'_>) -> Result<Option<(BindingKind, String)>, String> {
    let name = decl["name"].as_str().unwrap_or("");
    let (kind, code) = match decl["kind"].as_str().unwrap_or("") {
        "RecordDecl" if complete_struct(decl) => (BindingKind::Record, record(decl, types)?),
        "RecordDecl" if named_struct(decl) => {
            if types.complete.contains(name) {
                // Register the actual definition, when supported, at its source location.
                return Ok(None);
            }
            let tag = checked_type_name(name)?.to_owned();
            (
                BindingKind::OpaqueRecord {
                    tag,
                    is_union: false,
                },
                format!("struct {name}"),
            )
        }
        "RecordDecl" if named_union(decl) => {
            let tag = checked_type_name(name)?.to_owned();
            (
                BindingKind::OpaqueRecord {
                    tag,
                    is_union: true,
                },
                format!("union {name}"),
            )
        }
        "FunctionDecl" => {
            let name = checked_name(name)?;
            let signature = qualified_type(decl)?;
            if decl["storageClass"] == "static" || decl["inline"] == true {
                return Err("internal or inline C function has no guaranteed link symbol; call it from a trusted C block".into());
            }
            // Mach-O C symbols carry the ABI's leading underscore in Clang's
            // AST; explicit assembly aliases and nondefault conventions are
            // still outside the guaranteed native interface.
            let expected_symbol = if types.abi == CAbi::AppleArm64 {
                format!("_{name}")
            } else {
                name.to_owned()
            };
            if signature.contains("__attribute__")
                || children(decl).any(|child| child["kind"] == "AsmLabelAttr")
                || decl["mangledName"]
                    .as_str()
                    .is_some_and(|symbol| symbol != expected_symbol)
            {
                return Err(
                    "nondefault C calling convention or link name requires a C wrapper".into(),
                );
            }
            let (result, arguments) = function_parts(signature)?;
            if decl["variadic"] == true || arguments.is_empty() || arguments.ends_with("...") {
                return Err("variadic or unprototyped C function".into());
            }
            let result = types.map(result, false, 0)?;
            let mut parameters = Vec::new();
            for (index, param) in children(decl).enumerate() {
                if param["kind"] != "ParmVarDecl" {
                    return Err("C function body or attributes require a wrapper or manually reviewed declaration".into());
                }
                let fallback = format!("arg{index}");
                let name = if types.std_names {
                    checked_name(param["name"].as_str().unwrap_or(&fallback)).unwrap_or(&fallback)
                } else {
                    // C parameter names do not participate in ABI identity.
                    &fallback
                };
                let ty = qualified_type(param)?;
                let ty = match types.callback(ty, false)? {
                    Some(callback) => callback,
                    None => types.map(ty, false, 0)?,
                };
                parameters.push(format!("{name}: {ty}"));
            }
            let result = if result == "()" {
                String::new()
            } else {
                format!(" -> {result}")
            };
            (
                BindingKind::Function,
                format!("pub ffi @fn {name}({}){result};\n", parameters.join(", ")),
            )
        }
        "TypedefDecl" => {
            let name = checked_type_name(name)?;
            let ty = qualified_type(decl)?;
            let ty = match types.callback(ty, true)? {
                Some(callback) => callback,
                None => types.map_type(ty, true, 0, true)?,
            };
            if ty == name {
                // Common `typedef struct Foo Foo` declarations share one Hue name.
                return Ok(None);
            }
            (BindingKind::TypeAlias, ty)
        }
        "VarDecl" => {
            checked_name(name)?;
            let ty = qualified_type(decl)?;
            if decl["storageClass"] != "static" || !ty.starts_with("const ") || decl["init"] != "c"
            {
                return Err("C variables require an explicit foreign accessor".into());
            }
            let value = children(decl)
                .next()
                .and_then(|value| literal_integer(value, types))
                .ok_or("only literal static const C integers are imported")?;
            let ty = ty.trim_start_matches("const ");
            let value = types.integer(value, ty)?;
            let ty = types.map(ty, false, 0)?;
            (BindingKind::Constant { value, ty }, value.to_string())
        }
        kind => return Err(format!("unsupported C declaration {kind}")),
    };
    Ok(Some((kind, code)))
}

fn collect_enum(
    decl: &Value,
    types: &Types<'_>,
    provenance: &Provenance<'_>,
    generated: &mut Generated,
    names: &mut BTreeMap<String, usize>,
) {
    if let Some(name) = decl["name"].as_str() {
        let alias = checked_type_name(name).and_then(|_| {
            let ty = types
                .enums
                .get(name)
                .ok_or("C enum has no explicitly resolved underlying ABI type")?;
            types.map(ty, false, 0)
        });
        match alias {
            Ok(ty) => insert(
                generated,
                names,
                provenance.binding(decl, name, BindingKind::TypeAlias, ty),
                true,
            ),
            Err(error) => generated
                .diagnostics
                .push(provenance.error(decl, name, error)),
        }
    }
    let mut next = Some(0i128);
    for variant in children(decl).filter(|entry| entry["kind"] == "EnumConstantDecl") {
        let name = variant["name"].as_str().unwrap_or("<anonymous>");
        let ordinal = if let Some(value) = children(variant).next() {
            constant_integer(value)
        } else {
            next
        };
        next = ordinal.and_then(|value| value.checked_add(1));
        let value_and_type = checked_name(name).and_then(|_| {
            let ordinal = ordinal.ok_or("missing evaluated C enumerator value")?;
            let ty = qualified_type(variant)?;
            Ok((types.integer(ordinal, ty)?, types.map(ty, false, 0)?))
        });
        match value_and_type {
            Ok((value, ty)) => insert(
                generated,
                names,
                provenance.binding(
                    variant,
                    name,
                    BindingKind::Constant { value, ty },
                    value.to_string(),
                ),
                true,
            ),
            Err(error) => generated
                .diagnostics
                .push(provenance.error(variant, name, error)),
        }
    }
}

fn pooled_integer(value: &Value) -> Option<i128> {
    value["value"].as_str()?.parse().ok()
}

fn literal_integer(value: &Value, types: &Types<'_>) -> Option<i128> {
    let integer = match value["kind"].as_str()? {
        "IntegerLiteral" => pooled_integer(value),
        "ConstantExpr" => {
            pooled_integer(value).or_else(|| literal_integer(children(value).next()?, types))
        }
        "ImplicitCastExpr" | "ParenExpr" => literal_integer(children(value).next()?, types),
        "UnaryOperator" if value["opcode"] == "-" => {
            literal_integer(children(value).next()?, types)?.checked_neg()
        }
        _ => None,
    }?;
    types.integer(integer, qualified_type(value).ok()?).ok()
}

fn constant_integer(value: &Value) -> Option<i128> {
    if value["kind"] == "ConstantExpr" {
        pooled_integer(value)
    } else {
        constant_integer(children(value).next()?)
    }
}

fn qualified_type(value: &Value) -> Result<&str, String> {
    value["type"]["desugaredQualType"]
        .as_str()
        .or_else(|| value["type"]["qualType"].as_str())
        .ok_or_else(|| "missing C type".into())
}

struct Types<'a> {
    abi: CAbi,
    std_names: bool,
    aliases: BTreeMap<&'a str, &'a str>,
    records: BTreeSet<&'a str>,
    opaque: BTreeSet<&'a str>,
    opaque_complete: BTreeSet<&'a str>,
    complete: BTreeSet<&'a str>,
    uses_opaque: Cell<bool>,
    enums: BTreeMap<&'a str, &'a str>,
}

impl Types<'_> {
    fn callback(&self, ty: &str, typedef: bool) -> Result<Option<String>, String> {
        let ty = self.unalias(ty.trim());
        let calling_convention = "nondefault C callback calling convention needs a C wrapper";
        if ty.contains("__attribute__") {
            return Err(calling_convention.into());
        }
        let (result, arguments) = if let Some((result, declarator)) = ty.split_once("(*") {
            let (qualification, arguments) = declarator
                .split_once(")(")
                .ok_or("unsupported C callback declarator")?;
            if !matches!(qualification, "" | "const") {
                return Err("unsupported qualification or declarator on C callback".into());
            }
            let arguments = arguments.strip_suffix(')').ok_or("malformed C callback")?;
            (result.trim(), arguments.trim())
        } else {
            // Clang can spell a pointer to a function typedef as `Callback *`.
            let signature = match ty.strip_suffix('*') {
                Some(pointee) => self.unalias(pointee.trim()),
                None if typedef => ty,
                None => return Ok(None),
            };
            if !signature.contains('(') {
                return Ok(None);
            }
            if signature.contains("__attribute__") {
                return Err(calling_convention.into());
            }
            function_parts(signature)?
        };
        if arguments.is_empty() || arguments.split(',').any(|arg| arg.trim() == "...") {
            return Err("variadic or unprototyped C callback needs a C wrapper".into());
        }
        let params = if self.unalias(arguments) == "void" {
            Vec::new()
        } else {
            arguments
                .split(',')
                .map(|arg| self.callback_scalar(arg, false))
                .collect::<Result<Vec<_>, _>>()?
        };
        let result = self.callback_scalar(result, true)?;
        let suffix = if result == "()" {
            String::new()
        } else {
            format!(" -> {result}")
        };
        Ok(Some(format!("fn({}){suffix}", params.join(", "))))
    }

    fn callback_scalar(&self, ty: &str, result: bool) -> Result<String, String> {
        let ty = self.unalias(ty.trim());
        if !result && let Some(target) = ty.strip_suffix('*') {
            let target = self.unalias(target.trim());
            let unqualified = target.strip_prefix("const ").unwrap_or(target);
            if unqualified != "void" && !unqualified.starts_with("struct ") {
                self.callback_scalar(unqualified, true)?;
            }
            return self.map(ty, false, 0);
        }
        let ty = self.unalias(ty.strip_prefix("const ").unwrap_or(ty));
        // Callback prototypes must agree with the C types of the generated
        // trampoline. Equal size does not make `int` and `long` compatible.
        let compatible = match ty {
            "void" => result,
            "signed char" | "unsigned char" | "short" | "unsigned short" | "int"
            | "unsigned int" | "float" | "double" => true,
            "long" | "unsigned long" => self.abi != CAbi::Win64,
            "long long" | "unsigned long long" => self.abi == CAbi::Win64,
            _ => false,
        };
        if !compatible {
            return Err(format!(
                "C callbacks require a supported scalar ABI type, found '{ty}'"
            ));
        }
        self.map(ty, false, 0)
    }

    fn map(&self, ty: &str, array: bool, depth: usize) -> Result<String, String> {
        self.map_type(ty, array, depth, false)
    }

    fn map_type(
        &self,
        ty: &str,
        array: bool,
        depth: usize,
        allow_opaque: bool,
    ) -> Result<String, String> {
        if depth >= 64 {
            return Err("C type nesting exceeds the binding limit".into());
        }
        let ty = self.unalias(ty.trim());
        if ty.contains(['(', ')']) {
            return Err("C callbacks and complex declarators require a C wrapper".into());
        }
        if let Some((base, dimensions)) = ty.split_once('[') {
            if !array {
                return Err("C array values are only supported in fields and typedefs".into());
            }
            let mut mapped = self.map(base.trim(), true, depth + 1)?;
            let dimensions = dimensions.strip_suffix(']').ok_or("malformed C array")?;
            let counts = dimensions.rsplit("][");
            for count in counts {
                let count = count
                    .parse::<u64>()
                    .map_err(|_| "C array needs a constant dimension")?;
                if count == 0 {
                    return Err("zero-length C array".into());
                }
                mapped = format!("[{mapped}; {count}]");
            }
            return Ok(mapped);
        }
        if let Some(pointee) = ty.strip_suffix('*') {
            let pointee = self.unalias(pointee.trim());
            let (mutable, pointee) = pointee
                .strip_prefix("const ")
                .map_or(("mut ", pointee), |pointee| ("", pointee));
            return Ok(format!(
                "^{mutable}{}",
                self.map_type(pointee, false, depth + 1, true)?
            ));
        }
        let ty = ty
            .strip_prefix("const ")
            .filter(|ty| !ty.contains('*'))
            .unwrap_or(ty);
        if let Some(name) = ty.strip_prefix("struct ") {
            return if self.records.contains(name) {
                if self.opaque_complete.contains(name) {
                    self.uses_opaque.set(true);
                }
                Ok(name.into())
            } else if self.opaque.contains(name) {
                if !allow_opaque {
                    return Err(format!("incomplete C struct '{name}' needs a pointer"));
                }
                self.uses_opaque.set(true);
                Ok(name.into())
            } else {
                Err(format!(
                    "C struct '{name}' needs a supported named definition in this header"
                ))
            };
        }
        if let Some(name) = ty.strip_prefix("union ") {
            return if self.opaque.contains(name) {
                if !allow_opaque {
                    return Err(format!("incomplete C union '{name}' needs a pointer"));
                }
                self.uses_opaque.set(true);
                Ok(name.into())
            } else {
                Err(format!("C union '{name}' needs an opaque pointer binding"))
            };
        }
        if let Some(name) = ty.strip_prefix("enum ") {
            let underlying = self.enums.get(name).ok_or_else(|| {
                format!("C enum '{name}' needs an explicitly resolved underlying ABI type")
            })?;
            return self.map(underlying, false, depth + 1);
        }
        let mapped = match ty {
            "void" => "()",
            "int" if self.std_names => "std::ffi::CInt",
            "unsigned int" if self.std_names => "std::ffi::CUInt",
            "long" if self.std_names => "std::ffi::CLong",
            "char" if self.std_names => "std::ffi::CChar",
            "float" if self.std_names => "std::ffi::CFloat",
            "double" if self.std_names => "std::ffi::CDouble",
            "int" => "i32",
            "unsigned int" => "u32",
            "long" if self.abi == CAbi::Win64 => "i32",
            "long" => "i64",
            "long long" => "i64",
            "unsigned long" if self.abi == CAbi::Win64 => "u32",
            "unsigned long" | "unsigned long long" => "u64",
            "char" | "signed char" => "i8",
            "unsigned char" => "u8",
            "short" => "i16",
            "unsigned short" => "u16",
            "float" => "f32",
            "double" => "f64",
            _ => return Err(format!("unsupported C type '{ty}'")),
        };
        Ok(mapped.into())
    }

    fn unalias<'a>(&'a self, mut ty: &'a str) -> &'a str {
        for _ in 0..64 {
            let Some(next) = self.aliases.get(ty) else {
                break;
            };
            if *next == ty {
                break;
            }
            ty = next;
        }
        ty
    }

    fn integer(&self, value: i128, ty: &str) -> Result<i128, String> {
        let ty = self.unalias(ty.trim());
        let bits = match ty {
            "char" | "signed char" | "unsigned char" => 8,
            "short" | "unsigned short" => 16,
            "int" | "unsigned int" => 32,
            "long" | "unsigned long" if self.abi == CAbi::Win64 => 32,
            "long" | "unsigned long" | "long long" | "unsigned long long" => 64,
            _ => return Err(format!("unsupported C integer type '{ty}'")),
        };
        let unsigned = ty.starts_with("unsigned ");
        let range = if unsigned {
            0..(1i128 << bits)
        } else {
            let limit = 1i128 << (bits - 1);
            -limit..limit
        };
        if !range.contains(&value) {
            return Err("C integer initializer requires representation conversion".into());
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn apple_native_symbol_prefix_is_not_a_custom_link_name() {
        let decls = [
            json!({"kind":"FunctionDecl", "loc":{"offset":0,"line":1},
                "name":"ordinary", "mangledName":"_ordinary",
                "type":{"qualType":"int (void)"}}),
            json!({"kind":"FunctionDecl", "loc":{"offset":20,"line":2},
                "name":"aliased", "mangledName":"_unrelated",
                "type":{"qualType":"int (void)"}}),
            json!({"kind":"FunctionDecl", "loc":{"offset":40,"line":3},
                "name":"explicit", "mangledName":"_explicit",
                "type":{"qualType":"int (void)"},
                "inner":[{"kind":"AsmLabelAttr"}]}),
        ];
        let apple = import(&decls, CAbi::AppleArm64);
        assert_eq!(apple.declarations.len(), 1);
        assert_eq!(apple.declarations[0].name, "ordinary");
        assert_eq!(apple.diagnostics.len(), 2);
        let elf = import(&decls, CAbi::Sysv64);
        assert!(elf.declarations.is_empty());
    }

    #[test]
    fn external_parser_requires_a_target_and_keeps_c_abi_owned_by_hue() {
        let empty = ExternalParser::default();
        assert!(empty.validate().unwrap_err().contains("target triple"));

        for flag in ["-x", "--target=x86_64-pc-windows-msvc", "-std=gnu++17"] {
            let parser = ExternalParser {
                triple: "x86_64-pc-windows-msvc".into(),
                sysroot: None,
                flags: vec![flag.into()],
            };
            let error = parser.validate().unwrap_err();
            assert!(error.contains(flag), "{error}");
        }
    }

    #[test]
    #[ignore = "requires clang on PATH or HUE_TEST_EXTERNAL_CLANG"]
    fn external_header_imports_integral_object_macros_through_clang() {
        let root = std::env::temp_dir().join(format!(
            "hue-bindgen-macro-{}-{}",
            std::process::id(),
            std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let header = root.join("macro.h");
        let text = "#define HUE_NUMBER (1u << 4)\n#define HUE_UNSIGNED (~0u >> 1)\n#define HUE_GONE 42\n#undef HUE_GONE\n#define HUE_TEXT \"skip\"\nint hue_macro(void);\n";
        std::fs::write(&header, text).unwrap();
        let clang = PathBuf::from(
            std::env::var_os("HUE_TEST_EXTERNAL_CLANG").unwrap_or_else(|| "clang".into()),
        );
        let options = HeaderOptions {
            clang: Some(clang),
            ..HeaderOptions::default()
        };
        let ast = imported_ast_for_target(&header, CAbi::Win64, &options, None).unwrap();
        let generated =
            generate_import_with_options(&ast, &header, text, CAbi::Win64, &options).unwrap();
        assert!(
            generated
                .declarations
                .iter()
                .any(|binding| binding.name == "HUE_NUMBER" && binding.source == "16")
        );
        assert!(
            !generated
                .declarations
                .iter()
                .any(|binding| matches!(binding.name.as_str(), "HUE_TEXT" | "HUE_GONE"))
        );
        assert!(
            generated
                .declarations
                .iter()
                .any(|binding| binding.name == "HUE_UNSIGNED"
                    && binding.source == "2147483647"
                    && binding.line == 2)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn complete_c_unions_are_opaque_and_pointer_only() {
        let loc = json!({"offset": 0, "line": 1, "col": 1});
        let declarations = [
            json!({"kind":"RecordDecl", "loc":loc, "name":"Payload", "tagUsed":"union", "completeDefinition":true,
                "inner":[{"kind":"FieldDecl", "name":"value", "type":{"qualType":"int"}}]}),
            json!({"kind":"FunctionDecl", "loc":loc, "name":"read_payload", "type":{"qualType":"int (union Payload *)"},
                "inner":[{"kind":"ParmVarDecl", "type":{"qualType":"union Payload *"}}]}),
        ];
        let output = import(&declarations, CAbi::Win64);
        assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
        assert_eq!(
            output.declarations[0].kind,
            BindingKind::OpaqueRecord {
                tag: "Payload".into(),
                is_union: true
            }
        );
        assert!(output.declarations[1].source.contains("^mut Payload"));
    }

    fn import(declarations: &[Value], abi: CAbi) -> Generated {
        let ast = json!({"kind":"TranslationUnitDecl", "inner": declarations});
        generate_import(
            &serde_json::to_vec(&ast).unwrap(),
            Path::new("image.h"),
            "",
            abi,
        )
        .unwrap()
    }

    #[test]
    fn import_desugars_types_and_deduplicates_prototypes() {
        let base = json!({"offset": 2, "line": 2, "col": 3});
        let included = json!({"offset": 3, "includedFrom": {"file":"image.h"}});
        let declarations = [
            json!({"kind":"TypedefDecl", "loc":included, "name":"uint8_t", "type":{"qualType":"unsigned char"}}),
            json!({"kind":"RecordDecl", "loc":base, "name":"Grid", "tagUsed":"struct", "completeDefinition":true,
                "inner":[{"kind":"FieldDecl", "name":"pixels", "type":{"qualType":"uint8_t[2][3]"}}]}),
            json!({"kind":"TypedefDecl", "loc":base, "name":"Grid", "type":{"qualType":"struct Grid"}}),
            json!({"kind":"TypedefDecl", "loc":base, "name":"Word", "type":{"qualType":"unsigned long"}}),
            json!({"kind":"FunctionDecl", "loc":base, "name":"width", "type":{"qualType":"Word (const Grid *)"},
                "inner":[{"kind":"ParmVarDecl", "name":"grid", "type":{"qualType":"const Grid *"}}]}),
            json!({"kind":"FunctionDecl", "loc":base, "name":"width", "type":{"qualType":"Word (const Grid *)"},
                "inner":[{"kind":"ParmVarDecl", "name":"image", "type":{"qualType":"const Grid *"}}]}),
        ];
        for (abi, word) in [(CAbi::Win64, "u32"), (CAbi::Sysv64, "u64")] {
            let output = import(&declarations, abi);
            assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
            assert_eq!(output.declarations.len(), 3);
            assert!(
                output.declarations[0]
                    .source
                    .contains("pixels: [[u8; 3]; 2]")
            );
            assert_eq!(output.declarations[1].kind, BindingKind::TypeAlias);
            assert_eq!(output.declarations[1].source, word);
            assert_eq!(
                output.declarations[2].source,
                format!("pub ffi @fn width(arg0: ^Grid) -> {word};\n")
            );
            assert_eq!(
                (output.declarations[2].line, output.declarations[2].column),
                (2, 3)
            );
        }
    }

    #[test]
    fn constants_follow_clang_values_and_preserve_unsupported_symbols() {
        let loc = json!({"offset": 0, "line": 5, "col": 7});
        let declarations = [
            json!({"kind":"EnumDecl", "loc":loc, "name":"Mode", "fixedUnderlyingType":{"qualType":"unsigned char"},
                "inner":[{"kind":"EnumConstantDecl", "loc":loc, "name":"READ", "type":{"qualType":"unsigned char"},
                    "inner":[{"kind":"ConstantExpr", "value":"4"}]},
                    {"kind":"EnumConstantDecl", "loc":loc, "name":"WRITE", "type":{"qualType":"unsigned char"}}]}),
            json!({"kind":"EnumDecl", "loc":loc, "name":"UnknownLayout", "inner":[]}),
            json!({"kind":"FunctionDecl", "loc":loc, "name":"cb", "type":{"qualType":"int (int (*)(int *))"},
                "inner":[{"kind":"ParmVarDecl", "type":{"qualType":"int (*)(int *)"}}]}),
            json!({"kind":"FunctionDecl", "loc":loc, "name":"alternate", "type":{"qualType":"int (void) __attribute__((sysv_abi))"}}),
            json!({"kind":"VarDecl", "loc":loc, "name":"WRAPPED", "storageClass":"static", "init":"c",
                "type":{"qualType":"const long long"}, "inner":[{"kind":"ImplicitCastExpr", "type":{"qualType":"long long"},
                    "inner":[{"kind":"UnaryOperator", "opcode":"-", "type":{"qualType":"unsigned int"},
                        "inner":[{"kind":"IntegerLiteral", "type":{"qualType":"unsigned int"}, "value":"1"}]}]}]}),
        ];
        let output = import(&declarations, CAbi::Win64);
        assert_eq!(output.declarations.len(), 4);
        assert_eq!(output.declarations[0].source, "u8");
        assert_eq!(
            output.declarations[1].kind,
            BindingKind::Constant {
                value: 4,
                ty: "u8".into()
            }
        );
        assert_eq!(
            output.declarations[2].kind,
            BindingKind::Constant {
                value: 5,
                ty: "u8".into()
            }
        );
        let rejected: Vec<_> = output.diagnostics.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(
            output.declarations[3].source,
            "pub ffi @fn cb(arg0: fn(^mut i32) -> i32) -> i32;\n"
        );
        assert_eq!(rejected, ["UnknownLayout", "alternate", "WRAPPED"]);
        assert!(
            output
                .diagnostics
                .iter()
                .all(|d| d.code == "HUE-B001" && (d.line, d.column) == (5, 7))
        );
        assert!(output.diagnostics[1].message.contains("calling convention"));
    }

    #[test]
    fn import_resolves_scalar_callbacks_by_declarator_and_typedef() {
        let loc = json!({"offset": 0, "line": 1, "col": 1});
        let declarations = [
            json!({"kind":"TypedefDecl", "loc":loc, "name":"Scalar", "type":{"qualType":"signed char"}}),
            json!({"kind":"TypedefDecl", "loc":loc, "name":"Filter", "type":{"qualType":"int (Scalar, double)"}}),
            json!({"kind":"TypedefDecl", "loc":loc, "name":"FilterPtr", "type":{"qualType":"Filter *"}}),
            json!({"kind":"FunctionDecl", "loc":loc, "name":"apply", "type":{"qualType":"int (FilterPtr, float, void (*const)(void))"},
                "inner":[{"kind":"ParmVarDecl", "type":{"qualType":"FilterPtr", "desugaredQualType":"Filter *"}},
                    {"kind":"ParmVarDecl", "type":{"qualType":"float"}},
                    {"kind":"ParmVarDecl", "type":{"qualType":"void (*const)(void)"}}]}),
            json!({"kind":"FunctionDecl", "loc":loc, "name":"apply", "type":{"qualType":"int (int (*)(signed char, double), float, void (*)(void))"},
                "inner":[{"kind":"ParmVarDecl", "type":{"qualType":"int (*)(signed char, double)"}},
                    {"kind":"ParmVarDecl", "type":{"qualType":"float"}},
                    {"kind":"ParmVarDecl", "type":{"qualType":"void (*)(void)"}}]}),
        ];
        let output = import(&declarations, CAbi::Win64);
        assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
        assert_eq!(output.declarations.len(), 4);
        assert_eq!(output.declarations[1].source, "fn(i8, f64) -> i32");
        assert_eq!(output.declarations[2].source, "fn(i8, f64) -> i32");
        assert_eq!(
            output.declarations[3].source,
            "pub ffi @fn apply(arg0: fn(i8, f64) -> i32, arg1: f32, arg2: fn()) -> i32;\n"
        );
    }

    #[test]
    fn incomplete_records_have_nominal_bindings_and_require_a_pointer() {
        let loc = json!({"offset": 0, "line": 1, "col": 1});
        let declarations = [
            json!({"kind":"RecordDecl", "loc":loc, "name":"Image", "tagUsed":"struct"}),
            json!({"kind":"RecordDecl", "loc":loc, "name":"Image", "tagUsed":"struct"}),
            json!({"kind":"TypedefDecl", "loc":loc, "name":"Image", "type":{"qualType":"struct Image"}}),
            json!({"kind":"TypedefDecl", "loc":loc, "name":"Scene", "type":{"qualType":"struct Image"}}),
            json!({"kind":"TypedefDecl", "loc":loc, "name":"ImagePtr", "type":{"qualType":"struct Image *"}}),
            json!({"kind":"RecordDecl", "loc":loc, "name":"Window", "tagUsed":"struct"}),
            json!({"kind":"FunctionDecl", "loc":loc, "name":"create", "type":{"qualType":"ImagePtr (void)"}}),
            json!({"kind":"FunctionDecl", "loc":loc, "name":"use_both", "type":{"qualType":"int (const Scene *, struct Window *)"},
                "inner":[{"kind":"ParmVarDecl", "type":{"qualType":"const Scene *"}}, {"kind":"ParmVarDecl", "type":{"qualType":"struct Window *"}}]}),
            json!({"kind":"FunctionDecl", "loc":loc, "name":"by_value", "type":{"qualType":"Scene (void)"}}),
            json!({"kind":"FunctionDecl", "loc":loc, "name":"unrelated", "type":{"qualType":"int (void)"}}),
        ];
        let output = import(&declarations, CAbi::Win64);
        let names = output
            .declarations
            .iter()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "Image",
                "Scene",
                "ImagePtr",
                "Window",
                "create",
                "use_both",
                "unrelated"
            ]
        );
        assert_eq!(
            output.declarations[0].kind,
            BindingKind::OpaqueRecord {
                tag: "Image".into(),
                is_union: false
            }
        );
        assert_eq!(output.declarations[1].source, "Image");
        assert_eq!(output.declarations[2].source, "^mut Image");
        assert_eq!(
            output.declarations[4].source,
            "pub ffi @fn create() -> ^mut Image;\n"
        );
        assert_eq!(
            output.declarations[5].source,
            "pub ffi @fn use_both(arg0: ^Image, arg1: ^mut Window) -> i32;\n"
        );
        assert_eq!(output.diagnostics.len(), 1);
        assert_eq!(output.diagnostics[0].name, "by_value");
        assert!(output.diagnostics[0].message.contains("needs a pointer"));

        let standalone = generate(
            &serde_json::to_vec(&json!({"kind":"TranslationUnitDecl", "inner": declarations}))
                .unwrap(),
            Path::new("image.h"),
            "",
            CAbi::Win64,
        )
        .unwrap();
        assert_eq!(standalone.declarations.len(), names.len());
        assert!(standalone.source.contains("with use C"));
        assert!(standalone.source.contains("pub ffi @fn unrelated"));
        assert!(!standalone.source.contains("pub ffi @fn create"));
        assert!(!standalone.source.contains("pub ffi @fn use_both"));
    }

    #[test]
    fn later_complete_definition_supersedes_forward_declaration() {
        let declarations = [
            json!({"kind":"RecordDecl", "loc":{"offset": 0, "line": 1}, "name":"Image", "tagUsed":"struct"}),
            json!({"kind":"TypedefDecl", "loc":{"offset": 15, "line": 2}, "name":"Image", "type":{"qualType":"struct Image"}}),
            json!({"kind":"RecordDecl", "loc":{"offset": 25, "line": 3}, "name":"Image", "tagUsed":"struct", "completeDefinition":true,
                "inner":[{"kind":"FieldDecl", "name":"width", "type":{"qualType":"int"}}]}),
            json!({"kind":"FunctionDecl", "loc":{"offset": 55, "line": 4}, "name":"create", "type":{"qualType":"Image (void)"}}),
        ];
        let output = import(&declarations, CAbi::Win64);
        assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
        assert_eq!(output.declarations.len(), 2);
        assert_eq!(output.declarations[0].kind, BindingKind::Record);
        assert_eq!(output.declarations[0].line, 3);
        assert_eq!(
            output.declarations[1].source,
            "pub ffi @fn create() -> Image;\n"
        );
    }

    #[test]
    fn standalone_source_omits_transitive_opaque_layouts() {
        let loc = json!({"offset": 0, "line": 1, "col": 1});
        let input = json!({"kind":"TranslationUnitDecl", "inner": [
            {"kind":"RecordDecl", "loc":loc, "name":"Image", "tagUsed":"struct"},
            {"kind":"RecordDecl", "loc":loc, "name":"Frame", "tagUsed":"struct", "completeDefinition":true,
                "inner":[{"kind":"FieldDecl", "name":"image", "type":{"qualType":"struct Image *"}}]},
            {"kind":"RecordDecl", "loc":loc, "name":"Sequence", "tagUsed":"struct", "completeDefinition":true,
                "inner":[{"kind":"FieldDecl", "name":"frame", "type":{"qualType":"struct Frame"}}]},
            {"kind":"FunctionDecl", "loc":loc, "name":"inspect", "type":{"qualType":"int (struct Sequence *)"},
                "inner":[{"kind":"ParmVarDecl", "type":{"qualType":"struct Sequence *"}}]}
        ]});
        let output = generate(
            &serde_json::to_vec(&input).unwrap(),
            Path::new("image.h"),
            "",
            CAbi::Win64,
        )
        .unwrap();
        assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
        assert_eq!(output.declarations.len(), 4);
        assert!(!output.source.contains("pub struct"));
        assert!(!output.source.contains("pub ffi"));
    }

    #[test]
    fn unsupported_complete_layout_does_not_become_opaque() {
        let loc = json!({"offset": 0, "line": 1, "col": 1});
        let declarations = [
            json!({"kind":"RecordDecl", "loc":loc, "name":"Packed", "tagUsed":"struct"}),
            json!({"kind":"RecordDecl", "loc":loc, "name":"Packed", "tagUsed":"struct", "completeDefinition":true,
                "inner":[{"kind":"PackedAttr"}, {"kind":"FieldDecl", "name":"value", "type":{"qualType":"int"}}]}),
            json!({"kind":"FunctionDecl", "loc":loc, "name":"get", "type":{"qualType":"struct Packed * (void)"}}),
        ];
        let output = import(&declarations, CAbi::Win64);
        assert!(output.declarations.is_empty());
        assert_eq!(output.diagnostics.len(), 2);
        assert_eq!(output.diagnostics[0].name, "Packed");
        assert_eq!(output.diagnostics[1].name, "get");
    }

    #[test]
    fn callback_import_rejects_unmodeled_types_and_calling_conventions() {
        let loc = json!({"offset": 0, "line": 1, "col": 1});
        let declarations = [
            json!({"kind":"TypedefDecl", "loc":loc, "name":"VarArgs", "type":{"qualType":"int (*)(int, ...)"}}),
            json!({"kind":"TypedefDecl", "loc":loc, "name":"OldStyle", "type":{"qualType":"int (*)()"}}),
            json!({"kind":"TypedefDecl", "loc":loc, "name":"PointerResult", "type":{"qualType":"int *(*)(int)"}}),
            json!({"kind":"TypedefDecl", "loc":loc, "name":"AlternativeAbi", "type":{"qualType":"int (*)(int) __attribute__((sysv_abi))"}}),
            json!({"kind":"FunctionDecl", "loc":loc, "name":"returns_callback", "type":{"qualType":"int (*(void))(int)"}}),
            json!({"kind":"FunctionDecl", "loc":loc, "name":"takes_long_arg", "type":{"qualType":"int (int (*)(long))"},
                "inner":[{"kind":"ParmVarDecl", "type":{"qualType":"int (*)(long)"}}]}),
        ];
        let output = import(&declarations, CAbi::Win64);
        assert!(output.declarations.is_empty());
        let errors: Vec<_> = output
            .diagnostics
            .iter()
            .map(|d| d.message.as_str())
            .collect();
        assert_eq!(errors.len(), declarations.len());
        assert!(errors[0].contains("variadic"));
        assert!(errors[1].contains("unprototyped"));
        assert!(errors[2].contains("scalar ABI type"));
        assert!(errors[3].contains("calling convention"));
        assert!(errors[4].contains("function declarator"));
        assert!(errors[5].contains("scalar ABI type"));

        let output = import(&declarations[5..], CAbi::Sysv64);
        assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
        assert_eq!(
            output.declarations[0].source,
            "pub ffi @fn takes_long_arg(arg0: fn(i64) -> i32) -> i32;\n"
        );
    }
}
