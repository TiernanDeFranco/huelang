use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use crate::{
    diag::{Diagnostic, Related, Span},
    syntax::{Token, TokenKind, Visibility},
};

use super::{Binding, Dependency, DependencyKind, Loader, NameNamespace, Project, Symbol, Target};

pub const PACKAGE_MANIFEST: &str = "hue.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageKind {
    Exe,
    Lib,
}

/// Inputs to the source package provider. Package names are the dependency
/// namespaces declared by the manifests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcePackage {
    pub entry: PathBuf,
    pub source_root: PathBuf,
    pub kind: PackageKind,
    pub dependencies: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageGraph {
    pub name: String,
    pub root: SourcePackage,
    pub dependencies: BTreeMap<String, SourcePackage>,
    /// Virtual lib.hue source for audited native dependencies, keyed by package.
    /// Generated from the same immutable archive snapshot supplied to the linker.
    pub native_interfaces: BTreeMap<String, String>,
    /// Explicit environment selected by the executable or library manifest.
    pub target: Option<super::TargetKind>,
    /// The firmware recipe whose ABI applies to this entire source graph.
    pub firmware: Option<crate::target::FirmwareTarget>,
    /// Hosted x86-64 Cosmopolitan target, independent of the compiler host.
    pub ape: bool,
    /// Whether this target rejects reachable allocator-backed operations.
    pub forbid_heap: bool,
    /// Explicit input limits of the selected entry package only.
    pub asset_limits: super::AssetLimits,
    /// Canonical package boundaries, including ones outside this target's dependency closure.
    pub package_dirs: BTreeSet<PathBuf>,
}

/// A package's exported name table. Paths are relative to the package source
/// root. IDs are local to the checked project, where typed IR and verification
/// reports are available through `Check`.
#[derive(Debug)]
pub struct PackageExport<'a> {
    pub path: Vec<String>,
    pub defining_package: &'a str,
    pub defining_module: Vec<String>,
    pub item: ExportedItem<'a>,
}

#[derive(Debug)]
pub enum ExportedItem<'a> {
    Function {
        id: usize,
        declaration: &'a crate::syntax::Function,
    },
    GenericFunction(&'a crate::syntax::Function),
    Contract(&'a crate::syntax::Function),
    Struct(&'a crate::syntax::StructDecl),
    Enum {
        name: &'a str,
        variants: &'a [crate::syntax::EnumVariant],
    },
    Variant {
        enum_name: &'a str,
        variant: &'a crate::syntax::EnumVariant,
    },
    Trait(&'a crate::syntax::TraitDecl),
    TypeAlias {
        name: &'a str,
        ty: &'a crate::syntax::Type,
    },
    Static(&'a crate::syntax::StaticDecl),
    Module,
    Macro(&'a str),
    Standard(super::StandardItem),
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct PathRequest {
    pub path: Vec<String>,
    pub span: Span,
}

// Built-in numeric spellings resolve to the same checked standard-library
// nominal records as explicit imports. Keep a single provider map for both
// lazy discovery and resolution; do not load the whole numeric library for
// ordinary programs.
pub(super) fn numeric_type_provider(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "u128" => ("num", "U128"),
        "i128" => ("num", "I128"),
        "unorm8" => ("num", "UNorm8"),
        "unorm16" => ("num", "UNorm16"),
        "snorm8" => ("num", "SNorm8"),
        "snorm16" => ("num", "SNorm16"),
        "f16" => ("num", "F16"),
        "bf16" => ("num", "BF16"),
        "f8e5m2" => ("num", "F8E5M2"),
        "f8e4m3fn" => ("num", "F8E4M3FN"),
        "f128" => ("num::quad", "F128"),
        _ => return None,
    })
}

pub(super) fn numeric_type_path(path: &[String]) -> Option<Vec<String>> {
    let (provider, record) = numeric_type_provider(path.first()?)?;
    let mut resolved = vec!["std".to_owned()];
    resolved.extend(provider.split("::").map(str::to_owned));
    resolved.push(record.to_owned());
    resolved.extend_from_slice(&path[1..]);
    Some(resolved)
}

// These trait methods on primitive receivers can be called without naming
// their module once std is in scope. Check this list against the full audit.
const PRIMITIVE_METHODS: &[(&str, &str)] = &[
    ("clone", "clone"), ("to_c", "ffi"), ("display", "io::printing"), ("display_radix", "io::printing"),
    ("hash", "collections::key"), ("equal", "collections::key"),
];

#[derive(PartialEq, Eq)]
pub(super) enum StdDiscovery {
    Lazy,
    Full,
    Missing,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct StdHints {
    token: Option<Span>,
    providers: BTreeMap<String, Span>,
}

impl StdHints {
    pub(super) fn collect(tokens: &[Token], text: &str) -> Self {
        let mut hints = Self::default();
        for (i, token) in tokens.iter().enumerate() {
            if token.kind != TokenKind::Ident {
                continue;
            }
            let span = token.span;
            let name = &text[span.start..span.end];
            if name == "threaded" && i > 0 && tokens[i - 1].kind == TokenKind::Hash
                && tokens.get(i + 1).is_some_and(|next| next.kind == TokenKind::LBracket)
            {
                hints.token.get_or_insert(span);
                hints.providers.entry("thread".into()).or_insert(span);
            }
            if name == "std" {
                hints.token.get_or_insert(span);
            }
            if let Some((provider, _)) = numeric_type_provider(name) {
                hints.token.get_or_insert(span);
                hints.providers.entry(provider.into()).or_insert(span);
            }
            if i > 0
                && tokens[i - 1].kind == TokenKind::Dot
                && matches!(
                    tokens.get(i + 1).map(|t| &t.kind),
                    Some(TokenKind::LParen | TokenKind::At)
                )
                && let Some(&(_, provider)) =
                    PRIMITIVE_METHODS.iter().find(|(method, _)| *method == name)
            {
                hints.providers.entry(provider.into()).or_insert(span);
            }
        }
        hints
    }

    pub(super) fn merge(&mut self, other: &Self) {
        self.token = self.token.or(other.token);
        self.providers.extend(other.providers.clone());
    }
}

// Qualified syntax also occurs inside expressions, contracts, attributes and
// macro templates. Cache the candidate paths alongside the parsed file.
pub(super) fn qualified_paths(tokens: &[Token], text: &str) -> Vec<PathRequest> {
    let mut paths = BTreeMap::new();
    let mut at = 0;
    while at + 1 < tokens.len() {
        if tokens[at].kind != TokenKind::Ident || tokens[at + 1].kind != TokenKind::PathSep {
            at += 1;
            continue;
        }
        let start = at;
        let mut path = Vec::new();
        loop {
            let span = tokens[at].span;
            path.push(text[span.start..span.end].to_owned());
            if tokens
                .get(at + 2)
                .is_none_or(|token| token.kind != TokenKind::Ident)
                || tokens[at + 1].kind != TokenKind::PathSep
            {
                break;
            }
            at += 2;
        }
        // A group or explicit trait application can start after the separator.
        paths
            .entry(path)
            .or_insert(tokens[start].span.join(tokens[at].span));
        at += 1;
    }
    paths
        .into_iter()
        .map(|(path, span)| PathRequest { path, span })
        .collect()
}

#[derive(Default)]
pub(super) struct Directory {
    children: BTreeMap<String, DiskChild>,
}

#[derive(Clone, Default)]
struct DiskChild {
    source: Option<DiskSource>,
    shader: Option<DiskSource>,
    directory: Option<PathBuf>,
}

fn generated_source_name(stem: &str) -> String {
    if let Some(base) = stem.strip_suffix(".gen") { format!("{base}_gen") } else { stem.to_owned() }
}
#[derive(Clone)]
struct DiskSource {
    path: PathBuf,
    is_link: bool,
}

impl Directory {
    fn read(path: &Path, package_dirs: Option<&BTreeSet<PathBuf>>) -> std::io::Result<Self> {
        let mut directory = Self::default();
        for file in fs::read_dir(if path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            path
        })? {
            let file = file?;
            let ty = file.file_type()?;
            let path = file.path();
            let extension = path.extension().and_then(|ext| ext.to_str());
            let name = match (ty.is_dir(), extension) {
                (true, _) => path.file_name(),
                (false, Some("hue" | "huesl")) => path.file_stem(),
                _ => None,
            };
            let Some(name) = name.and_then(|name| name.to_str()) else {
                continue;
            };
            if ty.is_dir()
                && (package_dirs.is_some_and(|packages| packages.contains(&path))
                    || path.join(PACKAGE_MANIFEST).is_file())
            {
                continue;
            }
            let mapped = if ty.is_dir() { name.to_owned() } else { generated_source_name(name) };
            let entry = directory.children.entry(mapped).or_default();
            if ty.is_dir() {
                entry.directory = Some(path);
            } else {
                let is_shader = extension == Some("huesl");
                let source = DiskSource { path, is_link: ty.is_symlink() };
                let slot = if is_shader { &mut entry.shader } else { &mut entry.source };
                if slot.is_some() { return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "generated Hue module name collides with another source file")); }
                *slot=Some(source);
            }
        }
        Ok(directory)
    }
}

macro_rules! path_roots {
    ($($variant:ident => $spelling:literal),+ $(,)?) => {
        pub const PATH_ROOTS: &[&str] = &[$($spelling),+];

        enum ModuleRoot { $($variant),+ }

        impl ModuleRoot {
            fn from_name(name: &str) -> Option<Self> {
                match name {
                    $($spelling => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

path_roots! {
    PkgRoot => "pkg",
    SelfRoot => "self",
    SuperRoot => "super",
    StdRoot => "std",
    DepRoot => "dep",
}

impl Project {
    pub(super) fn is_std_top_module(&self, module: usize) -> bool {
        self.std_root
            .is_some_and(|root| self.modules[module].parent == Some(self.namespaces[&root]))
    }

    pub(super) fn root_namespace(&self, module: usize) -> usize {
        self.namespaces[&self.modules[module].root]
    }

    pub(super) fn path_start(
        &self,
        from: usize,
        path: &[String],
    ) -> Result<(usize, usize), String> {
        let head = path.first().ok_or_else(|| "empty module path".to_owned())?;
        if let Some(&root) = self.custom_roots.get(head) {
            return Ok((root, 1));
        }
        match ModuleRoot::from_name(head) {
            Some(ModuleRoot::PkgRoot) => Ok((self.root_namespace(from), 1)),
            Some(ModuleRoot::SelfRoot) => Ok((from, 1)),
            Some(ModuleRoot::SuperRoot) => {
                let mut parent = from;
                let count = path
                    .iter()
                    .take_while(|part| part.as_str() == "super")
                    .count();
                for _ in 0..count {
                    parent = self.modules[parent].parent.ok_or_else(|| {
                        format!("'{}' goes above the package source root", path.join("::"))
                    })?;
                }
                Ok((parent, count))
            }
            Some(ModuleRoot::DepRoot) => {
                let name = path
                    .get(1)
                    .ok_or_else(|| "dep:: must name a direct dependency".to_owned())?;
                self.dependency(from, name)
                    .map(|root| (root, 2))
                    .ok_or_else(|| format!("package '{name}' is not a direct dependency"))
            }
            Some(ModuleRoot::StdRoot) => self
                .std_root
                .map(|root| (self.namespaces[&root], 1))
                .ok_or_else(|| "standard-library source was not loaded".to_owned()),
            None => Ok((from, 0)),
        }
    }

    pub(super) fn dependency(&self, from: usize, name: &str) -> Option<usize> {
        if self.is_std_module(from) {
            return None;
        }
        let entry = *self.extern_packages.get(name)?;
        let owner = self.modules[from].root;
        if self
            .direct_dependencies
            .get(&owner)
            .is_some_and(|names| !names.contains(name))
        {
            return None;
        }
        Some(self.namespaces[&entry])
    }

    pub(super) fn ambiguous_module_start(&self, from: usize, name: &str) -> bool {
        // Called only after the ordinary local namespace has no candidate.
        self.dependency(from, name).is_some()
            && self.modules[self.root_namespace(from)].children.contains_key(name)
    }

    pub(super) fn path_binding(
        &self,
        current: usize,
        name: &str,
        first: bool,
        skip: Option<usize>,
    ) -> Option<(usize, Binding)> {
        let scope = &self.modules[current];
        let local = scope
            .names
            .get(name)
            .filter(|binding| !matches!(binding.symbol, Symbol::Import(id) if Some(id) == skip));
        let alias = scope.import_names.get(name).and_then(|bindings|
            bindings.iter().find(|binding| !matches!(binding.symbol, Symbol::Import(id) if Some(id) == skip)));
        if let Some(binding) = local.or(alias).or_else(|| scope.children.get(name)).or_else(|| scope.macro_names.get(name)
            .filter(|binding| !matches!(binding.symbol, Symbol::Import(id) if Some(id) == skip))) {
            return Some((current, *binding));
        }
        // An external package's public entry declarations are its top-level
        // API. Explicit child modules keep precedence; private entry names
        // are never flattened into the external namespace.
        if scope.namespace && self.extern_packages.get(&scope.name) == Some(&scope.root)
            && self.namespaces[&scope.root] == current
            && let Some(binding) = self.modules[scope.root].names.get(name)
                .into_iter().chain(self.modules[scope.root].import_names.get(name).into_iter().flatten())
                .chain(self.modules[scope.root].macro_names.get(name))
                .find(|binding| binding.visibility.is_exported()
                    && !matches!(binding.symbol, Symbol::Import(id) if Some(id) == skip))
        {
            return Some((scope.root, *binding));
        }
        let namespace = self.root_namespace(current);
        if first {
            if let Some(binding) = self.modules[namespace].children.get(name) {
                return Some((namespace, *binding));
            }
            if let Some(dependency) = self.dependency(current, name) {
                return Some((current, Self::namespace_binding(scope.file, dependency)));
            }
        }
        None
    }

    fn discovery_bindings(&self, current: usize, name: &str, first: bool, skip: Option<usize>) -> Vec<(usize, Binding)> {
        let scope = &self.modules[current];
        let mut rows = Vec::new();
        let append = |rows: &mut Vec<(usize, Binding)>, owner: usize, exported: bool| {
            let module = &self.modules[owner];
            for binding in module.names.get(name).into_iter()
                .filter(|binding| matches!(binding.symbol, Symbol::Definition(_)))
                .chain(module.import_names.get(name).into_iter().flatten())
                .chain(module.macro_names.get(name).into_iter().filter(|binding| matches!(binding.symbol, Symbol::Definition(_))))
            {
                if matches!(binding.symbol, Symbol::Import(id) if Some(id) == skip)
                    || (exported && !binding.visibility.is_exported()) { continue; }
                rows.push((owner, *binding));
            }
        };
        append(&mut rows, current, false);
        if let Some(binding) = scope.children.get(name) { rows.push((current, *binding)); }
        if scope.namespace && self.extern_packages.get(&scope.name) == Some(&scope.root)
            && self.namespaces[&scope.root] == current {
            append(&mut rows, scope.root, true);
        }
        if first {
            let root = self.root_namespace(current);
            if root != current && let Some(binding) = self.modules[root].children.get(name) {
                rows.push((root, *binding));
            }
            if let Some(dependency) = self.dependency(current, name) {
                rows.push((current, Self::namespace_binding(scope.file, dependency)));
            }
        }
        rows
    }

    fn namespace_binding(file: usize, module: usize) -> Binding {
        Binding {
            symbol: Symbol::Definition(Target::Module(module)),
            visibility: Visibility::Export,
            span: Span::new(file, 0, 0),
        }
    }

    /// Collect source interfaces and resolved re-exports in path order.
    pub fn package_exports(&self, from: usize) -> Vec<PackageExport<'_>> {
        let root = self.modules[from].root;
        let mut exports = Vec::new();
        for (id, module) in self.modules.iter().enumerate() {
            if module.root != root {
                continue;
            }
            for (name, binding, lane) in module.names.iter().map(|(name, binding)| (name, binding, NameNamespace::Value))
                .chain(module.macro_names.iter().map(|(name, binding)| (name, binding, NameNamespace::Macro))) {
                if !binding.visibility.is_exported() {
                    continue;
                }
                let target = match binding.symbol {
                    Symbol::Definition(target) => target,
                    Symbol::Import(index) => {
                        let Some(Ok((target, _))) = self.imported.get(index).map(|lanes| &lanes[lane.index()]) else {
                            continue;
                        };
                        *target
                    }
                };
                let Some(owner) = self.target_module(target) else {
                    continue;
                };
                let item = match target {
                    Target::Function(id) => ExportedItem::Function {
                        id,
                        declaration: &self.functions[id].function,
                    },
                    Target::ValueFunction(id) => {
                        ExportedItem::GenericFunction(&self.value_functions[id].entry.function)
                    }
                    Target::BoundFunction(id) => {
                        ExportedItem::GenericFunction(&self.bound_functions[id].function)
                    }
                    Target::Proof(id) => ExportedItem::Contract(&self.proofs[id].function),
                    Target::Record(id) => {
                        let record = &self.records[id].declaration;
                        match self.enums.get(&id) {
                            Some(variants) => ExportedItem::Enum {
                                name: &record.name,
                                variants,
                            },
                            None => ExportedItem::Struct(record),
                        }
                    }
                    Target::Variant(id, index) => ExportedItem::Variant {
                        enum_name: &self.records[id].declaration.name,
                        variant: &self.enums[&id][index],
                    },
                    Target::Trait(id) => ExportedItem::Trait(&self.traits[id].declaration),
                    // Provider declarations are target-selected source
                    // capabilities, not precompiled .huelib exports.
                    Target::Provider(_) | Target::ProviderMethod(..) => continue,
                    Target::TypeAlias(id) => {
                        let (_, name, ty) = &self.type_aliases[id];
                        ExportedItem::TypeAlias { name, ty }
                    }
                    Target::Static(id) => ExportedItem::Static(&self.statics[id].declaration),
                    Target::Module(_) => ExportedItem::Module,
                    Target::Macro(id) => ExportedItem::Macro(match &self.macros[id].kind {
                        super::MacroKind::Pattern(declaration) => &declaration.name,
                        super::MacroKind::Procedural(declaration) => &declaration.name,
                    }),
                    Target::Standard(item, _) => ExportedItem::Standard(item),
                    Target::CAlias(_) | Target::CConstant(_) => continue,
                };
                let mut path = self.module_path(id);
                path.push(name.clone());
                let defining_root = self.modules[owner].root;
                exports.push(PackageExport {
                    path,
                    defining_package: self
                        .package_names
                        .get(&defining_root)
                        .map_or(self.modules[defining_root].name.as_str(), String::as_str),
                    defining_module: self.module_path(owner),
                    item,
                });
            }
        }
        exports.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        exports
    }

    /// Components of a module or directory path within its package.
    pub fn module_path(&self, mut module: usize) -> Vec<String> {
        let mut path = Vec::new();
        while let Some(parent) = self.modules[module].parent {
            let scope = &self.modules[module];
            let name = if module == scope.root {
                scope
                    .path
                    .file_stem()
                    .and_then(|part| part.to_str())
                    .unwrap_or(&scope.name)
            } else {
                &scope.name
            };
            path.push(if module == scope.root { generated_source_name(name) } else { name.to_owned() });
            module = parent;
        }
        path.reverse();
        path
    }

    /// The filesystem path of a module relative to its package source root.
    /// Directory namespaces have no source file.
    pub fn module_source(&self, module: usize) -> Option<&Path> {
        let scope = &self.modules[module];
        let root = &self.modules[self.namespaces[&scope.root]];
        if scope.namespace {
            return None;
        }
        scope.path.strip_prefix(&root.path).ok()
    }
}

impl Loader<'_> {
    pub(super) fn load_package_graph(&mut self, root: usize, graph: &PackageGraph) {
        self.project.package_names.insert(root, graph.name.clone());
        self.project
            .direct_dependencies
            .insert(root, graph.root.dependencies.clone());
        for (name, package) in &graph.dependencies {
            let root =
                self.mount_package(name.clone(), package.entry.clone(), &package.source_root);
            self.project.extern_packages.insert(name.clone(), root);
            self.project
                .direct_dependencies
                .insert(root, package.dependencies.clone());
            if let Some(source) = graph.native_interfaces.get(name) {
                // No discovery below a binary package or on the adjacent filesystem.
                let namespace = self.project.namespaces[&root];
                self.project.modules[namespace].directory = None;
                self.project.modules[root].directory = None;
                let path = package.entry.clone();
                let identity = super::FileIdentity::Path(path.clone());
                self.load_text(root, path, identity, source.clone());
            } else {
                self.read_module(root, None);
            }
        }
    }

    pub(super) fn mount_package(&mut self, name: String, path: PathBuf, directory: &Path) -> usize {
        let entry = self.add_module(name.clone(), path.clone(), None);
        let namespace = self.add_module(name, directory.to_owned(), None);
        self.project.namespaces.insert(entry, namespace);
        let root = &mut self.project.modules[namespace];
        root.root = entry;
        root.namespace = true;
        root.directory = Some(directory.to_owned());

        let relative = path
            .strip_prefix(directory)
            .expect("entry within source root");
        let mut parent = namespace;
        if let Some(dirs) = relative.parent() {
            for name in dirs.iter() {
                let name = name.to_string_lossy().into_owned();
                let dir = self.project.modules[parent]
                    .directory
                    .as_ref()
                    .unwrap()
                    .join(&name);
                let file = dir.with_extension("hue");
                let has_source = file.is_file();
                let source_link =
                    has_source && file.symlink_metadata().is_ok_and(|info| info.is_symlink());
                let child = self.add_module(
                    name.clone(),
                    if has_source { file } else { dir.clone() },
                    Some(parent),
                );
                let scope = &mut self.project.modules[child];
                scope.namespace = !has_source;
                scope.directory = Some(dir.clone());
                self.mount_child(parent, name, child, Span::new(0, 0, 0));
                if has_source {
                    self.read_child_module(child, None, source_link);
                }
                parent = child;
            }
        }
        let stem = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let scope = &mut self.project.modules[entry];
        scope.parent = Some(parent);
        scope.directory = Some(path.with_extension(""));
        let mapped = generated_source_name(&stem);
        if mapped != stem && path.with_file_name(format!("{mapped}.hue")).is_file() {
            self.diagnostics.push(Diagnostic::error("HUE-R003", "generated Hue entry module name collides with a sibling source", Span::default()));
        }
        self.mount_child(parent, mapped, entry, Span::new(0, 0, 0));
        entry
    }

    pub(super) fn relabel_direct_std(&mut self, entry: usize) {
        if self.project.std_root == Some(entry) {
            self.project.modules[self.project.namespaces[&entry]].name = "std".into();
        }
    }

    pub(super) fn discover_standard_modules(&mut self, entry: usize) {
        self.std_discovery = StdDiscovery::Full;
        let namespace = self.project.namespaces[&entry];
        let span = Span::new(self.project.modules[entry].file, 0, 0);
        let mut pending = vec![namespace];
        while let Some(parent) = pending.pop() {
            let Some(directory) = self.project.modules[parent].directory.clone() else {
                continue;
            };
            self.index_directory(parent, &directory);
            let names: Vec<_> = self.directories[&directory]
                .children
                .iter()
                .filter(|(_, child)| child.source.is_some() || child.shader.is_some())
                .map(|(name, _)| name.clone())
                .collect();
            for name in names {
                self.ensure_child(parent, &name, span);
                if let Some(Binding {
                    symbol: Symbol::Definition(Target::Module(child)),
                    ..
                }) = self.project.modules[parent].children.get(&name)
                {
                    pending.push(*child);
                }
            }
        }
    }

    fn index_directory(&mut self, parent: usize, directory: &Path) {
        if !self.directories.contains_key(directory) {
            let start = std::time::Instant::now();
            let listing = Directory::read(directory, self.package_dirs).unwrap_or_default();
            self.directories.insert(directory.to_owned(), listing);
            self.record_load(parent, start.elapsed());
        }
    }

    fn mount_child(&mut self, parent: usize, name: String, child: usize, span: Span) {
        self.project.modules[parent].children.insert(
            name,
            Binding {
                symbol: Symbol::Definition(Target::Module(child)),
                visibility: Visibility::Export,
                span,
            },
        );
    }

    fn ensure_child(&mut self, parent: usize, name: &str, span: Span) {
        if matches!(name, "pkg" | "self" | "super" | "std" | "dep" | "*")
            || self.project.modules[parent].children.contains_key(name)
        {
            return;
        }
        let Some(directory) = self.project.modules[parent].directory.clone() else {
            return;
        };
        self.index_directory(parent, &directory);
        let child = self.directories[&directory].children.get(name).cloned();
        let Some(child) = child else { return };
        if let (Some(source), Some(shader)) = (&child.source, &child.shader) {
            if self.disk_collisions.insert((parent, name.to_owned())) {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R003",
                    format!(
                        "module '{name}' has both a Hue source '{}' and a shader source '{}'",
                        source.path.display(),
                        shader.path.display()
                    ),
                    span,
                ));
            }
            return;
        }
        if let Some(binding) = self.project.modules[parent].names.get(name) {
            // An import of the child under its own name introduces the same
            // binding in file scope. Other file-local bindings take precedence.
            if !matches!(binding.symbol, Symbol::Import(_)) {
                if !self.disk_collisions.insert((parent, name.to_owned())) {
                    return;
                }
                let mut diagnostic = Diagnostic::error(
                    "HUE-R003",
                    format!("'{name}' conflicts with a filesystem module"),
                    span,
                );
                diagnostic.related.push(Related {
                    span: binding.span,
                    message: "declaration with the same name".into(),
                });
                self.diagnostics.push(diagnostic);
                return;
            }
        }
        let source = child.source.or(child.shader);
        let path = source
            .as_ref()
            .map(|source| &source.path)
            .or(child.directory.as_ref())
            .unwrap();
        let id = self.add_module(name.to_owned(), path.clone(), Some(parent));
        let scope = &mut self.project.modules[id];
        scope.namespace = source.is_none();
        scope.directory = child.directory;
        scope.file = span.file;
        self.mount_child(parent, name.to_owned(), id, span);
        self.project.dependencies.push(Dependency {
            from: parent,
            to: id,
            kind: DependencyKind::Containment,
            span,
        });
        if let Some(source) = source {
            self.read_child_module(id, Some(span), source.is_link);
        }
    }

    fn read_child_module(&mut self, module: usize, declaration: Option<Span>, source_link: bool) {
        if !source_link {
            self.read_module(module, declaration);
            return;
        }
        let path = self.project.modules[module].path.clone();
        let root = self.project.namespaces[&self.project.modules[module].root];
        let base = &self.project.modules[root].path;
        let base = if base.as_os_str().is_empty() {
            Path::new(".")
        } else {
            base
        };
        if let Ok(base) = base.canonicalize()
            && let Ok(target) = path.canonicalize()
            && target.starts_with(&base)
            && !target
                .ancestors()
                .skip(1)
                .take_while(|ancestor| *ancestor != base)
                .any(|ancestor| {
                    self.package_dirs
                        .is_some_and(|dirs| dirs.contains(ancestor))
                        || ancestor.join(PACKAGE_MANIFEST).is_file()
                })
        {
            self.read_module_at(module, declaration, Some(&target));
            return;
        }
        let span = declaration.unwrap_or_else(|| self.empty_file_span(&path));
        self.diagnostics.push(Diagnostic::error(
            "HUE-R001",
            format!(
                "module source '{}' must stay inside its package source root and outside nested packages",
                path.display()
            ),
            span,
        ));
    }

    fn unavailable_standard_capability(
        &self,
        from: usize,
        current: usize,
        name: &str,
    ) -> Option<String> {
        // Standard-library source may load its own helper modules. Enforce
        // the target capability contract at the application boundary so lazy
        // discovery does not reject unrelated declarations.
        if self.project.is_std_module(from) {
            return None;
        }
        let root = self.project.std_root?;
        if self.project.namespaces.get(&root).copied() != Some(current) {
            return None;
        }
        let capability = match name {
            "io" | "fs" | "os" | "parallel" | "thread" | "compress" | "window" | "dylib"
            | "net" | "process" => {
                format!("std::{name}")
            }
            _ => return None,
        };
        let target = self.external_target.as_ref()?;
        (!target.capabilities.contains(&capability) && !target.capabilities.contains(name))
            .then_some(capability)
    }

    fn report_unavailable_standard_capability(
        &mut self,
        from: usize,
        current: usize,
        name: &str,
        span: Span,
    ) -> bool {
        let Some(capability) = self.unavailable_standard_capability(from, current, name) else {
            return false;
        };
        self.diagnostics.push(Diagnostic::error(
            "HUE-R008",
            format!("'{capability}' is unavailable on the selected external target"),
            span,
        ));
        true
    }

    /// Restrict this optimization to the distributed std collections facade
    /// and a shape whose body cannot contain an unqualified alias use or
    /// generate paths later. The raw parsed syntax/path cache is never edited.
    pub(super) fn eligible_std_facade(&self,module:usize,file:usize,body:&crate::syntax::Module)->bool {
        use crate::syntax::{Item,ItemKind};
        fn inert(item:&Item)->bool {
            match &item.kind {
                ItemKind::Use{path,..} => item.visibility.is_exported()
                    && matches!(path.as_slice(),[root,child,name] if root=="self"
                        && !matches!(child.as_str(),"self"|"super"|"std"|"pkg"|"dep"|"*")
                        && !matches!(name.as_str(),"self"|"super"|"std"|"pkg"|"dep"|"*")),
                ItemKind::UseGroup(items) => !items.is_empty()&&items.iter().all(inert),
                ItemKind::Struct(record) => item.visibility.is_exported()
                    && matches!(record.name.as_str(),"HashMap"|"HashSet"|"SlotMap"|"SlotKey")
                    && record.fields.is_empty()&&record.invariants.is_empty()
                    && !record.c_layout&&record.minimum_align.is_none(),
                _=>false,
            }
        }
        !self.eager_std_reexports && self.std_discovery==StdDiscovery::Lazy
            && self.project.is_std_module(module) && self.project.modules[module].file==file
            && self.project.qualified_module(module)=="std::collections"
            && !self.std_facade_requires_eager()
            && !body.items.is_empty()&&body.items.iter().all(inert)
    }

    /// Any potential late source/code generation falls back to ordinary
    /// eager discovery before imports freeze. Even trusted std procedural
    /// macro definitions trigger this first conservative implementation.
    pub(super) fn std_facade_requires_eager(&self)->bool {
        self.eager_std_reexports||self.std_discovery!=StdDiscovery::Lazy
            ||self.needs_staging||!self.project.macros.is_empty()
            ||!self.declaration_macros.is_empty()||!self.attributes.is_empty()
            ||!self.capacity_uses.is_empty()||!self.project.c_modules.is_empty()
            ||!self.syntax_globs.is_empty()||!self.package_globs.is_empty()
            ||self.project.records.iter().any(|r|r.declaration.fields.iter().any(|f|f.default.is_some()))
    }

    pub(super) fn force_eager_std_reexports(&mut self) {
        self.eager_std_reexports=true;
        self.lazy_std_facades.clear();
        for id in std::mem::take(&mut self.dormant_std_reexports) {
            let import=&self.project.imports[id];
            self.path_requests.push((import.module,PathRequest{path:import.path.clone(),span:import.span}));
        }
    }

    pub(super) fn discover_paths(&mut self) {
        let mut index = self.discovered_paths;
        loop {
            if !self.dormant_std_reexports.is_empty()&&self.std_facade_requires_eager() {
                self.force_eager_std_reexports();
            }
            // Reading a module queues its own imports and qualified paths.
            while index < self.path_requests.len() {
                let (from, request) = self.path_requests[index].clone();
                self.discover_path(from, &request.path, request.span, &mut Vec::new());
                if self.std_discovery == StdDiscovery::Missing {
                    return;
                }
                index += 1;
            }
            // A just-loaded module may have introduced staging, a header,
            // or the full-library discovery transition. Drain aliases before
            // the old loop's early exit, and walk their ordinary closure.
            if !self.dormant_std_reexports.is_empty()&&self.std_facade_requires_eager() {
                self.force_eager_std_reexports();
                continue;
            }
            if self.std_discovery != StdDiscovery::Lazy {
                break;
            }
            // Pattern macros can assemble paths from separate tokens after
            // imports are frozen. A bare std name can also enable implicit
            // methods. Only the distributed library has a known provider list.
            let pattern = self
                .project
                .macros
                .iter()
                .any(|m| matches!(m.kind, super::MacroKind::Pattern(_)));
            if self.project.std_root.is_none()
                && let Some(span) = self.std_hints.token
            {
                let bare_name_only = !pattern && self.std_hints.providers.is_empty();
                self.load_standard_library(span, bare_name_only);
                if self.project.std_root.is_some() {
                    continue;
                }
            }
            let Some(entry) = self.project.std_root else {
                break;
            };
            if pattern {
                self.discover_standard_modules(entry);
            } else if !self.std_hints.providers.is_empty() {
                let namespace = self.project.namespaces[&entry];
                for (name, span) in std::mem::take(&mut self.std_hints.providers) {
                    // Implicit primitive methods may live in a nested std module.
                    let mut parent = namespace;
                    for component in name.split("::") {
                        self.ensure_child(parent, component, span);
                        let Some(binding) = self.project.modules[parent].children.get(component) else { break; };
                        let Symbol::Definition(Target::Module(child)) = binding.symbol else { break; };
                        parent = child;
                    }
                }
            } else {
                break;
            }
        }
        self.discovered_paths = index;
    }

    pub(super) fn record_qualified_dependencies(&mut self) {
        let mut edges = BTreeSet::new();
        for (from, request) in &self.path_requests {
            if let Ok((target, _)) = self.project.lookup(*from, &request.path)
                && let Some(to) = self.project.target_module(target)
                && *from != to
                && edges.insert((*from, to))
            {
                self.project.dependencies.push(Dependency {
                    from: *from,
                    to,
                    kind: DependencyKind::Reference,
                    span: request.span,
                });
            }
        }
    }

    fn discover_path(
        &mut self,
        from: usize,
        path: &[String],
        span: Span,
        imports: &mut Vec<usize>,
    ) -> Option<Target> {
        if let Some(qualified) = numeric_type_path(path) {
            return self.discover_path(from, &qualified, span, imports);
        }
        if let Some(target) = &self.external_target
            && !self.project.is_std_module(from)
            && path.first().is_some_and(|name| name == "std")
            && let Some(capability) = path.get(1).and_then(|name| match name.as_str() {
                "io" | "fs" | "os" | "parallel" | "thread" | "compress" | "window" | "dylib"
                | "net" | "process" => Some(format!("std::{name}")),
                _ => None,
            })
            && !target.capabilities.contains(&capability)
            && !target.capabilities.contains(path[1].as_str())
        {
            self.diagnostics.push(Diagnostic::error(
                "HUE-R008",
                format!("'{capability}' is unavailable on the selected external target"),
                span,
            ));
            return None;
        }
        // A path can enter this routine recursively through module aliases.
        if imports.len() >= 128 {
            return None;
        }
        // An alias may be traversed before its own import is processed.
        if self.project.std_root.is_none()
            && self.std_discovery == StdDiscovery::Lazy
            && path.first().is_some_and(|name| name == "std")
        {
            self.load_standard_library(span, false);
        }
        let (mut current, offset) = self.project.path_start(from, path).ok()?;
        let mut target = Target::Module(current);
        for (step, name) in path[offset..].iter().enumerate() {
            let first = step == 0 && offset == 0;
            if self.report_unavailable_standard_capability(from, current, name, span) {
                return None;
            }
            let skip = imports.last().copied();
            let binding = self.project.path_binding(current, name, first, skip);
            if !first
                || binding.is_none()
                || matches!(
                    binding,
                    Some((
                        _,
                        Binding {
                            symbol: Symbol::Import(_),
                            ..
                        }
                    ))
                )
                || self.project.dependency(current, name).is_some()
            {
                self.ensure_child(current, name, span);
                if first {
                    self.ensure_child(self.project.root_namespace(current), name, span);
                }
            }
            let terminal = step + offset + 1 == path.len();
            let mut selected = None;
            let candidates = self.project.discovery_bindings(current, name, first, skip);
            for (owner, binding) in candidates {
                if !self.project.visible(from, owner, binding.visibility) { continue; }
                let candidate = match binding.symbol {
                    Symbol::Definition(target) => Some(target),
                    Symbol::Import(id) => {
                        if imports.contains(&id) { continue; }
                        self.dormant_std_reexports.remove(&id);
                        let alias = &self.project.imports[id];
                        let (from, path, span) = (alias.module, alias.path.clone(), alias.span);
                        imports.push(id);
                        let target = self.discover_path(from, &path, span, imports);
                        imports.pop();
                        target
                    }
                };
                let Some(candidate) = candidate else { continue; };
                // A macro can never be a qualified prefix. Follow the
                // ordinary module alias even when a macro alias was parsed
                // before it. Terminal demand visits both alias lanes.
                if terminal {
                    if selected.is_none() { selected = Some(candidate); }
                } else if !matches!(candidate, Target::Macro(_)) {
                    selected = Some(candidate);
                    break;
                }
            }
            target = selected?;
            if let Target::Provider(id) = target
                && step + offset + 2 == path.len()
            {
                let name = path.last()?;
                let method = self.project.providers[id].declaration.methods.iter().position(|m| &m.function.name == name)?;
                return Some(Target::ProviderMethod(id,method));
            }
            if let Target::Module(module) = target {
                current = module;
            } else if step + offset + 1 != path.len() {
                return None;
            }
        }
        Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::{BTreeSet, PRIMITIVE_METHODS};
    use crate::{diag::Sources, resolve, traits};

    #[test]
    fn full_std_audit_covers_implicit_providers_for_lazy_consumers() {
        let mut sources = Sources::default();
        let entry = resolve::standard_entry().unwrap();
        let (project, errors) = resolve::load(&entry, &mut sources);
        assert!(errors.is_empty(), "{errors:?}");
        let mut files = BTreeSet::new();
        let mut dirs = vec![entry.parent().unwrap().to_owned()];
        while let Some(dir) = dirs.pop() {
            for child in std::fs::read_dir(dir).unwrap() {
                let child = child.unwrap();
                if child.file_type().unwrap().is_dir() {
                    dirs.push(child.path());
                } else if child.path().extension().is_some_and(|ext| ext == "hue") {
                    files.insert(child.path());
                }
            }
        }
        // A generated impl has a virtual source span but no on-disk .hue file.
        let loaded = sources
            .files
            .iter()
            .enumerate()
            .filter(|(id, _)| !project.expansions.iter().any(|e| e.generated_file == *id))
            .map(|(_, f)| f.path.clone())
            .collect();
        assert_eq!(
            files, loaded,
            "the explicit audit must cover every std source"
        );

        let scopes = &project.scoped;
        assert!(scopes.has_exports, "review scoped lookup for std consumers");
        for implementation in &scopes.implementations {
            assert_eq!(
                implementation.module, project.traits[implementation.key.trait_id].module,
                "review std discovery for an impl outside its trait module: {implementation:?}"
            );
        }
        let mut providers = BTreeSet::new();
        for (receiver, methods) in &scopes.dot_methods {
            if traits::is_named_concrete(receiver) {
                for (method, instances) in methods {
                    for &(id, _) in instances {
                        let module = scopes.implementations[id].module;
                        providers.insert((method.clone(), project.module_path(module).join("::")));
                    }
                }
            }
        }
        let expected = PRIMITIVE_METHODS
            .iter()
            .map(|&(method, module)| (method.to_owned(), module.to_owned()))
            .collect();
        assert_eq!(providers, expected);
    }
}
