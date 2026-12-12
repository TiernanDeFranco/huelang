use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::diag::{Diagnostic, Related, Sources, Span};
use crate::syntax::{
    self, Attribute, Directive, ExprKind, Function, ImplDecl, Item, ItemKind, MacroDecl, Module,
    ProceduralMacro, TraitDecl,
};
use crate::traits;

mod staging;

#[derive(Debug, Clone)]
pub struct FunctionEntry {
    pub module: usize,
    pub function: Function,
    pub span: Span,
    pub public: bool,
    pub trait_contract: Option<Span>,
}

#[derive(Debug)]
pub struct ModuleInfo {
    pub name: String,
    pub path: PathBuf,
    pub parent: Option<usize>,
    root: usize,
    pub file: usize,
    names: BTreeMap<String, Binding>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyKind {
    Containment,
    Import,
}

#[derive(Debug, Clone, Copy)]
pub struct Dependency {
    pub from: usize,
    pub to: usize,
    pub kind: DependencyKind,
    pub span: Span,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    #[default]
    Hosted,
    Freestanding,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllocatorSelection {
    pub path: Vec<String>,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandardItem {
    Opaque,
    Syntax,
}

#[derive(Debug, Default)]
pub struct Project {
    pub modules: Vec<ModuleInfo>,
    pub functions: Vec<FunctionEntry>,
    pub dependencies: Vec<Dependency>,
    pub lex_time: Duration,
    pub parse_time: Duration,
    pub resolution_time: Duration,
    pub load_time: Duration,
    pub std_discovery_time: Duration,
    pub parse_cache_hits: usize,
    pub parse_cache_misses: usize,
    pub expansion_cache_hits: usize,
    pub expansion_cache_misses: usize,
    pub expansions: Vec<ExpansionRecord>,
    pub target: TargetKind,
    pub allocator: Option<AllocatorSelection>,
    pub std_root: Option<usize>,
    syntax_module: Option<usize>,
    os_module: Option<usize>,
    traits: Vec<TraitEntry>,
    macros: Vec<MacroEntry>,
    trait_methods: BTreeMap<(usize, String), Vec<TraitMethod>>,
    imports: Vec<Import>,
    imported: Vec<Result<Target, String>>,
}

#[derive(Debug, Clone, Copy)]
enum Target {
    Function(usize),
    Module(usize),
    Trait(usize),
    Macro(usize),
    Standard(StandardItem, usize),
}

#[derive(Debug, serde::Serialize)]
pub struct ExpansionRecord {
    pub name: String,
    pub invocation: Span,
    pub definition: Span,
    pub generated_file: usize,
}

#[derive(Debug, Clone)]
struct MacroEntry {
    module: usize,
    span: Span,
    kind: MacroKind,
}

#[derive(Debug, Clone)]
enum MacroKind {
    Pattern(std::sync::Arc<MacroDecl>),
    Procedural(std::sync::Arc<ProceduralMacro>),
}

fn reserved_directive(name: &str) -> bool {
    matches!(
        name,
        "requires" | "ensures" | "assert" | "invariant" | "target" | "allocator" | "derive"
    )
}

#[derive(Debug)]
struct TraitEntry {
    module: usize,
    declaration: TraitDecl,
    span: Span,
    public: bool,
}

#[derive(Debug)]
struct TraitMethod {
    function: usize,
    target_name: Option<String>,
}

#[derive(Debug, Clone, Copy)]
enum Symbol {
    Definition(Target),
    Import(usize),
}

#[derive(Debug, Clone, Copy)]
struct Binding {
    symbol: Symbol,
    public: bool,
    span: Span,
}

#[derive(Debug)]
struct Import {
    module: usize,
    public: bool,
    path: Vec<String>,
    span: Span,
}

impl Project {
    pub fn lookup_function(&self, module: usize, path: &[String]) -> Result<usize, String> {
        let (target, _) = match self.lookup(module, path) {
            Ok(target) => target,
            Err(error) => return self.lookup_trait_method(module, path).unwrap_or(Err(error)),
        };
        match target {
            Target::Function(index) => Ok(index),
            Target::Module(_) => Err(format!(
                "'{}' names a module, which cannot be called",
                path.join("::")
            )),
            Target::Trait(_) => Err(format!(
                "'{}' names a trait; choose a method",
                path.join("::")
            )),
            Target::Macro(_) => Err(format!(
                "'{}' names a macro; invoke it with #",
                path.join("::")
            )),
            Target::Standard(..) => Err(format!(
                "'{}' names a standard-library design item, which cannot be called",
                path.join("::")
            )),
        }
    }

    pub fn lookup_standard(&self, module: usize, path: &[String]) -> Option<StandardItem> {
        match self.lookup(module, path).ok()? {
            (Target::Standard(item, _), _) => Some(item),
            _ => None,
        }
    }

    pub fn is_std_module(&self, module: usize) -> bool {
        self.std_root == Some(self.modules[module].root)
    }

    fn lookup(&self, module: usize, path: &[String]) -> Result<(Target, bool), String> {
        self.resolve_path(module, path, |import| self.imported[import].clone())
    }

    fn lookup_trait_method(&self, module: usize, path: &[String]) -> Option<Result<usize, String>> {
        let (method, prefix) = path.split_last()?;
        if prefix.is_empty() || self.traits.is_empty() {
            return None;
        }
        let (trait_id, target_name) =
            if let Ok((Target::Trait(trait_id), _)) = self.lookup(module, prefix) {
                (trait_id, None)
            } else {
                let (target, trait_path) = prefix.split_last()?;
                if trait_path.is_empty() {
                    return None;
                }
                let (Target::Trait(trait_id), _) = self.lookup(module, trait_path).ok()? else {
                    return None;
                };
                (trait_id, Some(target.as_str()))
            };
        let target_name = target_name.map(traits::canonical_name);
        let mut candidates = self
            .trait_methods
            .get(&(trait_id, method.clone()))
            .into_iter()
            .flatten()
            .filter(|entry| target_name.is_none() || entry.target_name.as_deref() == target_name);
        let Some(first) = candidates.next() else {
            return Some(Err(format!(
                "'{}' has no supported concrete implementation",
                path.join("::")
            )));
        };
        if candidates.next().is_some() {
            return Some(Err(format!(
                "'{}' matches more than one implementation; select one with Trait::Type::method for named concrete targets",
                path.join("::")
            )));
        }
        Some(Ok(first.function))
    }

    pub fn qualified_module(&self, mut module: usize) -> String {
        let mut names = Vec::new();
        loop {
            let entry = &self.modules[module];
            names.push(entry.name.as_str());
            match entry.parent {
                Some(parent) => module = parent,
                None => break,
            }
        }
        names.reverse();
        names.join("::")
    }

    fn can_access(&self, mut from: usize, owner: usize) -> bool {
        loop {
            if from == owner {
                return true;
            }
            match self.modules[from].parent {
                Some(parent) => from = parent,
                None => return false,
            }
        }
    }

    fn resolve_path(
        &self,
        from: usize,
        path: &[String],
        mut import: impl FnMut(usize) -> Result<Target, String>,
    ) -> Result<(Target, bool), String> {
        let mut current = from;
        let mut components = path.iter().peekable();
        match components.peek().map(|part| part.as_str()) {
            Some("std") => {
                components.next();
                if let Some(module) = self.std_root {
                    if components.peek().is_none() {
                        return Ok((Target::Module(module), true));
                    }
                    current = module;
                } else {
                    return Err("standard-library source was not loaded".into());
                }
            }
            Some("crate" | "self") => {
                if components.next().is_some_and(|part| part == "crate") {
                    current = self.modules[from].root;
                }
            }
            Some("super") => {
                while components
                    .peek()
                    .is_some_and(|part| part.as_str() == "super")
                {
                    components.next();
                    current = self.modules[current].parent.ok_or_else(|| {
                        format!("'{}' goes above the root module", path.join("::"))
                    })?;
                }
            }
            _ => {}
        }

        while let Some(component) = components.next() {
            let binding = self.modules[current].names.get(component).ok_or_else(|| {
                if Some(current) == self.os_module {
                    format!("operating-system service 'std::os::{component}' is not implemented by this frontend")
                } else {
                    format!(
                        "no item '{component}' in module '{}'",
                        self.qualified_module(current)
                    )
                }
            })?;
            if !binding.public && !self.can_access(from, current) {
                return Err(format!(
                    "'{}::{component}' is private",
                    self.qualified_module(current)
                ));
            }
            let target = match binding.symbol {
                Symbol::Definition(target) => target,
                Symbol::Import(index) => import(index)?,
            };
            if matches!(target, Target::Module(module) if Some(module) == self.os_module)
                && self.target == TargetKind::Freestanding
            {
                return Err("'std::os' requires a hosted target; freestanding projects have no operating-system capability".into());
            }
            if components.peek().is_none() {
                return Ok((target, binding.public));
            }
            match target {
                Target::Module(index) => current = index,
                Target::Function(_) => {
                    return Err(format!(
                        "'{component}' is a function, so it has no nested items"
                    ));
                }
                Target::Trait(_) | Target::Macro(_) | Target::Standard(..) => {
                    return Err(format!(
                        "'{component}' has no importable nested items in this frontend"
                    ));
                }
            }
        }
        Err(format!("'{}' must name an item", path.join("::")))
    }
}

#[derive(Default)]
pub struct ParseCache {
    files: HashMap<PathBuf, CachedSyntax>,
    expansions: staging::ExpansionCache,
}

struct CachedSyntax {
    file: usize,
    text: String,
    body: Module,
    has_staging: bool,
    std_use: Option<Span>,
    diagnostics: Vec<Diagnostic>,
}

pub fn load(path: &Path, sources: &mut Sources) -> (Project, Vec<Diagnostic>) {
    load_project(path, sources, None)
}

pub fn load_cached(
    path: &Path,
    sources: &mut Sources,
    cache: &mut ParseCache,
) -> (Project, Vec<Diagnostic>) {
    load_project(path, sources, Some(cache))
}

fn load_project(
    path: &Path,
    sources: &mut Sources,
    cache: Option<&mut ParseCache>,
) -> (Project, Vec<Diagnostic>) {
    let start = Instant::now();
    let mut loader = Loader {
        project: Project::default(),
        diagnostics: Vec::new(),
        files: HashMap::new(),
        sources,
        cache,
        target_directive: None,
        impls: Vec::new(),
        attributes: Vec::new(),
        needs_staging: false,
        std_use: None,
        syntax_globs: Vec::new(),
    };
    let entry_start = Instant::now();
    let entry = entry_path(path);
    loader.project.load_time += entry_start.elapsed();
    match entry {
        Ok(path) => {
            let dir = path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            let module = loader.add_module("crate".into(), path, None);
            loader.read_module(module, &dir, None);
            if loader.project.std_root.is_none()
                && let Some(span) = loader.std_use
            {
                loader.load_standard_library(span);
            }
            loader.resolve_syntax_globs();
            loader.resolve_imports();
            staging::expand_project(&mut loader);
            for declaration in &loader.project.traits {
                traits::validate_declaration(
                    &declaration.declaration,
                    declaration.span,
                    &mut loader.diagnostics,
                );
            }
            loader.resolve_impls();
        }
        Err(message) => {
            let file = loader.sources.add(path.to_path_buf(), String::new());
            loader.diagnostics.push(Diagnostic::error(
                "HUE-R001",
                message,
                Span {
                    file,
                    start: 0,
                    end: 0,
                },
            ));
        }
    }
    if let Some(cache) = &mut loader.cache {
        cache
            .files
            .retain(|path, _| loader.files.contains_key(path));
    }
    let project = &mut loader.project;
    project.resolution_time = start
        .elapsed()
        .saturating_sub(project.lex_time)
        .saturating_sub(project.parse_time)
        .saturating_sub(project.load_time);
    (loader.project, loader.diagnostics)
}

fn entry_path(path: &Path) -> Result<PathBuf, String> {
    if !path.is_dir() {
        return Ok(path.to_path_buf());
    }
    let main = path.join("main.hue");
    let nested = path.join("src").join("main.hue");
    match (main.is_file(), nested.is_file()) {
        (true, false) => Ok(main),
        (false, true) => Ok(nested),
        (true, true) => Err(format!(
            "project '{}' has both main.hue and src/main.hue; choose an entry file",
            path.display()
        )),
        (false, false) => Err(format!(
            "project '{}' needs main.hue or src/main.hue",
            path.display()
        )),
    }
}

fn standard_entry() -> Result<PathBuf, String> {
    if let Some(override_path) = std::env::var_os("HUE_STD_PATH") {
        let path = PathBuf::from(override_path);
        if !path.is_absolute() {
            return Err(
                "HUE_STD_PATH must name an absolute standard-library entry file or directory"
                    .into(),
            );
        }
        return standard_override_entry(&path);
    }
    let installed = std::env::current_exe()
        .ok()
        .into_iter()
        .flat_map(|executable| {
            let directory = executable.parent().map(Path::to_path_buf);
            [
                directory
                    .as_ref()
                    .map(|directory| directory.join("std/src/lib.hue")),
                directory
                    .as_ref()
                    .and_then(|directory| directory.parent())
                    .map(|parent| parent.join("std/src/lib.hue")),
            ]
            .into_iter()
            .flatten()
        });
    installed.chain([Path::new(env!("CARGO_MANIFEST_DIR")).join("std/src/lib.hue")])
        .find(|entry| entry.is_file())
        .ok_or_else(|| "cannot find std/src/lib.hue beside the compiler or under its build source root; set HUE_STD_PATH to the standard-library source directory".into())
}

fn standard_override_entry(path: &Path) -> Result<PathBuf, String> {
    if path.is_file() {
        return Ok(path.to_owned());
    }
    let flat = path.join("lib.hue");
    let nested = path.join("src/lib.hue");
    match (flat.is_file(), nested.is_file()) {
        (true, false) => Ok(flat),
        (false, true) => Ok(nested),
        (true, true) => Err(format!(
            "HUE_STD_PATH '{}' has both lib.hue and src/lib.hue; select one entry file",
            path.display()
        )),
        (false, false) => Err(format!(
            "HUE_STD_PATH '{}' has no standard-library source entry",
            path.display()
        )),
    }
}

struct Loader<'a> {
    project: Project,
    diagnostics: Vec<Diagnostic>,
    files: HashMap<PathBuf, usize>,
    sources: &'a mut Sources,
    cache: Option<&'a mut ParseCache>,
    target_directive: Option<Span>,
    impls: Vec<(usize, Span, ImplDecl)>,
    attributes: Vec<(usize, Attribute)>,
    needs_staging: bool,
    std_use: Option<Span>,
    syntax_globs: Vec<(usize, bool, Span)>,
}

impl Loader<'_> {
    fn load_standard_library(&mut self, span: Span) {
        let lookup_start = Instant::now();
        let selected = standard_entry();
        let lookup_time = lookup_start.elapsed();
        self.project.load_time += lookup_time;
        self.project.std_discovery_time += lookup_time;
        let path = match selected {
            Ok(path) => path,
            Err(message) => {
                self.diagnostics
                    .push(Diagnostic::error("HUE-R011", message, span));
                return;
            }
        };
        let dir = path
            .parent()
            .expect("absolute standard-library path")
            .to_path_buf();
        let library = self.add_module("std".into(), path, None);
        self.project.std_root = Some(library);
        self.project.modules[0].names.insert(
            "std".into(),
            Binding {
                symbol: Symbol::Definition(Target::Module(library)),
                public: true,
                span,
            },
        );
        self.read_module(library, &dir, Some(span));
    }

    fn resolve_syntax_globs(&mut self) {
        let requests = std::mem::take(&mut self.syntax_globs);
        if requests.is_empty() {
            return;
        }
        let names = self
            .project
            .syntax_module
            .filter(|_| {
                self.project.std_root.is_some_and(|root| {
                    self.project.modules[root]
                        .names
                        .get("syntax")
                        .is_some_and(|binding| binding.public)
                })
            })
            .map(|module| {
                self.project.modules[module]
                    .names
                    .iter()
                    .filter(|(_, binding)| binding.public)
                    .map(|(name, _)| name.to_owned())
                    .collect::<Vec<_>>()
            });
        for (module, public, span) in requests {
            let Some(names) = &names else {
                self.diagnostics.push(Diagnostic::error("HUE-R004", "cannot import 'std::syntax::*': no public syntax module in the standard library", span));
                continue;
            };
            for name in names {
                if self.insert_name(
                    module,
                    name,
                    span,
                    Symbol::Import(self.project.imports.len()),
                    public,
                ) {
                    self.project.imports.push(Import {
                        module,
                        public,
                        path: vec!["std".into(), "syntax".into(), name.clone()],
                        span,
                    });
                }
            }
        }
    }

    fn record_load(&mut self, module: usize, elapsed: Duration) {
        self.project.load_time += elapsed;
        if self.project.is_std_module(module) {
            self.project.std_discovery_time += elapsed;
        }
    }

    fn add_module(&mut self, name: String, path: PathBuf, parent: Option<usize>) -> usize {
        let id = self.project.modules.len();
        let root = parent.map_or(id, |parent| self.project.modules[parent].root);
        if parent.is_some() && parent == self.project.std_root {
            match name.as_str() {
                "os" => self.project.os_module = Some(id),
                "syntax" => self.project.syntax_module = Some(id),
                _ => {}
            }
        }
        self.project.modules.push(ModuleInfo {
            name,
            path,
            parent,
            root,
            file: 0,
            names: BTreeMap::new(),
        });
        id
    }

    fn read_module(&mut self, module: usize, dir: &Path, declaration: Option<Span>) {
        let path = self.project.modules[module].path.clone();
        let load_start = Instant::now();
        let canonical = fs::canonicalize(&path);
        self.record_load(module, load_start.elapsed());
        let canonical = match canonical {
            Ok(canonical) => canonical,
            Err(error) => {
                self.file_error(&path, declaration, error);
                return;
            }
        };
        if module == 0 && path.file_name().is_some_and(|name| name == "lib.hue") {
            let discovery = Instant::now();
            if standard_entry()
                .ok()
                .and_then(|entry| fs::canonicalize(entry).ok())
                .as_ref()
                == Some(&canonical)
            {
                self.project.std_root = Some(module);
                self.project.modules[module].name = "std".into();
            }
            self.record_load(module, discovery.elapsed());
        }
        if let Some(previous) = self.files.get(&canonical) {
            let name = self.project.qualified_module(*previous);
            let span = declaration.unwrap_or_else(|| self.empty_file_span(&path));
            self.diagnostics.push(Diagnostic::error(
                "HUE-R002",
                format!(
                    "source '{}' is already loaded as module '{name}'",
                    path.display()
                ),
                span,
            ));
            return;
        }
        let load_start = Instant::now();
        let text = fs::read_to_string(&path);
        self.record_load(module, load_start.elapsed());
        let text = match text {
            Ok(text) => text,
            Err(error) => {
                self.file_error(&path, declaration, error);
                return;
            }
        };
        let file = self.sources.add(path, text);
        self.project.modules[module].file = file;
        let body = self.source_syntax(file, &canonical);
        self.files.insert(canonical, module);
        self.discover(module, dir, body);
    }

    fn source_syntax(&mut self, file: usize, path: &Path) -> Module {
        let text = &self.sources.files[file].text;
        if let Some(entry) = self.cache.as_ref().and_then(|cache| cache.files.get(path))
            && entry.file == file
            && entry.text == *text
        {
            self.project.parse_cache_hits += 1;
            self.needs_staging |= entry.has_staging;
            self.std_use = self.std_use.or(entry.std_use);
            self.diagnostics.extend(entry.diagnostics.iter().cloned());
            return entry.body.clone();
        }

        self.project.parse_cache_misses += 1;
        // A byte prefilter is conservative. Files without either spelling
        // cannot contain staged invocations or quotations.
        let has_staging = text.as_bytes().contains(&b'#') || text.contains("quote");
        self.needs_staging |= has_staging;
        let lex = Instant::now();
        let (tokens, mut diagnostics) = syntax::lex(file, text);
        let std_use = if text.contains("std") {
            tokens
                .iter()
                .find(|token| {
                    token.kind == syntax::TokenKind::Ident
                        && &text[token.span.start..token.span.end] == "std"
                })
                .map(|token| token.span)
        } else {
            None
        };
        self.std_use = self.std_use.or(std_use);
        self.project.lex_time += lex.elapsed();
        let parse = Instant::now();
        let (body, parse_diagnostics) = syntax::parse_tokens(&tokens, text);
        self.project.parse_time += parse.elapsed();
        diagnostics.extend(parse_diagnostics);
        if let Some(cache) = &mut self.cache {
            cache.files.insert(
                path.to_owned(),
                CachedSyntax {
                    file,
                    text: text.clone(),
                    body: body.clone(),
                    has_staging,
                    std_use,
                    diagnostics: diagnostics.clone(),
                },
            );
        }
        self.diagnostics.extend(diagnostics);
        body
    }

    fn empty_file_span(&mut self, path: &Path) -> Span {
        let file = self.sources.add(path.to_owned(), String::new());
        Span {
            file,
            start: 0,
            end: 0,
        }
    }

    fn file_error(&mut self, path: &Path, declaration: Option<Span>, error: std::io::Error) {
        let span = declaration.unwrap_or_else(|| self.empty_file_span(path));
        self.diagnostics.push(Diagnostic::error(
            "HUE-R001",
            format!("cannot read source '{}': {error}", path.display()),
            span,
        ));
    }

    fn discover(&mut self, module: usize, dir: &Path, body: Module) {
        for Item { public, kind, span } in body.items {
            match kind {
                ItemKind::Function(function) => {
                    if self.insert_name(
                        module,
                        &function.name,
                        span,
                        Symbol::Definition(Target::Function(self.project.functions.len())),
                        public,
                    ) {
                        self.project.functions.push(FunctionEntry {
                            module,
                            function,
                            span,
                            public,
                            trait_contract: None,
                        });
                    }
                }
                ItemKind::Use { path, alias } => {
                    if path.last().is_some_and(|name| name == "*") {
                        if path.as_slice() == ["std", "syntax", "*"] && alias.is_none() {
                            self.syntax_globs.push((module, public, span));
                        } else {
                            self.diagnostics.push(Diagnostic::error(
                                "HUE-X010",
                                "glob imports are supported only for std::syntax::*",
                                span,
                            ));
                        }
                        continue;
                    }
                    let Some(name) = alias.as_ref().or_else(|| path.last()) else {
                        continue;
                    };
                    if self.insert_name(
                        module,
                        name,
                        span,
                        Symbol::Import(self.project.imports.len()),
                        public,
                    ) {
                        self.project.imports.push(Import {
                            module,
                            public,
                            path,
                            span,
                        });
                    }
                }
                ItemKind::Module { name, body } => {
                    let child = self.project.modules.len();
                    if self.insert_name(
                        module,
                        &name,
                        span,
                        Symbol::Definition(Target::Module(child)),
                        public,
                    ) {
                        self.discover_child(module, dir, name, body, span);
                    }
                }
                ItemKind::Directive(directive) => self.project_directive(module, public, directive),
                ItemKind::Trait(declaration) => {
                    if self.insert_name(
                        module,
                        &declaration.name,
                        span,
                        Symbol::Definition(Target::Trait(self.project.traits.len())),
                        public,
                    ) {
                        self.project.traits.push(TraitEntry {
                            module,
                            declaration,
                            span,
                            public,
                        });
                    }
                }
                ItemKind::Macro(declaration) => {
                    let name = declaration.name.clone();
                    self.add_macro(
                        module,
                        &name,
                        public,
                        span,
                        MacroKind::Pattern(std::sync::Arc::new(declaration)),
                    );
                }
                ItemKind::MacroFunction(declaration) => {
                    let name = declaration.name.clone();
                    self.add_macro(
                        module,
                        &name,
                        public,
                        span,
                        MacroKind::Procedural(std::sync::Arc::new(declaration)),
                    );
                }
                ItemKind::Struct(declaration) if self.project.is_std_module(module) => {
                    let marker = if Some(module) == self.project.syntax_module {
                        StandardItem::Syntax
                    } else {
                        StandardItem::Opaque
                    };
                    self.insert_name(
                        module,
                        &declaration.name,
                        span,
                        Symbol::Definition(Target::Standard(marker, module)),
                        public,
                    );
                }
                ItemKind::Struct(_) => self.diagnostics.push(Diagnostic::error(
                    "HUE-X010",
                    "struct declarations parse, but record type lowering is planned",
                    span,
                )),
                ItemKind::Attributed { attributes, item } => {
                    self.attributes
                        .extend(attributes.into_iter().map(|attribute| (module, attribute)));
                    self.discover(module, dir, Module { items: vec![*item] });
                }
                ItemKind::Impl(declaration) => {
                    if public {
                        self.diagnostics.push(Diagnostic::error(
                            "HUE-R009",
                            "an implementation inherits the trait's visibility",
                            span,
                        ));
                    }
                    self.impls.push((module, span, declaration));
                }
            }
        }
    }

    fn add_macro(&mut self, module: usize, name: &str, public: bool, span: Span, kind: MacroKind) {
        if reserved_directive(name) {
            self.diagnostics.push(Diagnostic::error(
                "HUE-X009",
                format!("'{name}' is reserved for a compiler directive"),
                span,
            ));
            return;
        }
        if self.insert_name(
            module,
            name,
            span,
            Symbol::Definition(Target::Macro(self.project.macros.len())),
            public,
        ) {
            self.project.macros.push(MacroEntry { module, span, kind });
        }
    }

    fn project_directive(&mut self, module: usize, public: bool, directive: Directive) {
        let Directive {
            name,
            argument,
            span,
        } = directive;
        if !matches!(name.as_str(), "allocator" | "target") {
            let message = if matches!(
                name.as_str(),
                "requires" | "ensures" | "assert" | "invariant"
            ) {
                format!("compiler directive '[#{name}: {{ ... }}]' is misplaced")
            } else {
                format!("unknown directive '[#{name}: {{ ... }}]'; macro attributes are planned")
            };
            self.diagnostics
                .push(Diagnostic::error("HUE-R006", message, span));
            return;
        }
        if module != 0 || public {
            self.diagnostics.push(Diagnostic::error(
                "HUE-R006",
                format!("'#{name}' belongs at the project root and has no visibility modifier"),
                span,
            ));
            return;
        }
        match name.as_str() {
            "allocator" => {
                if let Some(previous) = &self.project.allocator {
                    self.duplicate_directive(&name, previous.span, span);
                    return;
                }
                let ExprKind::Path(path) = argument.kind else {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R008",
                        "'#allocator' expects an allocator type path",
                        argument.span,
                    ));
                    return;
                };
                self.project.allocator = Some(AllocatorSelection { path, span });
            }
            "target" => {
                if let Some(previous) = self.target_directive {
                    self.duplicate_directive(&name, previous, span);
                    return;
                }
                let target = match &argument.kind {
                    ExprKind::Path(path) if path.as_slice() == ["hosted"] => TargetKind::Hosted,
                    ExprKind::Path(path) if path.as_slice() == ["freestanding"] => {
                        TargetKind::Freestanding
                    }
                    _ => {
                        self.diagnostics.push(Diagnostic::error(
                            "HUE-R008",
                            "'#target' expects hosted or freestanding",
                            argument.span,
                        ));
                        return;
                    }
                };
                self.target_directive = Some(span);
                self.project.target = target;
            }
            _ => unreachable!(),
        }
    }

    fn duplicate_directive(&mut self, name: &str, previous: Span, duplicate: Span) {
        let mut diagnostic = Diagnostic::error(
            "HUE-R007",
            format!("the project has more than one '#{name}' selection"),
            duplicate,
        );
        diagnostic.related.push(Related {
            span: previous,
            message: "first selection".into(),
        });
        diagnostic
            .help
            .push("Keep one selection in the root project.".into());
        self.diagnostics.push(diagnostic);
    }

    fn resolve_impls(&mut self) {
        let mut implemented = BTreeMap::new();
        for (module, span, implementation) in std::mem::take(&mut self.impls) {
            let Some((trait_path, args)) = traits::trait_reference(&implementation.trait_ty) else {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "an implementation needs a trait name",
                    implementation.trait_ty.span,
                ));
                continue;
            };
            let trait_id = match self.project.lookup(module, trait_path) {
                Ok((Target::Trait(id), _)) => id,
                Ok((Target::Standard(..), _)) => {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R009",
                        "standard-library trait implementations need the future library interface",
                        implementation.trait_ty.span,
                    ));
                    continue;
                }
                Ok(_) => {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R009",
                        format!("'{}' is not a trait", trait_path.join("::")),
                        implementation.trait_ty.span,
                    ));
                    continue;
                }
                Err(message) => {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R009",
                        message,
                        implementation.trait_ty.span,
                    ));
                    continue;
                }
            };
            let trait_entry = &self.project.traits[trait_id];
            let Some(target_key) = traits::concrete_type_key(&implementation.target) else {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "implementation targets require a supported concrete type",
                    implementation.target.span,
                ));
                continue;
            };
            let key = (trait_id, target_key.clone());
            if let Some(&previous) = implemented.get(&key) {
                let mut diagnostic = Diagnostic::error(
                    "HUE-R009",
                    format!(
                        "overlapping implementation of '{}' for {target_key}",
                        trait_entry.declaration.name
                    ),
                    span,
                );
                diagnostic.related.push(Related {
                    span: previous,
                    message: "first implementation".into(),
                });
                self.diagnostics.push(diagnostic);
                continue;
            }
            implemented.insert(key, span);
            let functions = traits::instantiate(
                &trait_entry.declaration,
                trait_entry.span,
                &implementation,
                args,
                span,
                &mut self.diagnostics,
            );
            for (name, mut function, span, trait_contract) in functions {
                function.name = format!("{}::{target_key}::{name}", trait_entry.declaration.name);
                let id = self.project.functions.len();
                self.project.functions.push(FunctionEntry {
                    module,
                    function,
                    span,
                    public: trait_entry.public,
                    trait_contract: Some(trait_contract),
                });
                self.project
                    .trait_methods
                    .entry((trait_id, name))
                    .or_default()
                    .push(TraitMethod {
                        function: id,
                        target_name: traits::is_named_concrete(&target_key)
                            .then(|| target_key.clone()),
                    });
            }
        }
    }

    fn insert_name(
        &mut self,
        module: usize,
        name: &str,
        span: Span,
        symbol: Symbol,
        public: bool,
    ) -> bool {
        if matches!(name, "crate" | "self" | "super" | "std") {
            self.diagnostics.push(Diagnostic::error(
                "HUE-R003",
                format!("'{name}' is reserved for module paths"),
                span,
            ));
            return false;
        }
        let names = &mut self.project.modules[module].names;
        match names.entry(name.to_owned()) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(Binding {
                    symbol,
                    public,
                    span,
                });
                true
            }
            std::collections::btree_map::Entry::Occupied(entry) => {
                let mut diagnostic = Diagnostic::error(
                    "HUE-R003",
                    format!("'{name}' is already defined in this module"),
                    span,
                );
                diagnostic.related.push(Related {
                    span: entry.get().span,
                    message: format!("'{name}' first defined here"),
                });
                self.diagnostics.push(diagnostic);
                false
            }
        }
    }

    fn discover_child(
        &mut self,
        parent: usize,
        dir: &Path,
        name: String,
        body: Option<Module>,
        span: Span,
    ) {
        let child_dir = dir.join(&name);
        let enclosing = &self.project.modules[parent];
        let enclosing_file = enclosing.file;
        let path = if body.is_some() {
            enclosing.path.clone()
        } else {
            let flat = dir.join(format!("{name}.hue"));
            let folder = child_dir.join("mod.hue");
            let discovery = Instant::now();
            let present = (flat.is_file(), folder.is_file());
            self.record_load(parent, discovery.elapsed());
            match present {
                (true, false) => flat,
                (false, true) => folder,
                (true, true) => {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R001",
                        format!(
                            "module '{name}' has two sources: '{}' and '{}'",
                            flat.display(),
                            folder.display()
                        ),
                        span,
                    ));
                    // Reserve the namespace index for the invalid declaration.
                    self.add_module(name, flat, Some(parent));
                    return;
                }
                (false, false) => {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R001",
                        format!(
                            "module '{name}' needs '{}' or '{}'",
                            flat.display(),
                            folder.display()
                        ),
                        span,
                    ));
                    self.add_module(name, flat, Some(parent));
                    return;
                }
            }
        };
        let child = self.add_module(name, path, Some(parent));
        self.project.dependencies.push(Dependency {
            from: parent,
            to: child,
            kind: DependencyKind::Containment,
            span,
        });
        if let Some(body) = body {
            self.project.modules[child].file = enclosing_file;
            self.discover(child, &child_dir, body);
        } else {
            self.read_module(child, &child_dir, Some(span));
        }
    }

    fn resolve_imports(&mut self) {
        let count = self.project.imports.len();
        let mut state = vec![ImportState::Unvisited; count];
        let mut results = Vec::with_capacity(count);
        for index in 0..count {
            let import = &self.project.imports[index];
            let result = resolve_import(&self.project, &mut state, index);
            match &result {
                Ok(resolved) => {
                    let target_module = match resolved.target {
                        Target::Function(function) => Some(self.project.functions[function].module),
                        Target::Module(module) => Some(module),
                        Target::Trait(trait_id) => Some(self.project.traits[trait_id].module),
                        Target::Macro(macro_id) => Some(self.project.macros[macro_id].module),
                        Target::Standard(_, module) => Some(module),
                    };
                    let mut dependencies = resolved.via.clone();
                    dependencies.extend(target_module);
                    dependencies.sort_unstable();
                    dependencies.dedup();
                    for to in dependencies.into_iter().filter(|&to| to != import.module) {
                        self.project.dependencies.push(Dependency {
                            from: import.module,
                            to,
                            kind: DependencyKind::Import,
                            span: import.span,
                        });
                    }
                }
                Err(message) => self.diagnostics.push(Diagnostic::error(
                    "HUE-R004",
                    format!("cannot import '{}': {message}", import.path.join("::")),
                    import.span,
                )),
            }
            results.push(result.map(|resolved| resolved.target));
        }
        self.project.imported = results;
        self.check_import_cycles();
    }

    fn check_import_cycles(&mut self) {
        let mut edges = vec![Vec::new(); self.project.modules.len()];
        for dependency in &self.project.dependencies {
            if dependency.kind == DependencyKind::Import {
                edges[dependency.from].push((dependency.to, dependency.span));
            }
        }
        let mut seen = vec![false; edges.len()];
        let mut active = vec![None; edges.len()];
        for root in 0..edges.len() {
            if seen[root] {
                continue;
            }
            seen[root] = true;
            active[root] = Some(0);
            let mut stack = vec![(root, edges[root].iter(), None)];
            while let Some((module, children, _)) = stack.last_mut() {
                let Some(&(target, span)) = children.next() else {
                    active[*module] = None;
                    stack.pop();
                    continue;
                };
                if let Some(start) = active[target] {
                    let cycle = stack[start..]
                        .iter()
                        .map(|(module, _, _)| *module)
                        .chain(Some(target))
                        .map(|module| self.project.qualified_module(module))
                        .collect::<Vec<_>>()
                        .join(" -> ");
                    let mut diagnostic = Diagnostic::error(
                        "HUE-R005",
                        format!("module import cycle: {cycle}"),
                        span,
                    );
                    for (module, _, incoming) in &stack[start + 1..] {
                        if let Some(span) = incoming {
                            diagnostic.related.push(Related {
                                span: *span,
                                message: format!(
                                    "cycle imports from '{}' here",
                                    self.project.qualified_module(*module)
                                ),
                            });
                        }
                    }
                    self.diagnostics.push(diagnostic);
                } else if !seen[target] {
                    seen[target] = true;
                    active[target] = Some(stack.len());
                    stack.push((target, edges[target].iter(), Some(span)));
                }
            }
        }
    }
}

#[derive(Clone)]
struct ResolvedImport {
    target: Target,
    via: Vec<usize>,
}

#[derive(Clone)]
enum ImportState {
    Unvisited,
    Resolving,
    Finished(Result<ResolvedImport, String>),
}

fn resolve_import(
    project: &Project,
    state: &mut [ImportState],
    index: usize,
) -> Result<ResolvedImport, String> {
    let import = &project.imports[index];
    match &state[index] {
        ImportState::Unvisited => {}
        ImportState::Resolving => {
            return Err(format!("cyclic alias for '{}'", import.path.join("::")));
        }
        ImportState::Finished(result) => return result.clone(),
    }
    state[index] = ImportState::Resolving;
    let mut via = Vec::new();
    let result = project
        .resolve_path(import.module, &import.path, |dependency| {
            via.push(project.imports[dependency].module);
            resolve_import(project, state, dependency).map(|resolved| resolved.target)
        })
        .and_then(|(target, is_public)| {
            if import.public && !is_public {
                Err("a private item cannot be re-exported".into())
            } else {
                Ok(ResolvedImport { target, via })
            }
        });
    state[index] = ImportState::Finished(result.clone());
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("hue-resolve-{}-{nonce}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn write(&self, file: &str, text: &str) {
            fs::write(self.0.join(file), text).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            for file in ["main.hue", "first.hue", "second.hue"] {
                let _ = fs::remove_file(self.0.join(file));
            }
            let _ = fs::remove_dir(&self.0);
        }
    }

    fn check(
        fixture: &Fixture,
        cache: &mut ParseCache,
        hits: usize,
        misses: usize,
    ) -> (Project, Sources, Vec<Diagnostic>) {
        let mut sources = Sources::default();
        let (project, diagnostics) = load_cached(&fixture.0, &mut sources, cache);
        assert_eq!(project.parse_cache_hits, hits);
        assert_eq!(project.parse_cache_misses, misses);
        (project, sources, diagnostics)
    }

    #[test]
    fn parse_cache_reuses_exact_text_with_stable_file_ids() {
        let fixture = Fixture::new();
        fixture.write("main.hue", "mod first; mod second;");
        fixture.write("first.hue", "pub fn first() {}");
        fixture.write("second.hue", "pub fn earlier() {}");

        let mut cache = ParseCache::default();
        let (_, _, cold) = check(&fixture, &mut cache, 0, 3);
        assert!(cold.is_empty());
        let (_, _, warm) = check(&fixture, &mut cache, 3, 0);
        assert!(warm.is_empty());

        fixture.write("second.hue", "pub fn revised() {}");
        let (edited, _, errors) = check(&fixture, &mut cache, 2, 1);
        assert!(errors.is_empty());
        assert_eq!(edited.functions[1].function.name, "revised");
        assert_eq!(edited.functions[1].span.file, 2);

        fixture.write("main.hue", "mod second;");
        let (shifted, sources, errors) = check(&fixture, &mut cache, 0, 2);
        assert!(errors.is_empty());
        assert_eq!(shifted.functions[0].function.name, "revised");
        assert_eq!(shifted.functions[0].span.file, 1);
        assert_eq!(sources.files[1].path.file_name().unwrap(), "second.hue");
        assert_eq!(cache.files.len(), 2);
    }

    #[test]
    fn parse_cache_replays_and_rebases_lexer_diagnostics() {
        let fixture = Fixture::new();
        fixture.write("main.hue", "mod first; mod second;");
        fixture.write("first.hue", "pub fn clean() {}");
        fixture.write("second.hue", "` pub fn untidy() {}");

        let mut cache = ParseCache::default();
        let (_, _, cold) = check(&fixture, &mut cache, 0, 3);
        assert!(
            cold.iter()
                .any(|error| error.code == "HUE-L001" && error.span.file == 2)
        );
        let (_, _, warm) = check(&fixture, &mut cache, 3, 0);
        assert_eq!(warm, cold);

        fixture.write("main.hue", "mod second;");
        let (_, sources, shifted) = check(&fixture, &mut cache, 0, 2);
        let (_, fresh) = load(&fixture.0, &mut Sources::default());
        assert_eq!(shifted, fresh);
        let lexical = shifted
            .iter()
            .find(|error| error.code == "HUE-L001")
            .unwrap();
        assert_eq!(lexical.span.file, 1);
        assert_eq!(
            sources.files[lexical.span.file].path.file_name().unwrap(),
            "second.hue"
        );
    }

    #[test]
    fn loads_source_library_lazily_and_reuses_loaded_files() {
        let fixture = Fixture::new();
        fixture.write(
            "main.hue",
            r#"fn user_only() { let label = "std"; } // std"#,
        );
        let mut cache = ParseCache::default();
        let (project, errors) = load_cached(&fixture.0, &mut Sources::default(), &mut cache);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(project.std_root.is_none());
        assert_eq!(project.parse_cache_misses, 1);

        fixture.write("main.hue", "mod caller; fn user_only() {}");
        fixture.write("caller.hue", "use std::array::get_i32; use std::syntax::*;");
        let mut sources = Sources::default();
        let (project, errors) = load_cached(&fixture.0, &mut sources, &mut cache);
        assert!(errors.is_empty(), "{errors:?}");
        let library = project.std_root.expect("qualified import loads std");
        assert_ne!(library, 0);
        assert!(project.is_std_module(library));
        assert!(!project.is_std_module(1));
        assert!(project.std_discovery_time <= project.load_time);
        let imported = project.lookup_function(1, &["get_i32".into()]).unwrap();
        let entry = &project.functions[imported];
        assert!(sources.files[entry.span.file].path.ends_with("array.hue"));
        assert!(project.is_std_module(entry.module));
        assert_eq!(
            project.lookup_standard(1, &["ExprSyntax".into()]),
            Some(StandardItem::Syntax)
        );
        assert!(
            project
                .lookup_function(entry.module, &["crate".into(), "user_only".into()])
                .is_err()
        );
        assert!(
            project
                .lookup_function(
                    entry.module,
                    &["crate".into(), "array".into(), "get_i32".into()]
                )
                .is_ok()
        );

        let (warm, errors) = load_cached(&fixture.0, &mut Sources::default(), &mut cache);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(warm.std_root, project.std_root);
        assert_eq!(warm.parse_cache_misses, 0);
        assert_eq!(warm.parse_cache_hits, sources.files.len());
    }

    #[test]
    fn standard_override_requires_one_entry_in_the_selected_location() {
        let fixture = Fixture::new();
        assert!(standard_override_entry(&fixture.0).is_err());
        fixture.write("lib.hue", "");
        assert_eq!(
            standard_override_entry(&fixture.0).unwrap(),
            fixture.0.join("lib.hue")
        );
        fs::create_dir(fixture.0.join("src")).unwrap();
        fixture.write("src/lib.hue", "");
        assert!(
            standard_override_entry(&fixture.0)
                .unwrap_err()
                .contains("both")
        );
        assert_eq!(
            standard_override_entry(&fixture.0.join("src/lib.hue")).unwrap(),
            fixture.0.join("src/lib.hue")
        );
    }

    #[test]
    fn selects_a_root_allocator_and_resolves_standard_import_aliases() {
        let fixture = Fixture::new();
        fixture.write(
            "main.hue",
            r#"
                [#target: { freestanding }]
                [#allocator: { platform::RegionAllocator }]
                use std::memory::Allocator as Alloc;
                mod child {
                    use std::collections::Map;
                    use std::path::Path;
                }
            "#,
        );
        let (project, errors) = load(&fixture.0, &mut Sources::default());
        assert!(errors.is_empty(), "{errors:#?}");
        assert_eq!(project.target, TargetKind::Freestanding);
        assert_eq!(
            project.allocator.as_ref().unwrap().path,
            ["platform", "RegionAllocator"]
        );
        assert!(matches!(
            project.lookup(0, &["Alloc".into()]),
            Ok((Target::Trait(_), _))
        ));
        assert_eq!(
            project.lookup_standard(1, &["Map".into()]),
            Some(StandardItem::Opaque)
        );
        assert_eq!(
            project.lookup_standard(1, &["Path".into()]),
            Some(StandardItem::Opaque)
        );
    }

    #[test]
    fn rejects_project_directive_conflicts_and_reserved_shadowing() {
        let fixture = Fixture::new();
        fixture.write(
            "main.hue",
            r#"
                [#allocator: { First }]
                [#allocator: { Second }]
                mod child { [#target: { hosted }] }
                [#allocator_hint: { true }]
                mod std {}
            "#,
        );
        let (_, errors) = load(&fixture.0, &mut Sources::default());
        assert!(
            errors
                .iter()
                .any(|e| e.code == "HUE-R007" && e.related.len() == 1)
        );
        assert_eq!(errors.iter().filter(|e| e.code == "HUE-R006").count(), 1);
        assert!(errors.iter().any(|e| e.code == "HUE-X008"));
        assert!(errors.iter().any(|e| e.code == "HUE-R003"));
    }

    #[test]
    fn rejects_operating_system_capability_on_a_freestanding_target() {
        let fixture = Fixture::new();
        fixture.write(
            "main.hue",
            "[#target: { freestanding }] use std::os::Clock;",
        );
        let (_, errors) = load(&fixture.0, &mut Sources::default());
        assert!(
            errors.iter().any(|error| error.code == "HUE-R004"
                && error.message.contains("requires a hosted target"))
        );
    }

    #[test]
    fn registers_concrete_trait_methods_with_substituted_contracts() {
        let fixture = Fixture::new();
        fixture.write(
            "main.hue",
            r#"
                mod first;
                use first::Identity as Id;
                impl Id<i32> for i32 {
                    fn value(self, number: i32) -> i32 {
                        let typed: Self = number;
                        typed
                    }
                }
                fn main() -> i32 { Id::i32::value(0, 1) }
            "#,
        );
        fixture.write(
            "first.hue",
            r#"
                pub trait Identity<Output> {
                    [#requires: { value >= 0 }]
                    [#ensures: { result >= 0 }]
                    fn value(self, value: i32) -> Output;
                }
            "#,
        );
        let (project, errors) = load(&fixture.0, &mut Sources::default());
        assert!(errors.is_empty(), "{errors:#?}");
        let lookup = |name: &[&str]| {
            project.lookup_function(
                0,
                &name.iter().map(|part| (*part).into()).collect::<Vec<_>>(),
            )
        };
        let id = lookup(&["Id", "value"]).unwrap();
        assert_eq!(lookup(&["Id", "i32", "value"]), Ok(id));
        let entry = &project.functions[id];
        assert_eq!(entry.trait_contract.unwrap().file, 1);
        assert_eq!(entry.function.requires[0].span.file, 1);
        let ExprKind::Binary(_, left, _) = &entry.function.requires[0].kind else {
            panic!("expected renamed predicate")
        };
        assert_eq!(left.kind, ExprKind::Path(vec!["number".into()]));
    }

    #[test]
    fn rejects_incompatible_trait_contracts_and_overlapping_implementations() {
        let fixture = Fixture::new();
        fixture.write(
            "main.hue",
            r#"
                trait Read {
                    [#requires: { n >= 0 }]
                    [#ensures: { result >= 0 }]
                    fn read(n: i32) -> i32;
                }
                impl Read for i32 {
                    [#requires: { value > 0 }]
                    fn read(value: i32) -> i32 { value }
                }
                impl Read for i32 { fn read(n: i32) -> i32 { n } }
            "#,
        );
        let (_, errors) = load(&fixture.0, &mut Sources::default());
        assert!(
            errors
                .iter()
                .any(|e| e.code == "HUE-R010" && e.status.as_deref() == Some("UNPROVEN"))
        );
        assert!(
            errors
                .iter()
                .any(|e| e.code == "HUE-R009" && e.message.contains("overlapping"))
        );
    }
}
