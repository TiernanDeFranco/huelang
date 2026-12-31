use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use super::ShaderError;
use super::text::{Edit, Source, Token, is_ident, lex};

const MAX_FILES: usize = 64;
const MAX_SOURCE_BYTES: usize = 1024 * 1024;
const INTERNAL_PREFIX: &str = "_huesl_";

// Composition gives each module a private numeric namespace. Show the
// original declarations in diagnostics from the later compiler stages.
pub(super) fn diagnostic_names(message: &str) -> String {
    let mut parts = message.split(INTERNAL_PREFIX);
    let mut result = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        if let Some((module, name)) = part.split_once('_')
            && !module.is_empty()
            && module.bytes().all(|b| b.is_ascii_digit())
        {
            result.push_str(name);
        } else {
            result.push_str(INTERNAL_PREFIX);
            result.push_str(part);
        }
    }
    result
}

type Exports = HashMap<String, String>;

struct Import<'a> {
    path: &'a str,
    builtin: bool,
    offset: usize,
    names: Vec<ImportName<'a>>,
}

struct ImportName<'a> {
    exported: &'a str,
    local: &'a str,
    offset: usize,
}

struct Declaration {
    name: usize,
    public: bool,
    range: Range<usize>,
    function: bool,
    draw: bool,
}

#[derive(Default)]
struct Items<'a> {
    declarations: Vec<Declaration>,
    locals: Vec<usize>,
    members: HashSet<usize>,
    directives: Vec<Range<usize>>,
    imports: Vec<Import<'a>>,
    removed: Vec<Range<usize>>,
}

struct Composer {
    root: PathBuf,
    stack: Vec<PathBuf>,
    loaded: HashMap<PathBuf, Exports>,
    directives: Vec<Source>,
    directive_keys: HashSet<String>,
    bodies: Vec<Source>,
    bytes: usize,
    files: usize,
}

pub(super) fn compose(path: &Path, module_root: &Path) -> Result<Source, ShaderError> {
    let origin = Source::empty(path.to_owned());
    let root = module_root
        .canonicalize()
        .map_err(|error| origin.error(0, format!("cannot resolve shader package root: {error}")))?;
    let path = path
        .canonicalize()
        .map_err(|error| origin.error(0, format!("cannot resolve shader module: {error}")))?;
    if !path.starts_with(&root) {
        return Err(origin.error(0, "shader module is outside its package root"));
    }
    check_package(&root, &path, &origin, 0)?;

    let mut composer = Composer {
        root,
        stack: Vec::new(),
        loaded: HashMap::new(),
        directives: Vec::new(),
        directive_keys: HashSet::new(),
        bodies: Vec::new(),
        bytes: 0,
        files: 0,
    };
    composer.visit(&path, &origin, 0, None)?;
    let mut result = Source::empty(path);
    for source in composer.directives.iter().chain(&composer.bodies) {
        result.append(source);
        // Keep trailing line comments and adjacent tokens from crossing a file boundary.
        result.append_generated("\n", source, source.text.len().saturating_sub(1));
    }
    Ok(result)
}

impl Composer {
    fn visit(
        &mut self,
        path: &Path,
        origin: &Source,
        offset: usize,
        builtin: Option<&str>,
    ) -> Result<(), ShaderError> {
        if self.loaded.contains_key(path) {
            return Ok(());
        }
        if let Some(start) = self.stack.iter().position(|active| active == path) {
            let chain = self.stack[start..]
                .iter()
                .map(PathBuf::as_path)
                .chain([path])
                .map(|entry| {
                    entry
                        .strip_prefix(&self.root)
                        .unwrap_or(entry)
                        .display()
                        .to_string()
                })
                .collect::<Vec<_>>()
                .join(" -> ");
            return Err(origin.error(offset, format!("shader import cycle: {chain}")));
        }
        if self.files == MAX_FILES {
            return Err(origin.error(offset, format!("shader graph exceeds {MAX_FILES} files")));
        }
        let module = self.files;
        self.files += 1;
        let text = if let Some(text) = builtin {
            self.bytes += text.len();
            if self.bytes > MAX_SOURCE_BYTES {
                return Err(origin.error(offset, "shader graph exceeds 1 MiB"));
            }
            text.to_owned()
        } else {
            self.read(path).map_err(|error| {
                origin.error(
                    offset,
                    format!("cannot read shader `{}`: {error}", path.display()),
                )
            })?
        };
        let source = Source::file(path.to_owned(), text);
        let tokens = lex(&source)?;
        if let Some(token) = tokens
            .iter()
            .find(|token| is_ident(token.text) && token.text.starts_with(INTERNAL_PREFIX))
        {
            return Err(source.error(token.start, "`_huesl_` is reserved for generated names"));
        }
        let items = parse_items(&source, &tokens, module == 0)?;
        self.stack.push(path.to_owned());

        let mut resolved = HashMap::new();
        let mut exports = HashMap::new();
        for declaration in &items.declarations {
            let token = &tokens[declaration.name];
            let name = format!("{INTERNAL_PREFIX}{module}_{}", token.text);
            if resolved.insert(token.text, name.clone()).is_some() {
                return Err(source.error(
                    token.start,
                    format!("duplicate shader name `{}`", token.text),
                ));
            }
            if declaration.public {
                exports.insert(token.text.to_owned(), name);
            }
        }
        for import in &items.imports {
            let (target, contents) = if import.builtin {
                let contents = standard_shader(import.path).ok_or_else(|| {
                    source.error(
                        import.offset,
                        format!("unknown standard shader module 'std::{}'", import.path),
                    )
                })?;
                (
                    PathBuf::from(format!("std::{}", import.path)),
                    Some(contents),
                )
            } else {
                if builtin.is_some() {
                    return Err(source.error(
                        import.offset,
                        "standard shaders may import only std modules",
                    ));
                }
                (self.import_path(path, import, &source)?, None)
            };
            self.visit(&target, &source, import.offset, contents)?;
            let bindings = &self.loaded[&target];
            for name in &import.names {
                let Some(binding) = bindings.get(name.exported) else {
                    return Err(source.error(
                        name.offset,
                        format!(
                            "shader `{}` has no public export `{}`",
                            import.path, name.exported
                        ),
                    ));
                };
                if resolved.insert(name.local, binding.clone()).is_some() {
                    return Err(source.error(
                        name.offset,
                        format!("duplicate shader name `{}`", name.local),
                    ));
                }
            }
        }
        for &local in &items.locals {
            let token = &tokens[local];
            if resolved.contains_key(token.text) {
                return Err(source.error(
                    token.start,
                    format!("local `{}` shadows a shader module name", token.text),
                ));
            }
        }

        for range in &items.directives {
            let start = tokens.partition_point(|token| token.start < range.start);
            let key = tokens[start..]
                .iter()
                .take_while(|token| token.start < range.end)
                .map(|token| token.text)
                .collect::<Vec<_>>()
                .join(" ");
            if self.directive_keys.insert(key) {
                let mut directive = Source::empty(path.to_owned());
                directive.append_range(&source, range.clone());
                self.directives.push(directive);
            }
        }
        self.bodies
            .push(rewrite(&source, &tokens, items, &resolved)?);
        self.loaded.insert(path.to_owned(), exports);
        self.stack.pop();
        Ok(())
    }

    fn read(&mut self, path: &Path) -> io::Result<String> {
        if !fs::metadata(path)?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected a regular file",
            ));
        }
        let file = File::open(path)?;
        let remaining = MAX_SOURCE_BYTES - self.bytes;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected a regular file",
            ));
        }
        if metadata.len() > remaining as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "shader graph exceeds 1 MiB",
            ));
        }
        let mut text = String::new();
        file.take(remaining as u64 + 1).read_to_string(&mut text)?;
        if text.len() > remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "shader graph exceeds 1 MiB",
            ));
        }
        self.bytes += text.len();
        Ok(text)
    }

    fn import_path(
        &self,
        path: &Path,
        import: &Import<'_>,
        source: &Source,
    ) -> Result<PathBuf, ShaderError> {
        let relative = Path::new(import.path);
        if relative.extension() != Some(OsStr::new("huesl"))
            || import.path.contains(['\\', ':'])
            || relative
                .components()
                .any(|part| matches!(part, Component::RootDir | Component::Prefix(_)))
        {
            return Err(source.error(
                import.offset,
                "shader imports require a relative .huesl path using '/'",
            ));
        }
        let target = fs::canonicalize(path.with_file_name(relative)).map_err(|error| {
            source.error(
                import.offset,
                format!("cannot resolve shader import `{}`: {error}", import.path),
            )
        })?;
        if !target.starts_with(&self.root) {
            return Err(source.error(import.offset, "shader import escapes its package root"));
        }
        check_package(&self.root, &target, source, import.offset)?;
        Ok(target)
    }
}

fn check_package(
    root: &Path,
    path: &Path,
    source: &Source,
    offset: usize,
) -> Result<(), ShaderError> {
    for parent in path
        .ancestors()
        .skip(1)
        .take_while(|parent| *parent != root)
    {
        let manifest = parent.join("hue.toml");
        if manifest.try_exists().map_err(|error| {
            source.error(
                offset,
                format!("cannot check shader package boundary: {error}"),
            )
        })? {
            return Err(source.error(
                offset,
                format!(
                    "shader module crosses the package boundary at `{}`",
                    manifest.display()
                ),
            ));
        }
    }
    Ok(())
}

fn parse_items<'a>(
    source: &Source,
    tokens: &[Token<'a>],
    is_root: bool,
) -> Result<Items<'a>, ShaderError> {
    let mut items = Items::default();
    let mut cursor = 0;
    while cursor < tokens.len() {
        let start = cursor;
        while word(tokens, cursor) == "@" {
            let attr = require_ident(source, tokens, cursor + 1)?;
            if !is_root
                && matches!(
                    attr.text,
                    "vertex" | "fragment" | "compute" | "draw" | "mesh" | "task"
                )
            {
                return Err(source.error(
                    attr.start,
                    "entry points and draw resources belong in the root shader",
                ));
            }
            cursor += 2;
            if word(tokens, cursor) == "(" {
                cursor = after_group(source, tokens, cursor)?;
            }
        }
        let public = word(tokens, cursor) == "pub";
        if public {
            items.removed.push(tokens[cursor].start..tokens[cursor].end);
            cursor += 1;
        }
        if public && !matches!(word(tokens, cursor), "fn" | "const" | "struct" | "alias") {
            return Err(source.error(
                offset(tokens, cursor),
                "`pub` requires a shader function, constant, struct, or alias",
            ));
        }
        match word(tokens, cursor) {
            "use" if start == cursor => {
                let (import, end) = parse_import(source, tokens, cursor)?;
                items.imports.push(import);
                items.removed.push(tokens[start].start..tokens[end - 1].end);
                cursor = end;
            }
            "enable" | "requires" | "diagnostic" if start == cursor => {
                let end = after_statement(source, tokens, cursor)?;
                let range = tokens[start].start..tokens[end - 1].end;
                items.directives.push(range.clone());
                items.removed.push(range);
                cursor = end;
            }
            "const_assert" => cursor = after_statement(source, tokens, cursor)?,
            ";" if start == cursor => cursor += 1,
            "fn" | "struct" | "const" | "override" | "alias" | "var" => {
                if word(tokens, cursor) == "const" && word(tokens, cursor + 1) == "fn" {
                    cursor += 1;
                }
                let kind = word(tokens, cursor);
                let name = if kind == "var" {
                    after_var_qualifier(source, tokens, cursor + 1)?
                } else {
                    cursor + 1
                };
                require_name(source, tokens, name)?;
                let draw = tokens[start..cursor].windows(2).any(|p| p[0].text == "@" && p[1].text == "draw");
                match kind {
                    "fn" => {
                        require(source, tokens, name + 1, "(")?;
                        let params_end = after_group(source, tokens, name + 1)?;
                        field_names(source, tokens, name + 2..params_end - 1, &mut items.locals)?;
                        let body = body_start(source, tokens, params_end)?;
                        cursor = after_group(source, tokens, body)?;
                        for index in body + 1..cursor - 1 {
                            let local = match word(tokens, index) {
                                "var" => after_var_qualifier(source, tokens, index + 1)?,
                                "let" | "const" => index + 1,
                                _ => continue,
                            };
                            items.locals.push(local);
                        }
                    }
                    "struct" => {
                        require(source, tokens, name + 1, "{")?;
                        cursor = after_group(source, tokens, name + 1)?;
                        let mut fields = Vec::new();
                        field_names(source, tokens, name + 2..cursor - 1, &mut fields)?;
                        items.members.extend(fields);
                    }
                    _ => cursor = after_statement(source, tokens, name + 1)?,
                }
                items.declarations.push(Declaration { name, public, function: kind == "fn", draw,
                    range: tokens[start].start..tokens[cursor-1].end });
            }
            _ => {
                return Err(source.error(
                    offset(tokens, cursor),
                    format!(
                        "expected a shader module declaration, found `{}`",
                        word(tokens, cursor)
                    ),
                ));
            }
        }
    }
    Ok(items)
}

/// The caller supplies identities from a fully checked typed module. The
/// structural module parser supplies only declaration extents, not reachability.
pub(super) fn project_draw_items(
    source: Source, all_functions: &HashSet<String>, live_functions: &HashSet<String>,
    all_draw: &HashSet<String>, live_draw: &HashSet<String>,
) -> Result<Source, ShaderError> {
    let tokens=lex(&source)?;
    let items=parse_items(&source,&tokens,true)?;
    let mut functions=HashSet::new();
    let mut draw=HashSet::new();
    let mut edits=Vec::new();
    for declaration in items.declarations {
        let name=tokens[declaration.name].text;
        let remove=if declaration.function {
            if !functions.insert(name.to_owned()) || !all_functions.contains(name) {
                return Err(source.error(declaration.range.start,"selected draw function identity mismatch"));
            }
            !live_functions.contains(name)
        } else if declaration.draw {
            if !draw.insert(name.to_owned()) || !all_draw.contains(name) {
                return Err(source.error(declaration.range.start,"selected draw variable identity mismatch"));
            }
            !live_draw.contains(name)
        } else { false };
        if remove { edits.push(Edit{range:declaration.range,text:" ".into()}); }
    }
    if &functions!=all_functions || &draw!=all_draw || !live_functions.is_subset(all_functions) || !live_draw.is_subset(all_draw) {
        return Err(source.error(0,"selected draw declaration inventory mismatch"));
    }
    Ok(source.edit(edits))
}

fn standard_shader(name: &str) -> Option<&'static str> {
    macro_rules! modules {
        ($($name:literal),*) => { match name {
            $($name => Some(include_str!(concat!("../../../../std/src/render/shaders/lib/", $name, ".huesl"))),)*
            _ => None,
        }};
    }
    modules!(
        "math", "color", "lighting", "sdf", "noise", "easing", "texture", "normal"
    )
}

fn parse_import<'a>(
    source: &Source,
    tokens: &[Token<'a>],
    index: usize,
) -> Result<(Import<'a>, usize), ShaderError> {
    let literal = tokens.get(index + 1).ok_or_else(|| {
        source.error(
            offset(tokens, index),
            "expected a quoted shader import path",
        )
    })?;
    let builtin = literal.text == "std";
    let path = if builtin {
        require(source, tokens, index + 2, "::")?;
        require_ident(source, tokens, index + 3)?.text
    } else {
        literal
            .text
            .strip_prefix('"')
            .and_then(|text| text.strip_suffix('"'))
            .ok_or_else(|| {
                source.error(
                    literal.start,
                    "expected a quoted shader import path or std module",
                )
            })?
    };
    let mut cursor = index + if builtin { 4 } else { 2 };
    if word(tokens, cursor) == "::" {
        cursor += 1;
    } else {
        require(source, tokens, cursor, ":")?;
        require(source, tokens, cursor + 1, ":")?;
        cursor += 2;
    }
    require(source, tokens, cursor, "{")?;
    cursor += 1;
    let mut names = Vec::new();
    loop {
        let name = require_name(source, tokens, cursor)?;
        cursor += 1;
        let local = if word(tokens, cursor) == "as" {
            let alias = require_name(source, tokens, cursor + 1)?;
            cursor += 2;
            alias
        } else {
            name
        };
        names.push(ImportName {
            exported: name.text,
            local: local.text,
            offset: local.start,
        });
        if word(tokens, cursor) != "," {
            break;
        }
        cursor += 1;
        if word(tokens, cursor) == "}" {
            break;
        }
    }
    require(source, tokens, cursor, "}")?;
    require(source, tokens, cursor + 1, ";")?;
    Ok((
        Import {
            path,
            builtin,
            offset: literal.start,
            names,
        },
        cursor + 2,
    ))
}

fn rewrite(
    source: &Source,
    tokens: &[Token<'_>],
    mut items: Items<'_>,
    resolved: &HashMap<&str, String>,
) -> Result<Source, ShaderError> {
    items.members.extend(items.locals);
    let mut skip = items.members;
    for (index, token) in tokens.iter().enumerate() {
        if token.text == "@" {
            skip.insert(index + 1);
            if matches!(
                word(tokens, index + 1),
                "builtin" | "interpolate" | "diagnostic"
            ) && word(tokens, index + 2) == "("
            {
                skip.extend(index + 2..after_group(source, tokens, index + 2)?);
            }
        }
        if token.text == "var" && word(tokens, index + 1) == "<" {
            skip.extend(index + 1..after_var_qualifier(source, tokens, index + 1)?);
        }
        if token.text.starts_with("texture_storage_") && word(tokens, index + 1) == "<" {
            skip.extend(index + 1..after_var_qualifier(source, tokens, index + 1)?);
        }
        if token.text == "ptr" && word(tokens, index + 1) == "<" {
            skip.insert(index + 2); // Address space.
            skip_pointer_access(tokens, index + 3, &mut skip);
        }
    }
    let mut edits = Vec::new();
    let mut removed = items.removed.into_iter().peekable();
    for (index, token) in tokens.iter().enumerate() {
        while removed.peek().is_some_and(|range| range.end <= token.start) {
            edits.push(Edit {
                range: removed.next().unwrap(),
                text: " ".to_owned(),
            });
        }
        if removed
            .peek()
            .is_some_and(|range| range.contains(&token.start))
            || skip.contains(&index)
            || (index > 0 && tokens[index - 1].text == ".")
        {
            continue;
        }
        if let Some(name) = resolved.get(token.text) {
            edits.push(Edit {
                range: token.start..token.end,
                text: name.clone(),
            });
        }
    }
    edits.extend(removed.map(|range| Edit {
        range,
        text: " ".to_owned(),
    }));
    Ok(source.edit(edits))
}

fn skip_pointer_access(tokens: &[Token<'_>], start: usize, skip: &mut HashSet<usize>) {
    let mut depth = 1usize;
    let mut commas = 0;
    let mut index = start;
    while depth > 0 && index < tokens.len() {
        match word(tokens, index) {
            "<" => depth += 1,
            ">" => depth -= 1,
            ">>" => depth = depth.saturating_sub(2),
            "," if depth == 1 => {
                commas += 1;
                if commas == 2 {
                    skip.insert(index + 1);
                    return;
                }
            }
            ";" | "{" | "}" => return,
            _ => {}
        }
        index += 1;
    }
}

fn field_names(
    source: &Source,
    tokens: &[Token<'_>],
    range: Range<usize>,
    names: &mut Vec<usize>,
) -> Result<(), ShaderError> {
    let mut index = range.start;
    while index < range.end {
        if matches!(word(tokens, index), "(" | "[" | "{") {
            index = after_group(source, tokens, index)?;
        } else {
            if is_ident(word(tokens, index)) && word(tokens, index + 1) == ":" {
                names.push(index);
            }
            index += 1;
        }
    }
    Ok(())
}

fn body_start(source: &Source, tokens: &[Token<'_>], start: usize) -> Result<usize, ShaderError> {
    let mut index = start;
    while index < tokens.len() {
        match word(tokens, index) {
            "{" => return Ok(index),
            "(" | "[" => index = after_group(source, tokens, index)?,
            ";" | "}" => break,
            _ => index += 1,
        }
    }
    Err(source.error(offset(tokens, index), "expected a shader function body"))
}

fn after_statement(
    source: &Source,
    tokens: &[Token<'_>],
    start: usize,
) -> Result<usize, ShaderError> {
    let mut index = start;
    while index < tokens.len() {
        match word(tokens, index) {
            ";" => return Ok(index + 1),
            "(" | "[" => index = after_group(source, tokens, index)?,
            "{" | "}" => break,
            _ => index += 1,
        }
    }
    Err(source.error(
        offset(tokens, index),
        "expected ';' after shader declaration",
    ))
}

fn after_group(source: &Source, tokens: &[Token<'_>], start: usize) -> Result<usize, ShaderError> {
    let mut closing = Vec::new();
    for (index, token) in tokens.iter().enumerate().skip(start) {
        match token.text {
            "(" => closing.push(")"),
            "[" => closing.push("]"),
            "{" => closing.push("}"),
            ")" | "]" | "}" => {
                if closing.pop() != Some(token.text) {
                    return Err(source.error(token.start, "mismatched shader delimiter"));
                }
                if closing.is_empty() {
                    return Ok(index + 1);
                }
            }
            _ => {}
        }
    }
    Err(source.error(offset(tokens, start), "unclosed shader delimiter"))
}

fn after_var_qualifier(
    source: &Source,
    tokens: &[Token<'_>],
    index: usize,
) -> Result<usize, ShaderError> {
    if word(tokens, index) != "<" {
        return Ok(index);
    }
    for (cursor, token) in tokens.iter().enumerate().skip(index + 1) {
        match token.text {
            ">" => return Ok(cursor + 1),
            ";" | "{" | "}" | ")" | "(" => break,
            _ => {}
        }
    }
    Err(source.error(offset(tokens, index), "unclosed shader qualifier"))
}

fn word<'a>(tokens: &[Token<'a>], index: usize) -> &'a str {
    tokens.get(index).map_or("", |token| token.text)
}

fn offset(tokens: &[Token<'_>], index: usize) -> usize {
    tokens.get(index).map_or_else(
        || tokens.last().map_or(0, |token| token.end),
        |token| token.start,
    )
}

fn require(
    source: &Source,
    tokens: &[Token<'_>],
    index: usize,
    expected: &str,
) -> Result<(), ShaderError> {
    if word(tokens, index) == expected {
        Ok(())
    } else {
        Err(source.error(
            offset(tokens, index),
            format!("expected `{expected}` in shader source"),
        ))
    }
}

fn require_ident<'a, 'b>(
    source: &Source,
    tokens: &'b [Token<'a>],
    index: usize,
) -> Result<&'b Token<'a>, ShaderError> {
    tokens
        .get(index)
        .filter(|token| is_ident(token.text))
        .ok_or_else(|| source.error(offset(tokens, index), "expected a shader identifier"))
}

fn require_name<'a, 'b>(
    source: &Source,
    tokens: &'b [Token<'a>],
    index: usize,
) -> Result<&'b Token<'a>, ShaderError> {
    let token = require_ident(source, tokens, index)?;
    if token.text == "_"
        || token.text.starts_with("__")
        || naga::keywords::wgsl::RESERVED.contains(&token.text)
    {
        return Err(source.error(
            token.start,
            format!("reserved shader name `{}`", token.text),
        ));
    }
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let ticks = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let serial = NEXT.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "hue-shader-modules-{}-{ticks}-{serial}",
                std::process::id()
            ));
            fs::create_dir(&root).unwrap();
            Self(root)
        }

        fn write(&self, file: &str, contents: &str) {
            let path = self.0.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }

        fn compose(&self) -> Result<Source, ShaderError> {
            compose(&self.0.join("root.huesl"), &self.0)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn builtins_share_namespaces_and_fold_in_a_consumer() {
        let fixture = Fixture::new();
        fixture.write(
            "root.huesl",
            r#"
use std::color::{srgb_to_linear, grade, reinhard};
use std::math::{remap};
use std::lighting::{lambert, fresnel, brdf_ggx};
use std::noise::{hash_u32, simplex, fbm};
use std::normal::{encode_octahedral, decode_octahedral};
use std::sdf::{circle, rounded_box, coverage};
use std::texture::{atlas_uv};
use std::easing::{ease_smooth};
const value = ease_smooth(0.5);
@vertex fn vs() -> @builtin(position) vec4f { return vec4f(0.0); }
@fragment fn fs(@builtin(position) p: vec4f) -> @location(0) vec4f {
    return vec4f(srgb_to_linear(vec3f(value + fbm(p.xy))), 1.0);
}
"#,
        );
        super::super::compile_source(fixture.compose().unwrap()).unwrap();
        fixture.write("root.huesl", "use std::unknown::{value};");
        assert!(
            fixture
                .compose()
                .unwrap_err()
                .message
                .contains("unknown standard shader")
        );
    }

    #[test]
    fn named_imports_keep_private_names_distinct_in_a_diamond() {
        let fixture = Fixture::new();
        fixture.write(
            "root.huesl",
            r#"
use "left.huesl"::{transform as left};
use "./right.huesl"::{transform as right};
const position = 2.0;
struct Output { @builtin(position) position: vec4f }
@vertex fn vertex() -> Output {
    let result = left() + right();
    let output = Output(vec4f(result, position, 0.0, 1.0));
    return Output(output.position);
}
"#,
        );
        fixture.write(
            "left.huesl",
            r#"
use "shared.huesl"::{value};
const private = 1.0;
pub fn transform() -> f32 { return value + private; }
"#,
        );
        fixture.write(
            "right.huesl",
            r#"
use "./shared.huesl"::{value};
const private = 2.0;
pub fn transform() -> f32 { return value * private; }
"#,
        );
        fixture.write("shared.huesl", "pub const value = 0.5;");
        let combined = fixture.compose().unwrap();
        let module = naga::front::wgsl::parse_str(&combined.text)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&combined.text)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
        assert_eq!(module.entry_points.len(), 1);
        assert_eq!(module.functions.len(), 2);
        assert_eq!(combined.text.matches("const ").count(), 4);
    }

    #[test]
    fn nested_packages_report_the_import_site() {
        let fixture = Fixture::new();
        fixture.write("root.huesl", "\nuse \"nested/lib.huesl\"::{value};\n");
        fixture.write("nested/hue.toml", "");
        fixture.write("nested/lib.huesl", "pub const value = 1;");
        let error = fixture.compose().unwrap_err();
        assert!(error.path.ends_with("root.huesl"));
        assert!(error.message.contains("crosses the package boundary"));
    }

    #[test]
    fn a_helper_cannot_capture_an_unimported_root_name() {
        let fixture = Fixture::new();
        fixture.write(
            "root.huesl",
            r#"use "lib.huesl"::{color}; const value = 0.5; fn shade() -> f32 { return color(); }"#,
        );
        fixture.write("lib.huesl", "pub fn color() -> f32 { return value; }");
        let combined = fixture.compose().unwrap();
        let error = naga::front::wgsl::parse_str(&combined.text).unwrap_err();
        let (span, _) = error.labels().next().unwrap();
        let location = combined.error(span.to_range().unwrap().start, error.message());
        assert!(location.path.ends_with("lib.huesl"));
        assert_eq!(location.offset, "pub fn color() -> f32 { return ".len());
    }
}
