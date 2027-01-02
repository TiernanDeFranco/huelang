use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::diag::{Diagnostic, Related, Sources, Span};
use crate::ffi::bindgen::HeaderOptions;
use crate::ffi::{CAbi, CScalar, LinkKind};
use crate::syntax::{
    self, Attribute, Directive, ExprKind, Function, FunctionKind, ImplDecl, InherentImplDecl, Item,
    ItemKind, MacroDecl, Module, ProceduralMacro, TraitDecl, Visibility,
};
use crate::target::{ExternalTarget, SourceOs};
use crate::traits;

mod adt_impls;
mod associated;
mod async_tasks;
mod value_generics;
mod capacity_records;
pub(crate) use async_tasks::{SCHEDULED_TASK_PREFIX, TASK_BODY_PREFIX};
pub(crate) use value_generics::Request as ValueRequest;
mod assets;
mod app_icon;
mod c_config;
mod coherence;
mod headers;
mod inherent;
mod providers;
mod inline_string;
mod modules;
mod syntax_cache;
pub use modules::PATH_ROOTS;
mod scoped;
pub(crate) use scoped::DotSelection;
mod source;
pub use modules::{
    ExportedItem, PACKAGE_MANIFEST, PackageExport, PackageGraph, PackageKind, SourcePackage,
};
mod staging;

pub use assets::{Asset, AssetInputs, AssetLimits};
pub use app_icon::ApplicationIcon;
pub use c_config::CBuildConfig;
pub use headers::{HeaderBinding, HeaderFunction, HeaderRecord};
pub(crate) use scoped::LookupError as TraitLookupError;
use source::FileIdentity;

fn trait_application(mut path: String, arguments: &[String]) -> String {
    if let Some((first, rest)) = arguments.split_first() {
        path.push_str("::<");
        path.push_str(first);
        for argument in rest {
            path.push_str(", ");
            path.push_str(argument);
        }
        path.push('>');
    }
    path
}

#[derive(Debug, Clone)]
pub struct FunctionEntry {
    pub module: usize,
    pub function: Function,
    pub span: Span,
    pub visibility: Visibility,
    pub trait_contract: Option<Span>,
    pub trait_allocation: Option<syntax::AllocationEffect>,
    pub(crate) trait_ensures: Option<usize>,
    pub(crate) bound_instance: Option<Box<BoundInstance>>,
}

#[derive(Debug, Clone)]
pub(crate) struct BoundFunction {
    pub(crate) module: usize,
    pub(crate) function: Function,
    pub(crate) span: Span,
    pub(crate) instances: BTreeMap<String, Vec<usize>>,
    pub(crate) rejected_associated_witnesses: BTreeMap<String,Vec<usize>>,
    pub(crate) explicit_receiver: bool,
    pub(crate) pair_instances: BTreeMap<(String,String),Vec<usize>>,
    pub(crate) pair_input: Option<usize>,
    pair_traits:Option<((usize,Vec<String>),(usize,Vec<String>))>,
    pub(crate) pair_witnesses:[BTreeMap<String,Vec<(usize,bool)>>;2],
    pair_demands: BTreeSet<(String,String)>,
    pair_unknown_demand: bool,
}

/// A receiver may carry the bound type as a direct argument of one nominal
/// record. The caller selects its witness from that argument, not the record
/// itself. Keep nested projections outside this initial verified subset.
pub(crate) fn bound_receiver_record_argument(function: &Function) -> Option<usize> {
    let parameter = function.generics.first()?;
    let ty = &function.params.first()?.ty;
    let ty = match &ty.kind {
        syntax::TypeKind::Pointer { inner, .. } => inner.as_ref(),
        _ => ty,
    };
    let arguments = match &ty.kind { syntax::TypeKind::Generic(_, arguments) | syntax::TypeKind::CapacityGeneric(_, arguments, _) => arguments, _ => return None };
    let mut matches = arguments.iter().enumerate().filter_map(|(index, argument)| {
        matches!(&argument.kind, syntax::TypeKind::Named(path) if path.as_slice() == [parameter.as_str()]).then_some(index)
    });
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct BoundInstance {
    pub(crate) receiver: syntax::Type,
    pub(crate) receiver_module: usize,
    pub(crate) methods: BTreeMap<String, usize>,
    pub(crate) implementation: usize,
    /// Only method-bound specialization selects a non-first argument.
    pub(crate) method_input: Option<usize>,
    pub(crate) secondary: Option<Box<BoundInstance>>,
}

struct ResolvedImpl {
    receiver_key: String,
    instance: BoundInstance,
    associated_output: Option<Vec<syntax::Type>>,
    associated_inputs: Vec<syntax::Type>,
}

/// The outer selector is not an executable function. Inner witnesses are
/// chosen only after selecting the unique visible outer implementation.
#[derive(Debug)]
pub(crate) struct BoundMethodTemplate {
    pub(crate) outer: BoundMethodOwner,
    pub(crate) input_index: usize,
    bound:usize,
    pub(crate) arity: usize,
    pub(crate) receiver_key: String,
    pub(crate) name: String,
    pub(crate) visibility: Visibility,
    pub(crate) owner: usize,
    pub(crate) instances: BTreeMap<String, Vec<usize>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum BoundMethodOwner { Trait(usize), Inherent { record: usize, module: usize } }
struct PendingBoundMethod {
    template: usize,
    module: usize,
    function: Function,
    span: Span,
    trait_contract: Option<Span>,
    trait_allocation: Option<syntax::AllocationEffect>,
    trait_ensures: Option<usize>,
    declared: Option<Visibility>,
    bound: usize,
}

#[derive(Debug)]
pub struct ModuleInfo {
    pub name: String,
    pub path: PathBuf,
    pub parent: Option<usize>,
    root: usize,
    pub file: usize,
    names: BTreeMap<String, Binding>,
    macro_names: BTreeMap<String, Binding>,
    // Aliases are not classified until the imported path has resolved.
    // One spelling may import both namespaces, or two distinct imports.
    import_names: BTreeMap<String, Vec<Binding>>,
    children: BTreeMap<String, Binding>,
    namespace: bool,
    directory: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyKind {
    Containment,
    Import,
    Reference,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StandardItem {
    Opaque,
    Syntax,
    SyntaxStruct,
    SyntaxIdent,
    SyntaxDecl,
    SlotMap,
    Simd,
    SimdMask,
    HashMap,
    HashSet,
    SlotKey,
    String,
    InlineString,
    Shared,
    Watch,
    Local,
    Atomic,
    CScalar(CScalar),
    SyntaxDeclList,
    SyntaxRecordBody,
    SyntaxFunction,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum SimdAdd {
    Array(u32),
    Slices,
    InPlaceSlice,
}

#[derive(Debug, Default)]
pub struct Project {
    pub source_os: SourceOs,
    pub modules: Vec<ModuleInfo>,
    pub functions: Vec<FunctionEntry>,
    pub(crate) simd_adds: BTreeMap<usize, (SimdAdd, Span)>,
    pub(crate) bound_functions: Vec<BoundFunction>,
    pub(crate) associated_copy_checks:Vec<(usize,syntax::Type,String,Span)>,
    associated_trait_checks:Vec<associated::OutputTraitCheck>,
    value_functions: Vec<value_generics::Template>,
    value_requests: std::sync::Mutex<std::collections::BTreeSet<ValueRequest>>,
    open_bound_traits:BTreeSet<usize>,
    attempted_bound_demands:BTreeSet<associated::Demand>,
    pub(crate) proofs: Vec<ProofEntry>,
    pub(crate) records: Vec<RecordEntry>,
    pub(crate) capacity_records: BTreeMap<(usize, usize), usize>,
    pub(crate) enums: BTreeMap<usize, Vec<syntax::EnumVariant>>,
    pub(crate) enum_records: BTreeMap<usize, Vec<usize>>,
    pub(crate) variant_records: BTreeMap<usize, (usize, usize)>,
    pub(crate) type_aliases: Vec<(usize, String, syntax::Type)>,
    pub(crate) statics: Vec<StaticEntry>,
    pub(crate) typed_statics: std::sync::OnceLock<Vec<Option<Arc<crate::ir::Static>>>>,
    pub(crate) standard_records: Vec<RecordEntry>,
    inline_strings: BTreeMap<usize, inline_string::Instance>,
    pub dependencies: Vec<Dependency>,
    entry_kind: Option<PackageKind>,
    pub lex_time: Duration,
    pub parse_time: Duration,
    pub syntax_cache_time: Duration,
    pub persistent_parse_hits: usize,
    pub resolution_time: Duration,
    /// Optional inclusive orchestration scopes; may contain generated parsing.
    pub macro_expansion_scope_time: Duration,
    pub generic_specialization_scope_time: Duration,
    pub load_time: Duration,
    pub std_discovery_time: Duration,
    pub c_header_time: Duration,
    pub parse_cache_hits: usize,
    pub parse_cache_misses: usize,
    /// Validated shader generations reused after rechecking their import graphs.
    pub shader_cache_hits: usize,
    pub shader_backend: crate::shader::ShaderBackend,
    pub expansion_cache_hits: usize,
    pub persistent_expansion_hits: usize,
    pub expansion_cache_misses: usize,
    pub expansions: Vec<ExpansionRecord>,
    pub declaration_markers: HashMap<Span, Vec<DeclarationMarker>>,
    pub target: TargetKind,
    pub c_abi: CAbi,
    /// Local external target selected by the embedding build driver.
    pub external_target: Option<ExternalTarget>,
    /// APE uses the Cosmopolitan x86-64 SysV data model even on Windows.
    pub ape: bool,
    pub(crate) firmware: Option<crate::target::FirmwareTarget>,
    c_abi_selection: Option<Span>,
    pub links: BTreeMap<String, (LinkKind, Span)>,
    pub c_modules: BTreeMap<usize, CModule>,
    pub c_build: CBuildConfig,
    pub c_bindings: Vec<HeaderBinding>,
    pub c_header_diagnostics: Vec<Diagnostic>,
    pub c_header_functions: BTreeMap<usize, Vec<HeaderFunction>>,
    /// Adapter IDs whose original logical signature declares req or ens.
    pub(crate) projected_contract_exports: std::collections::BTreeSet<usize>,
    pub c_header_records: BTreeMap<usize, Vec<HeaderRecord>>,
    c_aliases: Vec<(usize, syntax::Type)>,
    c_constants: Vec<(usize, crate::ir::Int, i128)>,
    c_generated_functions: std::collections::BTreeSet<usize>,
    pub allocator: Option<AllocatorSelection>,
    pub(crate) module_allocators: BTreeMap<usize, AllocatorSelection>,
    pub assets: AssetInputs,
    pub application_icon: Option<ApplicationIcon>,
    pub std_root: Option<usize>,
    /// Only the actual distributed mounted std may defer unavailable dormant
    /// allocator helpers. Direct std audits and replacement std stay authored.
    pub(crate) distributed_std: bool,
    /// Source roots supplied by an external target, keyed by source-level name.
    pub(crate) custom_roots: BTreeMap<String, usize>,
    extern_packages: BTreeMap<String, usize>,
    namespaces: BTreeMap<usize, usize>,
    package_names: BTreeMap<usize, String>,
    direct_dependencies: BTreeMap<usize, std::collections::BTreeSet<String>>,
    syntax_module: Option<usize>,
    os_module: Option<usize>,
    pub(crate) traits: Vec<TraitEntry>,
    pub(crate) providers: Vec<providers::ProviderEntry>,
    pub(crate) unavailable_provider_slots: BTreeMap<usize,(usize,usize)>,
    pub(crate) unavailable_thread_copy: std::collections::BTreeSet<usize>,
    macros: Vec<MacroEntry>,
    macro_role_alternates: BTreeMap<usize, usize>,
    trait_methods: BTreeMap<(usize, String), Vec<TraitMethod>>,
    pub(crate) bound_methods: Vec<BoundMethodTemplate>,
    method_visibility: BTreeMap<usize, (usize, Visibility)>,
    declared_method_visibility: BTreeMap<usize, Visibility>,
    inherent_methods: inherent::Methods,
    scoped: scoped::Scopes,
    imports: Vec<Import>,
    imported: Vec<[Result<(Target, Visibility), String>; 2]>,
}

#[derive(Debug, Default)]
pub struct CModule {
    pub sources: Vec<(PathBuf, Span)>,
    pub headers: Vec<(PathBuf, Span)>,
    pub blocks: Vec<syntax::CSource>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NameNamespace { Value, Macro }
impl NameNamespace {
    fn index(self) -> usize { match self { Self::Value => 0, Self::Macro => 1 } }
    fn accepts(self, target: Target) -> bool {
        matches!(target, Target::Macro(_)) == (self == Self::Macro)
    }
}

#[derive(Debug, Clone, Copy)]
enum Target {
    Function(usize),
    BoundFunction(usize),
    ValueFunction(usize),
    Proof(usize),
    Module(usize),
    Trait(usize),
    Record(usize),
    Variant(usize, usize),
    TypeAlias(usize),
    Static(usize),
    CAlias(usize),
    CConstant(usize),
    Macro(usize),
    Standard(StandardItem, usize),
    Provider(usize),
    ProviderMethod(usize, usize),
}

#[derive(Debug)]
pub(crate) struct ProofEntry {
    pub module: usize,
    pub span: Span,
    pub visibility: Visibility,
    pub function: Function,
    pub lemma: Option<usize>,
}

#[derive(Debug)]
pub(crate) struct RecordEntry {
    pub module: usize,
    pub span: Span,
    pub declaration: syntax::StructDecl,
    pub visibility: Visibility,
}

#[derive(Debug)]
pub(crate) struct StaticEntry {
    pub module: usize,
    pub span: Span,
    pub declaration: syntax::StaticDecl,
}

#[derive(Debug, serde::Serialize)]
pub struct DeclarationMarker {
    pub name: String,
    pub definition: Span,
    pub invocation: Span,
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

pub const RESERVED_DIRECTIVES: &[&str] = &[
    "requires",
    "ensures",
    "assert",
    "check",
    "invariant",
    "target",
    "feature",
    "allocator",
    "asset",
    "icon",
    "include_source",
    "derive",
    "serialize",
    "abi",
    "layout",
    "c_abi",
    "link",
    "trust",
];

pub const C_DIRECTIVES: &[&str] = c_config::DIRECTIVES;

fn reserved_directive(name: &str) -> bool {
    RESERVED_DIRECTIVES.contains(&name) || c_config::is_directive(name)
}

#[derive(Debug)]
pub(crate) struct TraitEntry {
    pub module: usize,
    pub declaration: TraitDecl,
    pub span: Span,
    pub visibility: Visibility,
}

#[derive(Debug)]
struct TraitMethod {
    function: usize,
    target_name: Option<String>,
    arguments: Vec<String>,
    implementation: usize,
}

#[derive(Debug, Clone, Copy)]
enum Symbol {
    Definition(Target),
    Import(usize),
}

#[derive(Debug, Clone, Copy)]
struct Binding {
    symbol: Symbol,
    visibility: Visibility,
    span: Span,
}

#[derive(Debug)]
struct Import {
    module: usize,
    visibility: Visibility,
    path: Vec<String>,
    span: Span,
}

impl Project {
    /// A single shared decision for sema and both native lowering paths.
    /// Other targets retain fixed backing until their provider is verified.
    pub(crate) fn native_virtual_data_stacks(&self) -> bool {
        let windows = cfg!(all(target_os = "windows", target_arch = "x86_64"))
            && self.source_os == crate::target::SourceOs::Windows
            && self.external_target.as_ref().is_none_or(|target|
                target.abi == CAbi::Win64
                    && target.capabilities.contains("virtual_data_stack"));
        // The native Apple C route uses the independently tested POSIX
        // mapping provider. Do not extend this to arbitrary SDK manifests.
        let apple = cfg!(all(target_os = "macos", target_arch = "aarch64"))
            && self.source_os == crate::target::SourceOs::Macos
            && self.c_abi == CAbi::AppleArm64
            && self.external_target.is_none();
        (windows || apple)
            && self.target == TargetKind::Hosted
            && !self.ape
            && self.firmware.is_none()
    }

    /// Effective firmware recipe after resolving manifest and CLI settings.
    pub(crate) fn provider_target_label(&self) -> &str {
        self.external_target.as_ref().and_then(|t|t.name.as_deref())
            .or_else(|| self.firmware.map(|f| f.name()))
            .unwrap_or_else(|| if self.target == TargetKind::Freestanding { "freestanding" } else { self.source_os.name() })
    }

    pub fn firmware_target(&self) -> Option<crate::target::FirmwareTarget> {
        self.firmware
    }

    pub(crate) fn allocator_mode(
        &self,
        module: usize,
        path: &[String],
    ) -> Option<crate::ir::AllocatorMode> {
        let (target, _) = self.lookup(module, path).ok()?;
        let id = match target {
            Target::Function(id) => return Some(crate::ir::AllocatorMode::SlotProvider(id)),
            Target::Record(id) => id,
            _ => return None,
        };
        let entry = &self.records[id];
        let scope = &self.modules[entry.module];
        if !self
            .std_root
            .is_some_and(|root| scope.parent == Some(self.namespaces[&root]))
            || scope.name != "alloc"
        {
            return None;
        }
        match entry.declaration.name.as_str() {
            "Heap" => Some(crate::ir::AllocatorMode::Heap),
            "Refuse" => Some(crate::ir::AllocatorMode::Refuse),
            _ => None,
        }
    }

    pub(crate) fn slot_provider(&self) -> Option<usize> {
        match self.default_allocator_mode()? {
            crate::ir::AllocatorMode::SlotProvider(id) => Some(id),
            _ => None,
        }
    }

    pub fn default_allocator_mode(&self) -> Option<crate::ir::AllocatorMode> {
        match &self.allocator {
            Some(selection) => self.allocator_mode(0, &selection.path),
            None if self.target == TargetKind::Hosted => Some(crate::ir::AllocatorMode::Heap),
            None => None,
        }
    }

    pub fn module_allocator_selections(
        &self,
    ) -> impl Iterator<Item = (usize, &AllocatorSelection, Option<crate::ir::AllocatorMode>)> {
        self.module_allocators.iter().map(|(&module, selection)| {
            (
                module,
                selection,
                self.allocator_mode(module, &selection.path),
            )
        })
    }

    pub(crate) fn module_allocator_mode(&self, mut module: usize) -> crate::ir::AllocatorMode {
        if !self.module_allocators.is_empty() {
            loop {
                if let Some(selection) = self.module_allocators.get(&module) {
                    return self
                        .allocator_mode(module, &selection.path)
                        .unwrap_or_default();
                }
                let Some(parent) = self.modules[module].parent else {
                    break;
                };
                module = parent;
            }
        }
        crate::ir::AllocatorMode::Inherit
    }
    pub(crate) fn is_hosted_fs_module(&self, id: usize) -> bool {
        if !self.is_std_module(id) {
            return false;
        }
        let name = self.qualified_module(id);
        name == "std::fs" || name.starts_with("std::fs::")
    }

    /// Only reached raw hosted FS adapter imports are denied on a named
    /// external OS without a Windows, Linux or macOS implementation.
    /// Freestanding native boundaries retain their own stricter rules.
    pub(crate) fn host_fs_adapter_unavailable(&self,module:usize)->bool {
        self.external_target.is_some() && self.target!=TargetKind::Freestanding
            && self.source_os==SourceOs::Other && self.is_std_module(module)
            && matches!(self.qualified_module(module).as_str(),"std::fs" | "std::fs::async_io")
    }

    /// The built-in scalar job/channel adapters and compiler-only typed
    /// dispatch bridge use native Windows/POSIX implementations. A named
    /// custom OS must supply its own selected jobs adapter instead. Only
    /// callers handling reached native imports invoke this predicate.
    pub(crate) fn host_thread_adapter_unavailable(&self,module:usize,generated_copy:bool)->bool {
        self.external_target.is_some() && self.source_os==SourceOs::Other
            && (generated_copy && self.thread_copy_adapter().is_none() || self.is_std_module(module)
                && matches!(self.qualified_module(module).as_str(),"std::thread" | "std::thread::channel"))
    }

    pub(crate) fn library_entry(&self) -> bool {
        self.entry_kind.map_or_else(
            || {
                self.modules.first().is_some_and(|module| {
                    module
                        .path
                        .file_name()
                        .is_some_and(|name| name == "lib.hue")
                })
            },
            |kind| kind == PackageKind::Lib,
        )
    }

    pub(crate) fn is_runtime_entry(&self, entry: &FunctionEntry) -> bool {
        entry.module == 0
            && !self.library_entry()
            && entry.function.name == "main"
            && entry.function.kind == syntax::FunctionKind::Runtime
            && entry.function.foreign.is_none()
            && entry.trait_contract.is_none()
    }

    pub fn is_entry_package(&self, module: usize) -> bool {
        self.modules[module].root == 0
    }

    pub(crate) fn lookup_gpu_function(&self,module:usize,path:&[String])->Result<usize,String>{
        let (Target::Function(id),_)=self.lookup(module,path)? else {
            return Err("GPU prepare_fn requires an ordinary statically named function".into());
        };
        let entry=&self.functions[id];
        if entry.trait_contract.is_some()||entry.bound_instance.is_some()
            ||entry.function.kind!=syntax::FunctionKind::Runtime
            ||entry.function.origin!=syntax::FunctionOrigin::Authored
            ||!entry.function.generics.is_empty()||!entry.function.value_params.is_empty(){
            return Err("GPU prepare_fn requires a concrete ordinary function".into());
        }
        Ok(id)
    }

    pub fn lookup_function(&self, module: usize, path: &[String]) -> Result<usize, String> {
        let (target, _) = match self.lookup(module, path) {
            Ok(target) => target,
            Err(error) => {
                return self
                    .lookup_trait_method(module, path)
                    .map(|choice| choice.map_err(|failure| failure.message))
                    .unwrap_or(Err(error));
            }
        };
        match target {
            Target::Function(index) => Ok(index),
            Target::Provider(id) => Err(format!("'{}' is provider '{}'; choose one of its functions", path.join("::"), self.providers[id].declaration.name)),
            Target::ProviderMethod(provider, method) => self.providers[provider].implementations.get(&method).or_else(||self.providers[provider].unavailable.get(&method)).copied().ok_or_else(|| {
                let capability = &self.providers[provider];
                format!("provider '{}' has no implementation for selected target '{}'; implement '{}' or register its target module", capability.declaration.name, self.provider_target_label(), capability.declaration.methods[method].function.name)
            }),
            Target::BoundFunction(_) => Err(format!(
                "'{}' names a trait-bounded generic function. Call it directly with a concrete receiver",
                path.join("::")
            )),
            Target::ValueFunction(_) => Err(format!(
                "'{}' requires an explicit compile-time value argument, e.g. ::<4>",
                path.join("::")
            )),
            Target::Proof(id) => {
                let kind = match self.proofs[id].function.kind {
                    FunctionKind::Predicate => "a contract predicate",
                    FunctionKind::Lemma => "a verified contract",
                    FunctionKind::Spec => "a symbolic specification function",
                    FunctionKind::Runtime => unreachable!("proof namespace target"),
                };
                Err(format!(
                    "'{}' names {kind}. Use it in a proof context",
                    path.join("::")
                ))
            }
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
            Target::Record(_) => Err(format!(
                "'{}' names a record; construct it with named fields",
                path.join("::")
            )),
            Target::Static(_) => Err(format!("'{}' names static storage", path.join("::"))),
            Target::Variant(..)
            | Target::TypeAlias(_)
            | Target::CAlias(_)
            | Target::CConstant(_) => Err(format!(
                "'{}' names a type alias or value, which cannot be called",
                path.join("::")
            )),
            Target::Standard(..) => Err(format!(
                "'{}' names a standard-library design item, which cannot be called",
                path.join("::")
            )),
        }
    }

    pub(crate) fn lookup_static(&self, module: usize, path: &[String]) -> Option<usize> {
        if self.statics.is_empty() {
            return None;
        }
        match self.lookup(module, path).ok()?.0 {
            Target::Static(id) => Some(id),
            _ => None,
        }
    }

    pub(crate) fn lookup_bound_function(
        &self,
        module: usize,
        path: &[String],
    ) -> Option<&BoundFunction> {
        if self.bound_functions.is_empty() {
            return None;
        }
        let (Target::BoundFunction(id), _) = self.lookup(module, path).ok()? else {
            return None;
        };
        self.bound_functions.get(id)
    }

    pub(crate) fn lookup_proof(&self, module: usize, path: &[String]) -> Option<usize> {
        if self.proofs.is_empty() {
            return None;
        }
        match self.lookup(module, path).ok()? {
            (Target::Proof(id), _) => Some(id),
            _ => None,
        }
    }

    pub(crate) fn lookup_record(&self, module: usize, path: &[String]) -> Result<usize, String> {
        let mut target = self.lookup(module, path)?.0;
        for _ in 0..128 {
            match target {
                Target::Record(id) => return Ok(id),
                Target::Provider(id) => return Err(format!("provider '{}' is a target capability, not a concrete type or trait receiver",self.providers[id].declaration.name)),
                Target::Variant(parent, tag) => return Ok(self.enum_records[&parent][tag]),
                Target::CAlias(id) => {
                    let (owner, ty) = &self.c_aliases[id];
                    let syntax::TypeKind::Named(path) = &ty.kind else {
                        break;
                    };
                    target = self.lookup(*owner, path)?.0;
                }
                Target::TypeAlias(id) => {
                    let (owner, _, ty) = &self.type_aliases[id];
                    let syntax::TypeKind::Named(path) = &ty.kind else {
                        break;
                    };
                    target = self.lookup(*owner, path)?.0;
                }
                _ => break,
            }
        }
        Err(format!(
            "'{}' does not name a concrete record",
            path.join("::")
        ))
    }

    pub(crate) fn lookup_alias(
        &self,
        module: usize,
        path: &[String],
    ) -> Option<(usize, &syntax::Type)> {
        if self.c_aliases.is_empty() && self.type_aliases.is_empty() {
            return None;
        }
        match self.lookup(module, path).ok()?.0 {
            Target::CAlias(id) => {
                let (owner, ty) = &self.c_aliases[id];
                Some((*owner, ty))
            }
            Target::TypeAlias(id) => {
                let (owner, _, ty) = &self.type_aliases[id];
                Some((*owner, ty))
            }
            _ => None,
        }
    }

    pub(crate) fn lookup_variant(&self, module: usize, path: &[String]) -> Option<(usize, usize)> {
        if self.enums.is_empty() {
            return None;
        }
        match self.lookup(module, path).ok()?.0 {
            Target::Variant(id, index) => Some((id, index)),
            _ => None,
        }
    }

    fn target_module(&self, target: Target) -> Option<usize> {
        match target {
            Target::Function(function) => Some(self.functions[function].module),
            Target::BoundFunction(id) => Some(self.bound_functions[id].module),
            Target::ValueFunction(id) => Some(self.value_functions[id].entry.module),
            Target::Proof(id) => Some(self.proofs[id].module),
            Target::Module(module) => Some(module),
            Target::Trait(trait_id) => Some(self.traits[trait_id].module),
            Target::Provider(id) | Target::ProviderMethod(id, _) => Some(self.providers[id].module),
            Target::Macro(macro_id) => Some(self.macros[macro_id].module),
            Target::Standard(_, module) => Some(module),
            Target::Record(id) | Target::Variant(id, _) => Some(self.records[id].module),
            Target::TypeAlias(id) => Some(self.type_aliases[id].0),
            Target::Static(id) => Some(self.statics[id].module),
            Target::CAlias(id) => Some(self.c_aliases[id].0),
            Target::CConstant(id) => Some(self.c_constants[id].0),
        }
    }

    pub(crate) fn path_denial(&self, module: usize, path: &[String]) -> Option<String> {
        self.lookup(module, path).err().filter(|error| {
            path.last()
                .is_some_and(|name| syntax::value_arguments(name).is_some())
                || error.contains(Visibility::Private.denial())
                || error.contains(Visibility::Package.denial())
                || error.contains("is not a direct dependency")
                || error.contains("ambiguous module path")
                || error.contains("goes above the package source root")
                || error.contains("has no variant")
        })
    }

    pub(crate) fn lookup_c_constant(
        &self,
        module: usize,
        path: &[String],
    ) -> Option<(crate::ir::Int, i128)> {
        if self.c_constants.is_empty() {
            return None;
        }
        let (Target::CConstant(id), _) = self.lookup(module, path).ok()? else {
            return None;
        };
        let (_, ty, value) = self.c_constants[id];
        Some((ty, value))
    }

    pub(crate) fn is_generated_c_function(&self, id: usize) -> bool {
        self.c_generated_functions.contains(&id)
    }

    fn record_key(&self, module: usize, path: &[String]) -> Option<String> {
        self.type_key(module, path, 0)
    }

    fn type_key(&self, module: usize, path: &[String], depth: usize) -> Option<String> {
        if depth >= 128 {
            return None;
        }
        if let Some((owner, ty)) = self.lookup_alias(module, path) {
            return traits::concrete_type_key(ty, &|path| self.type_key(owner, path, depth + 1));
        }
        // The compiler's owned String storage is nominally the standard
        // String type, although it is not an ordinary resolved record.
        if matches!(self.lookup(module,path).ok()?.0, Target::Standard(StandardItem::String,_)) {
            return Some("String".into());
        }
        let id = self.lookup_record(module, path).ok()?;
        let entry = &self.records[id];
        Some(format!(
            "{}::{}",
            self.qualified_module(entry.module),
            entry.declaration.name
        ))
    }

    /// Record declarations in source discovery order.
    pub fn record_declarations(&self) -> impl Iterator<Item = (usize, Span, &syntax::StructDecl)> {
        self.records
            .iter()
            .enumerate()
            .filter(|(id, _)| !self.variant_records.contains_key(id))
            .map(|(_, entry)| (entry.module, entry.span, &entry.declaration))
    }

    pub fn lookup_standard(&self, module: usize, path: &[String]) -> Option<StandardItem> {
        match self.lookup(module, path).ok()? {
            (Target::Standard(item, _), _) => Some(item),
            _ => None,
        }
    }

    fn procedural_role(&self, id: usize) -> Option<StandardItem> {
        let entry = self.macros.get(id)?;
        let MacroKind::Procedural(procedure) = &entry.kind else { return None; };
        let [input] = procedure.params.as_slice() else { return None; };
        if input.variadic { return None; }
        let resolve = |ty: &syntax::Type| match &ty.kind {
            syntax::TypeKind::Named(path) => self.lookup_standard(entry.module, path),
            _ => None,
        };
        if resolve(&procedure.ret) != Some(StandardItem::SyntaxDeclList) { return None; }
        match resolve(&input.ty)? {
            role @ (StandardItem::SyntaxStruct | StandardItem::SyntaxFunction | StandardItem::SyntaxDeclList | StandardItem::SyntaxRecordBody) => Some(role),
            _ => None,
        }
    }

    fn macro_for_role(&self, id: usize, role: StandardItem) -> Option<usize> {
        let Some(&alternate) = self.macro_role_alternates.get(&id) else { return Some(id); };
        [id, alternate].into_iter().find(|candidate| self.procedural_role(*candidate) == Some(role))
    }

    pub fn is_std_module(&self, module: usize) -> bool {
        self.std_root == Some(self.modules[module].root)
    }

    fn lookup(&self, module: usize, path: &[String]) -> Result<(Target, Visibility), String> {
        self.lookup_namespace(module, path, NameNamespace::Value)
    }

    fn lookup_macro(&self, module: usize, path: &[String]) -> Result<(Target, Visibility), String> {
        self.lookup_namespace(module, path, NameNamespace::Macro)
    }

    fn lookup_namespace(&self, module: usize, path: &[String], namespace: NameNamespace)
        -> Result<(Target, Visibility), String> {
        self.resolve_path(module, path, None, namespace,
            |import, lane| self.imported.get(import)
                .map(|result| result[lane.index()].clone())
                .unwrap_or_else(|| Err("unresolved import".into())))
    }

    pub(crate) fn lookup_existential_trait(&self, module: usize, path: &[String]) -> Option<usize> {
        if self.traits.is_empty() {
            return None;
        }
        match self.lookup(module, path).ok()? {
            (Target::Trait(id), _) => Some(id),
            _ => None,
        }
    }

    pub(crate) fn lookup_existential_method(
        &self,
        module: usize,
        trait_id: usize,
        receiver: &str,
        method: &str,
    ) -> Result<usize, TraitLookupError> {
        let name = &self
            .traits
            .get(trait_id)
            .ok_or_else(|| {
                TraitLookupError::from("Trait declaration is no longer available".to_owned())
            })?
            .declaration
            .name;
        let mut candidates = self
            .trait_methods
            .get(&(trait_id, method.into()))
            .into_iter()
            .flatten()
            .filter(|entry| {
                entry.target_name.as_deref() == Some(receiver)
                    && entry.arguments.is_empty()
                    && self.implementation_visible(module, entry.implementation, None)
            });
        let Some(first) = candidates.next() else {
            return Err(format!("'{receiver}' has no visible implementation of '{name}'").into());
        };
        if let Some(second) = candidates.next() {
            let ids = [first, second]
                .into_iter()
                .chain(candidates)
                .map(|entry| entry.implementation)
                .collect();
            return Err(self.ambiguous(name, ids));
        }
        Ok(first.function)
    }

    pub(crate) fn lookup_trait_method(
        &self,
        module: usize,
        path: &[String],
    ) -> Option<Result<usize, TraitLookupError>> {
        let (method, prefix) = path.split_last()?;
        if prefix.is_empty() || self.traits.is_empty() {
            return None;
        }
        let (selector, target_name) = if let Some(selector) = self.trait_selector(module, prefix) {
            (selector, None)
        } else {
            let (target, trait_path) = prefix.split_last()?;
            if trait_path.is_empty() {
                return None;
            }
            (
                self.trait_selector(module, trait_path)?,
                Some(target.as_str()),
            )
        };
        Some(
            self.select_trait_method(module, selector, method, target_name, None, || {
                path.join("::")
            }),
        )
    }

    pub(crate) fn lookup_explicit_trait_method(
        &self,
        module: usize,
        path: &syntax::TraitMethodPath,
    ) -> Result<usize, String> {
        self.lookup_explicit_trait_method_detailed(module, path)
            .map_err(|failure| failure.message)
    }

    pub(crate) fn lookup_explicit_trait_method_detailed(
        &self,
        module: usize,
        path: &syntax::TraitMethodPath,
    ) -> Result<usize, TraitLookupError> {
        if !path.method_types.is_empty(){
            return Err("explicit independent method type arguments are only supported for inherent associated calls".to_owned().into());
        }
        let selector = self
            .trait_selector(module, &path.trait_path)
            .ok_or_else(|| {
                format!(
                    "'{}' is not a visible trait or implementation provider",
                    path.trait_path.join("::")
                )
            })?;
        let (trait_id, _) = selector;
        let trait_name = &self.traits[trait_id].declaration.name;
        let decl=&self.traits[trait_id].declaration;
        let input_arity=decl.input_generics().len();
        let arity=if decl.associated.is_some() && input_arity>0 && path.arguments.len()==input_arity {
            input_arity
        } else { decl.generics.len() };
        let arguments = self
            .trait_argument_keys(module, &path.arguments, arity, None)
            .ok_or_else(|| {
                format!("trait '{trait_name}' needs {arity} supported concrete type arguments")
            })?;
        self.select_trait_method(
            module,
            selector,
            &path.method,
            path.target.as_deref(),
            Some(&arguments),
            || {
                let mut spelling = format!(
                    "{}::<{}>::",
                    path.trait_path.join("::"),
                    arguments.join(", ")
                );
                if let Some(target) = &path.target {
                    spelling.push_str(target);
                    spelling.push_str("::");
                }
                spelling.push_str(&path.method);
                spelling
            },
        )
    }

    pub(crate) fn method_denial(&self, from: usize, id: usize) -> Option<&'static str> {
        let &(owner, visibility) = self.method_visibility.get(&id)?;
        (!self.visible(from, owner, visibility)).then(|| visibility.denial())
    }

    pub(crate) fn trait_method_denial(
        &self,
        from: usize,
        trait_id: usize,
        name: &str,
    ) -> Option<&'static str> {
        let entry = self.traits.get(trait_id)?;
        let method = entry
            .declaration
            .methods
            .iter()
            .find(|method| method.function.name == name)?;
        let visibility = entry.visibility.min(method.visibility.unwrap_or_default());
        (!self.visible(from, entry.module, visibility)).then(|| visibility.denial())
    }

    fn select_trait_method(
        &self,
        module: usize,
        (trait_id, provider): (usize, Option<usize>),
        method: &str,
        target_name: Option<&str>,
        arguments: Option<&[String]>,
        spelling: impl FnOnce() -> String,
    ) -> Result<usize, TraitLookupError> {
        if let Some(reason) = self.trait_method_denial(module, trait_id, method) {
            return Err(format!("method '{}' {reason}", spelling()).into());
        }
        if self.traits[trait_id].declaration.methods.iter()
            .any(|entry| entry.function.name==method && entry.function.trait_bound.is_some())
        {
            return Err("a method-bound trait method requires a direct dot call with its concrete input".to_owned().into());
        }
        let target_name = target_name.map(|name| {
            if traits::is_named_concrete(name) {
                traits::canonical_name(name).into()
            } else {
                self.record_key(module, &[name.into()])
                    .unwrap_or_else(|| name.into())
            }
        });
        let candidates = self
            .trait_methods
            .get(&(trait_id, method.into()))
            .into_iter()
            .flatten()
            .filter(|entry| {
                (target_name.is_none() || entry.target_name == target_name)
                    && arguments.is_none_or(|args| {
                        let declaration=&self.traits[trait_id].declaration;
                        let input_arity=declaration.input_generics().len();
                        if declaration.associated.is_some() {
                            args.get(..input_arity).is_some_and(|inputs|entry.arguments.get(..input_arity)==Some(inputs))
                        } else { entry.arguments==args }
                    })
                    && self.implementation_visible(module, entry.implementation, provider)
            });
        let mut denied = None;
        let mut candidates =
            candidates.filter(|entry| match self.method_denial(module, entry.function) {
                Some(reason) => {
                    denied = Some(reason);
                    false
                }
                None => true,
            });
        let Some(first) = candidates.next() else {
            return Err(match denied {
                Some(reason) => format!("method '{}' {reason}", spelling()),
                None => format!("'{}' has no supported concrete implementation", spelling()),
            }
            .into());
        };
        if let Some(second) = candidates.next() {
            if self.scoped.has_exports {
                let ids = [first, second]
                    .into_iter()
                    .chain(candidates)
                    .map(|entry| entry.implementation)
                    .collect();
                return Err(self.ambiguous(&spelling(), ids));
            }
            let selector = if self.traits[trait_id].declaration.generics.is_empty() {
                "Trait::Type::method"
            } else {
                "Trait::<Args>::Type::method"
            };
            return Err(format!(
                "'{}' matches more than one implementation. Select one with {selector} for named concrete targets",
                spelling()
            ).into());
        }
        let decl=&self.traits[trait_id].declaration;
        let input_arity=decl.input_generics().len();
        if decl.associated.is_some() && arguments.is_some_and(|args|args.len()>input_arity && first.arguments!=args) {
            return Err("selected implementation does not satisfy its associated output constraint".to_owned().into());
        }
        Ok(first.function)
    }

    fn trait_argument_keys(
        &self,
        module: usize,
        args: &[syntax::Type],
        arity: usize,
        parameter_in_scope: Option<&str>,
    ) -> Option<Vec<String>> {
        if args.len() != arity {
            return None;
        }
        let record = |path: &[String]| {
            if let [name] = path
                && parameter_in_scope == Some(name.as_str())
            {
                return None;
            }
            self.record_key(module, path)
        };
        args.iter()
            .map(|arg| traits::concrete_type_key(arg, &record))
            .collect()
    }

    /// Visibility written on an inherent member, before capping access by
    /// the receiver's visibility. Reflective registries can distinguish
    /// intentionally public methods from private helpers without changing access.
    pub fn declared_method_visibility(&self, function: usize) -> Option<Visibility> {
        self.declared_method_visibility.get(&function).copied()
    }

    pub fn generated_origin(&self, span: Span) -> Option<(String, &ExpansionRecord)> {
        let expansion = self.expansions.iter().find(|entry| entry.generated_file == span.file)?;
        let name = self.macros.iter().find(|entry| entry.span == expansion.definition).map(|entry| {
            let name = match &entry.kind {
                MacroKind::Pattern(declaration) => &declaration.name,
                MacroKind::Procedural(declaration) => &declaration.name,
            };
            format!("{}::{name}", self.qualified_module(entry.module))
        }).unwrap_or_else(|| expansion.name.clone());
        Some((name, expansion))
    }

    pub fn qualified_module(&self, module: usize) -> String {
        let root = self.modules[module].root;
        let mut name = self.modules[root].name.clone();
        for part in self.module_path(module) {
            name.push_str("::");
            name.push_str(&part);
        }
        name
    }

    fn qualified_trait(&self, id: usize) -> String {
        let entry = &self.traits[id];
        format!(
            "{}::{}",
            self.qualified_module(entry.module),
            entry.declaration.name
        )
    }

    pub(crate) fn visible(&self, from: usize, owner: usize, visibility: Visibility) -> bool {
        match visibility {
            Visibility::Export => true,
            Visibility::Package => self.modules[from].root == self.modules[owner].root,
            Visibility::Private => from == owner,
        }
    }

    // Resolve the terminal namespace only. Every prefix is an ordinary
    // module/type path. Look at all provisional imports in this spelling,
    // rather than treating the first parsed alias as both namespaces.
    fn resolve_component(
        &self, from: usize, current: usize, name: &str, first: bool,
        skip: Option<usize>, namespace: NameNamespace,
        import: &mut impl FnMut(usize, NameNamespace) -> Result<(Target, Visibility), String>,
    ) -> Result<(Target, Visibility), String> {
        let scope = &self.modules[current];
        let mut rejected = None;
        let mut local = |owner: usize, exported_only: bool| -> Result<Option<(Target, Visibility)>, String> {
            let module = &self.modules[owner];
            let names = if namespace == NameNamespace::Macro { &module.macro_names } else { &module.names };
            let direct = names.get(name).filter(|binding| matches!(binding.symbol, Symbol::Definition(_)));
            let aliases = module.import_names.get(name).into_iter().flatten();
            let mut found = None;
            for binding in direct.into_iter().chain(aliases) {
                if exported_only && !binding.visibility.is_exported() { continue; }
                let (target, visibility) = match binding.symbol {
                    Symbol::Definition(target) => (target, binding.visibility),
                    Symbol::Import(id) => {
                        if Some(id) == skip { continue; }
                        match import(id, namespace) {
                            Ok((target, visibility)) => (target, if owner == from && skip.is_some() {
                                visibility
                            } else { binding.visibility.min(visibility) }),
                            Err(error) => { if rejected.is_none() { rejected = Some(error); } continue; }
                        }
                    }
                };
                if !namespace.accepts(target) { continue; }
                if !self.visible(from, owner, binding.visibility) {
                    return Err(format!("'{}::{name}' {}", self.qualified_module(owner), binding.visibility.denial()));
                }
                if found.is_some() {
                    return Err(format!("ambiguous {} name '{name}' in module '{}'",
                        if namespace == NameNamespace::Macro { "macro" } else { "ordinary" },
                        self.qualified_module(owner)));
                }
                found = Some((target, visibility));
            }
            Ok(found)
        };
        if let Some(target) = local(current, false)? { return Ok(target); }
        if namespace == NameNamespace::Value && first && self.ambiguous_module_start(from, name) {
            return Err(format!("ambiguous module path '{name}': a dependency and a package module share this name. Use pkg:: for the local module or dep:: for the dependency"));
        }
        if namespace == NameNamespace::Value && let Some(binding) = scope.children.get(name) {
            if !self.visible(from, current, binding.visibility) {
                return Err(format!("'{}::{name}' {}", self.qualified_module(current), binding.visibility.denial()));
            }
            if let Symbol::Definition(target) = binding.symbol { return Ok((target, binding.visibility)); }
        }
        if scope.namespace && self.extern_packages.get(&scope.name) == Some(&scope.root)
            && self.namespaces[&scope.root] == current
            && let Some(target) = local(scope.root, true)? {
            return Ok(target);
        }
        if namespace == NameNamespace::Value && first {
            let root = self.root_namespace(current);
            if let Some(binding) = self.modules[root].children.get(name) {
                if !self.visible(from, root, binding.visibility) {
                    return Err(format!("'{}::{name}' {}", self.qualified_module(root), binding.visibility.denial()));
                }
                if let Symbol::Definition(target) = binding.symbol { return Ok((target, binding.visibility)); }
            }
            if let Some(dependency) = self.dependency(current, name) {
                return Ok((Target::Module(dependency), Visibility::Export));
            }
        }
        Err(rejected.unwrap_or_else(|| {
            if Some(current) == self.os_module {
                format!("operating-system service 'std::os::{name}' is not implemented by this frontend")
            } else if self.extern_packages.contains_key(name) && first {
                format!("package '{name}' is not a direct dependency")
            } else {
                format!("no {} '{name}' in module '{}'", if namespace == NameNamespace::Macro { "macro" } else { "item" }, self.qualified_module(current))
            }
        }))
    }

    fn resolve_path(
        &self,
        from: usize,
        path: &[String],
        skip_import: Option<usize>,
        namespace: NameNamespace,
        mut import: impl FnMut(usize, NameNamespace) -> Result<(Target, Visibility), String>,
    ) -> Result<(Target, Visibility), String> {
        self.resolve_path_inner(from, path, skip_import, namespace, &mut import, 0)
    }

    fn resolve_path_inner(
        &self,
        from: usize,
        path: &[String],
        skip_import: Option<usize>,
        namespace: NameNamespace,
        import: &mut impl FnMut(usize, NameNamespace) -> Result<(Target, Visibility), String>,
        depth: usize,
    ) -> Result<(Target, Visibility), String> {
        if depth >= 128 {
            return Err("type alias cycle or dependency chain exceeds the resolver limit".into());
        }
        if let Some(qualified) = modules::numeric_type_path(path) {
            return self.resolve_path_inner(from, &qualified, skip_import, namespace, import, depth + 1);
        }
        let (mut current, offset) = self.path_start(from, path)?;
        let mut components = path[offset..].iter().peekable();
        if components.peek().is_none() && offset != 0 {
            if namespace == NameNamespace::Macro { return Err("module path does not name a macro".into()); }
            return Ok((Target::Module(current), Visibility::Export));
        }
        while let Some(component) = components.next() {
            let first = offset == 0 && components.len() + 1 == path.len();
            let lane = if components.peek().is_none() { namespace } else { NameNamespace::Value };
            let (target, ceiling) = self.resolve_component(from, current, component, first, skip_import, lane, import)?;
            // The standard library may discover hosted helpers without an application
            // actually importing them. Reject OS access at the application boundary.
            if matches!(target, Target::Module(module) if Some(module) == self.os_module)
                && self.target == TargetKind::Freestanding
                && !self.is_std_module(from)
            {
                return Err("'std::os' requires a hosted target; freestanding projects have no operating-system capability".into());
            }
            if let Target::Module(module) = target
                && self.target == TargetKind::Freestanding
                && !self.is_std_module(from)
                && self.is_std_module(module)
            {
                let name = self.qualified_module(module);
                if matches!(
                    name.as_str(),
                    "std::compress::zstd"
                        | "std::compress::deflate"
                        | "std::parallel"
                        | "std::thread"
                        | "std::crypto"
                        | "std::crypto::random"
                        | "std::crypto::hash"
                        | "std::crypto::aead"
                ) {
                    return Err(format!("'{name}' requires a hosted target"));
                }
            }
            if components.peek().is_none() {
                return Ok((target, ceiling));
            }
            let mut next = target;
            for hops in depth..128 {
                let Target::TypeAlias(id) = next else { break };
                let (owner, _, ty) = &self.type_aliases[id];
                let syntax::TypeKind::Named(path) = &ty.kind else {
                    break;
                };
                next = self
                    .resolve_path_inner(*owner, path, None, NameNamespace::Value, import, hops + 1)?
                    .0;
            }
            if namespace == NameNamespace::Macro && !matches!(next, Target::Module(_)) {
                return Err(format!("'{component}' is not a module; macros have no associated member lookup"));
            }
            match next {
                Target::Module(index) => current = index,
                Target::Provider(id) => {
                    let name = components.next().expect("provider method path");
                    if components.next().is_some() {
                        return Err("provider functions have no nested items".into());
                    }
                    let method = self.providers[id].declaration.methods.iter().position(|m| &m.function.name == name)
                        .ok_or_else(|| format!("provider '{}' has no function '{name}'", self.providers[id].declaration.name))?;
                    // Method references are valid interface names even if the
                    // current target has no provider. Calling resolves its ID.
                    return Ok((Target::ProviderMethod(id,method),ceiling));
                }
                Target::Standard(StandardItem::InlineString, owner)
                    if let Some(capacity) = components
                        .peek()
                        .and_then(|name| syntax::capacity_value(name)) =>
                {
                    components.next();
                    let method = components.next().map(String::as_str);
                    if components.next().is_some() {
                        return Err(format!("InlineString<{capacity}> has no such nested item"));
                    }
                    return self
                        .lookup_inline_string_member(owner, capacity, method)
                        .map(|target| (target, ceiling));
                }
                Target::ValueFunction(id) => {
                    let values = components
                        .next()
                        .and_then(|name| syntax::value_arguments(name))
                        .ok_or_else(|| {
                            format!("'{component}' requires a compile-time integer arguments")
                        })?;
                    if components.next().is_some() {
                        return Err(format!("'{component}' has no nested items"));
                    }
                    return self.value_functions[id]
                        .instances
                        .get(&values)
                        .copied()
                        .map(|index| (Target::Function(index), ceiling))
                        .ok_or_else(|| {
                            format!("'{component}' has no value specialization for {:?}", values)
                        });
                }
                Target::Function(_) | Target::BoundFunction(_) => {
                    return Err(format!(
                        "'{component}' is a function, so it has no nested items"
                    ));
                }
                Target::Record(id) if self.records[id].declaration.capacity_param.is_some()
                    && let Some(capacity) = components.peek().and_then(|name| syntax::capacity_value(name)) =>
                {
                    components.next();
                    let instance = self.capacity_records.get(&(id,capacity)).copied()
                        .ok_or_else(||format!("'{component}' has no record specialization for {capacity}"))?;
                    let Some(method)=components.next() else {
                        return Ok((Target::Record(instance),ceiling));
                    };
                    if components.next().is_some() {
                        return Err("capacity record has no such nested items".into());
                    }
                    let function=self.inherent_associated_function(from,instance,method)
                        .ok_or_else(||format!("capacity record '{component}' has no associated function '{method}'"))?;
                    if let Some(reason)=self.method_denial(from,function) {
                        return Err(reason.to_owned());
                    }
                    let visibility = self.method_visibility.get(&function)
                        .map(|&(_, visibility)| visibility)
                        .ok_or_else(|| "associated function visibility is not registered".to_owned())?;
                    return Ok((Target::Function(function),ceiling.min(visibility)));
                }
                Target::Record(id) if components.len() == 1
                    && let Some(function) = self.inherent_associated_function(from,id, components.peek().unwrap()) =>
                {
                    if let Some(reason) = self.method_denial(from, function) {
                        return Err(reason.to_owned());
                    }
                    // During staged macro expansion the function entries are
                    // temporarily moved out, but registered method visibility
                    // remains available. Do not index the empty function table.
                    let visibility = self.method_visibility.get(&function)
                        .map(|&(_, visibility)| visibility)
                        .ok_or_else(|| "associated function visibility is not registered".to_owned())?;
                    return Ok((Target::Function(function), ceiling.min(visibility)));
                }
                Target::Record(id) if let Some(variants) = self.enums.get(&id) => {
                    let variant = components.next().expect("variant path");
                    let (index, declaration) = variants
                        .iter()
                        .enumerate()
                        .find(|(_, item)| &item.name == variant)
                        .ok_or_else(|| format!("enum '{component}' has no variant '{variant}'"))?;
                    let visibility = self.records[id]
                        .visibility
                        .min(declaration.visibility.unwrap_or(Visibility::Export));
                    if !self.visible(from, self.records[id].module, visibility) {
                        return Err(format!(
                            "variant '{component}::{variant}' {}",
                            visibility.denial()
                        ));
                    }
                    if components.peek().is_some() {
                        return Err(format!("variant '{variant}' has no nested items"));
                    }
                    return Ok((
                        Target::Variant(id, index),
                        ceiling.min(visibility),
                    ));
                }
                Target::Trait(_)
                | Target::ProviderMethod(..)
                | Target::Macro(_)
                | Target::Standard(..)
                | Target::Record(_)
                | Target::Static(_)
                | Target::Variant(..)
                | Target::TypeAlias(_)
                | Target::CAlias(_)
                | Target::CConstant(_)
                | Target::Proof(_) => {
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
    files: HashMap<FileIdentity, CachedSyntax>,
    expansions: staging::ExpansionCache,
    shaders: crate::shader::ShaderCache,
}

impl ParseCache {
    pub(crate) fn inventory(&self) -> (usize, usize, usize) {
        (
            self.files.len(),
            self.files.values().map(|entry| entry.text.len()).sum(),
            self.expansions.entry_count(),
        )
    }
}

struct CachedSyntax {
    file: usize,
    source_os: SourceOs,
    shader_backend_key: u8,
    feature_key: [u8; 32],
    text: Arc<String>,
    body: Module,
    has_staging: bool,
    std_hints: modules::StdHints,
    diagnostics: Vec<Diagnostic>,
    paths: Arc<Vec<modules::PathRequest>>,
    capacity_uses: Arc<Vec<syntax::CapacityUse>>,
}

pub fn load(path: &Path, sources: &mut Sources) -> (Project, Vec<Diagnostic>) {
    load_cached_with_externs(
        path,
        sources,
        None,
        &BTreeMap::new(),
        None,
        None,
        LoadOptions::default(),
    )
}

pub fn load_cached(
    path: &Path,
    sources: &mut Sources,
    cache: &mut ParseCache,
) -> (Project, Vec<Diagnostic>) {
    load_cached_with_externs(
        path,
        sources,
        Some(cache),
        &BTreeMap::new(),
        None,
        None,
        LoadOptions::default(),
    )
}

#[derive(Default)]
pub(crate) struct LoadOptions<'a> {
    pub value_requests: Option<&'a std::collections::BTreeSet<ValueRequest>>,
    pub syntax_cache: Option<&'a Path>,
    pub os: SourceOs,
    pub c_headers: Option<&'a HeaderOptions>,
    pub firmware: Option<crate::target::FirmwareTarget>,
    pub external_target: Option<&'a ExternalTarget>,
    pub shader_backend: Option<&'a crate::shader::ShaderBackend>,
    pub native_shader_default: bool,
    pub detailed_timings: bool,
}

pub(crate) fn load_cached_with_externs(
    path: &Path,
    sources: &mut Sources,
    cache: Option<&mut ParseCache>,
    externs: &BTreeMap<String, PathBuf>,
    packages: Option<&PackageGraph>,
    entry_text: Option<String>,
    options: LoadOptions<'_>,
) -> (Project, Vec<Diagnostic>) {
    let start = Instant::now();
    let firmware = options
        .firmware
        .or_else(|| packages.and_then(|graph| graph.firmware));
    let ape = packages.is_some_and(|graph| graph.ape);
    let manifest_target = packages.and_then(|graph| {
        graph
            .target
            .or(graph.firmware.map(|_| TargetKind::Freestanding))
            .or(ape.then_some(TargetKind::Hosted))
    }).or(firmware.map(|_| TargetKind::Freestanding))
        .or(options.external_target.map(|target| target.environment));
    // Choose a platform default only for an ordinary hosted native Mac
    // compiler. External targets and freestanding/firmware/APE projects retain
    // the previous portable default; explicit shader selections are untouched.
    let default_metal = options.native_shader_default
        && cfg!(all(target_os = "macos", target_arch = "aarch64"))
        && options.os == SourceOs::Macos
        && options.external_target.is_none()
        && firmware.is_none()
        && !ape
        && manifest_target != Some(TargetKind::Freestanding);
    let mut loader = Loader {
        header_dirs: options
            .c_headers
            .map(|h| h.include_dirs.clone())
            .unwrap_or_default(),
        project: Project {
            shader_backend: if default_metal {crate::shader::ShaderBackend::Metal} else {options.shader_backend.cloned().unwrap_or_default()},
            source_os: if firmware.is_some() || manifest_target == Some(TargetKind::Freestanding) {
                SourceOs::Other
            } else {
                options.os
            },
            entry_kind: packages.map(|graph| graph.root.kind),
            target: manifest_target.unwrap_or_default(),
            c_abi: if ape {
                CAbi::Sysv64
            } else if let Some(target) = options.external_target {
                target.abi
            } else {
                firmware.map_or_else(CAbi::default, |target| target.c_abi())
            },
            external_target: options.external_target.cloned(),
            assets: AssetInputs::new(packages.map_or_else(AssetLimits::default, |graph| graph.asset_limits)),
            ape,
            firmware,
            ..Project::default()
        },
        diagnostics: Vec::new(),
        files: HashMap::new(),
        source_fragment_bytes: 0,
        source_fragments: 0,
        sources,
        cache,
        syntax_cache: options.syntax_cache,
        default_metal,
        shader_dxc: match options.shader_backend {Some(crate::shader::ShaderBackend::D3d12{dxc})=>Some(crate::shader::DxcTarget::new(dxc)),_=>None},
        external_target: options.external_target.cloned(),
        target_directive: None,
        manifest_target,
        impls: Vec::new(),
        inherent_impls: Vec::new(),
        pending_inherent_method_bounds: Vec::new(),
        impl_uses: Vec::new(),
        attributes: Vec::new(),
        declaration_macros: Vec::new(),
        // Visit every source expression for the APE inline-C gate, including
        // unused functions and syntax produced by macro expansion.
        needs_staging: ape,
        std_hints: modules::StdHints::default(),
        std_discovery: modules::StdDiscovery::Lazy,
        eager_std_reexports: options.external_target.is_some()
            || options.value_requests.is_some_and(|requests|!requests.is_empty())
            || options.c_headers.is_some_and(|headers|!headers.contracts.is_empty()),
        lazy_std_facades: Default::default(),
        dormant_std_reexports: Default::default(),
        syntax_globs: Vec::new(),
        package_globs: Vec::new(),
        entry_text,
        path_requests: Vec::new(),
        capacity_uses: Vec::new(),
        discovered_paths: 0,
        directories: HashMap::new(),
        package_dirs: packages.map(|graph| &graph.package_dirs),
        disk_collisions: std::collections::BTreeSet::new(),
    };
    if let Some(name) = options.external_target.and_then(|t| t.name.as_deref())
        && crate::target::reserved_provider_target_name(name)
    {
        loader.diagnostics.push(Diagnostic::error("HUE-R008",
            format!("external target name '{name}' is reserved for a built-in target selector"), Span::default()));
    }
    if let Some(target) = options.external_target {
        if manifest_target != Some(target.environment) {
            loader.diagnostics.push(Diagnostic::error("HUE-R008",
                "external target environment conflicts with the package environment", Span::default()));
        }
        if target.capabilities.contains("static_slots") && !target.static_slots() {
            loader.diagnostics.push(Diagnostic::error("HUE-R008",
                "static_slots requires a pure external freestanding target without a reviewed native provider", Span::default()));
        }
        if target.environment==TargetKind::Freestanding {
            if firmware.is_some() || ape || !matches!(target.abi,CAbi::Sysv64|CAbi::Aapcs64)
                || target.capabilities.contains("heap")
            {
                loader.diagnostics.push(Diagnostic::error("HUE-R008",
                    "external freestanding targets currently require allocation-free ELF LP64 code without a built-in firmware recipe or APE", Span::default()));
            }
        }
    }
    if firmware.is_some() && manifest_target != Some(TargetKind::Freestanding) {
        loader.diagnostics.push(Diagnostic::error("HUE-R008",
            "firmware requires the freestanding build environment", Span::default()));
    }
    if let Some(target) = options.external_target
        && let Some(firmware) = firmware
        && target.abi != firmware.c_abi()
    {
        loader.diagnostics.push(Diagnostic::error(
            "HUE-R008",
            format!(
                "external target requires {}, but firmware target '{}' requires {}",
                target.abi.name(),
                firmware.name(),
                firmware.c_abi().name(),
            ),
            Span::default(),
        ));
    }
    if let Some(target) = options.external_target
        && ape
        && target.abi != CAbi::Sysv64
    {
        loader.diagnostics.push(Diagnostic::error(
            "HUE-R008",
            "external target requires a non-SysV ABI incompatible with target 'ape'",
            Span::default(),
        ));
    }
    let entry_start = Instant::now();
    let entry = entry_path(path);
    loader.project.load_time += entry_start.elapsed();
    match entry {
        Ok(path) => {
            let dir = path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            let source_root = packages.map_or(dir.as_path(), |packages| {
                packages.root.source_root.as_path()
            });
            let module = loader.mount_package("pkg".into(), path, source_root);
            loader.read_module(module, None);
            loader.mount_external_targets(options.external_target, module);
            if ape && (firmware.is_some() || manifest_target != Some(TargetKind::Hosted)) {
                loader.diagnostics.push(Diagnostic::error(
                    "HUE-R008",
                    "target 'ape' requires a hosted environment without firmware",
                    Span::new(loader.project.modules[module].file, 0, 0),
                ));
            }
            loader.relabel_direct_std(module);
            if loader.project.std_root == Some(module) {
                loader.discover_standard_modules(module);
            }
            if let Some(packages) = packages {
                loader.load_package_graph(module, packages);
            } else {
                loader.load_external_packages(externs);
            }
            loader.discover_paths();
            if !ape
                && loader.diagnostics.is_empty()
                && (!loader.project.c_modules.is_empty()
                    || options.c_headers.is_some_and(|h| !h.contracts.is_empty()))
            {
                let headers = Instant::now();
                headers::load(
                    &mut loader,
                    options.c_headers.unwrap_or(&HeaderOptions::default()),
                );
                loader.project.c_header_time = headers.elapsed();
            }
            macro_rules! measure_scope {
                ($field:ident, $call:expr) => {{
                    let started=options.detailed_timings.then(Instant::now);
                    $call;
                    if let Some(started)=started {loader.project.$field+=started.elapsed();}
                }};
            }
            loader.resolve_syntax_globs();
            loader.resolve_package_globs();
            if !loader.project.macro_role_alternates.is_empty() && loader.diagnostics.is_empty() {
                loader.resolve_imports(false);
                loader.validate_macro_roles();
            }
            if !loader.declaration_macros.is_empty() && loader.diagnostics.is_empty() {
                loader.resolve_imports(false);
                measure_scope!(macro_expansion_scope_time, staging::expand_declaration_macros(&mut loader));
                loader.discover_paths();
            }
            measure_scope!(generic_specialization_scope_time, value_generics::seed_requests(&mut loader, options.value_requests));
            if (!loader.attributes.is_empty() || !loader.capacity_uses.is_empty()
                || loader.project.records.iter().any(|record| record.declaration.fields.iter().any(|field| field.default.is_some())))
                && loader.diagnostics.is_empty()
            {
                loader.resolve_imports(false);
                measure_scope!(generic_specialization_scope_time, value_generics::specialize(&mut loader));
                measure_scope!(generic_specialization_scope_time, capacity_records::specialize(&mut loader));
                measure_scope!(generic_specialization_scope_time, staging::specialize_inline_strings(&mut loader));
                measure_scope!(macro_expansion_scope_time, staging::expand_record_attributes(&mut loader));
                loader.discover_paths();
                if !loader.capacity_uses.is_empty() && loader.diagnostics.is_empty() {
                    loader.resolve_imports(false);
                    measure_scope!(generic_specialization_scope_time, value_generics::specialize(&mut loader));
                    measure_scope!(generic_specialization_scope_time, capacity_records::specialize(&mut loader));
                    measure_scope!(generic_specialization_scope_time, staging::specialize_inline_strings(&mut loader));
                }
            }
            loader.resolve_imports(false);
            loader.resolve_providers();
            loader.resolve_imports(true);
            if !loader.project.macro_role_alternates.is_empty() && loader.diagnostics.is_empty() { loader.validate_macro_roles(); }
            loader.record_qualified_dependencies();
            loader.validate_allocator_scopes();
            loader.validate_application_icon();
            measure_scope!(generic_specialization_scope_time, loader.resolve_inherent_impls(options.value_requests));
            measure_scope!(macro_expansion_scope_time, staging::expand_project(&mut loader));
            measure_scope!(generic_specialization_scope_time, value_generics::seed_requests(&mut loader, options.value_requests));
            measure_scope!(generic_specialization_scope_time, value_generics::specialize(&mut loader));
            measure_scope!(generic_specialization_scope_time, capacity_records::specialize(&mut loader));
            measure_scope!(generic_specialization_scope_time, staging::specialize_inline_strings(&mut loader));
            measure_scope!(generic_specialization_scope_time, loader.resolve_inherent_impls(options.value_requests));
            measure_scope!(generic_specialization_scope_time, associated::lower(&mut loader,options.value_requests));
            for declaration in &loader.project.traits {
                traits::validate_declaration(
                    &declaration.declaration,
                    declaration.span,
                    &mut loader.diagnostics,
                    &|path| loader.project.record_key(declaration.module, path),
                );
            }
            loader.resolve_impls();
            loader.resolve_thread_copy();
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
        .saturating_sub(project.syntax_cache_time)
        .saturating_sub(project.load_time)
        .saturating_sub(project.c_header_time);
    (loader.project, loader.diagnostics)
}

fn entry_path(path: &Path) -> Result<PathBuf, String> {
    if !path.is_dir() {
        return Ok(path.to_path_buf());
    }
    conventional_entry(path, None, false)
}

/// Choose a filesystem entry when a manifest does not specify one. A dependency
/// needs a source library. A project can also have a default executable.
pub fn conventional_entry(
    package: &Path,
    source_root: Option<&Path>,
    dependency: bool,
) -> Result<PathBuf, String> {
    let nested = package.join("src");
    let root = if let Some(root) = source_root {
        root
    } else {
        let has_entry =
            |dir: &Path| dir.join("main.hue").is_file() || dir.join("lib.hue").is_file();
        match (has_entry(package), has_entry(&nested)) {
            (true, true) => {
                return Err(format!(
                    "project '{}' has entries both at the root and under src; choose a source root or entry file",
                    package.display()
                ));
            }
            (false, true) => &nested,
            _ => package,
        }
    };
    let entry = root.join("main.hue");
    if !dependency && entry.is_file() {
        return Ok(entry);
    }
    let entry = root.join("lib.hue");
    if entry.is_file() {
        return Ok(entry);
    }
    let expected = if dependency {
        "lib.hue"
    } else {
        "main.hue or lib.hue"
    };
    Err(format!(
        "project '{}' needs {expected} in its source root",
        root.display()
    ))
}

fn standard_entry() -> Result<PathBuf, String> {
    if let Some(root) = crate::installation::portable_root()? {
        let entry = crate::installation::portable_std(&root)?;
        return if entry.is_file() {
            Ok(entry)
        } else {
            Err(
                "Hue's bundled standard library is missing. Extract the complete Hue package."
                    .into(),
            )
        };
    }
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
    let installed = crate::installation::installed_std().into_iter();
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

impl Project {
    fn method_bound_trait(&self,module:usize,bound:&syntax::Type)->Option<usize> {
        let (path,args)=traits::trait_reference(bound)?;
        if !args.is_empty() || matches!(&bound.kind,syntax::TypeKind::AssociatedRef { .. }){return None;}
        match self.lookup(module,path).ok()?.0 {
            Target::Trait(id) if self.traits[id].declaration.generics.is_empty()
                && self.traits[id].declaration.associated.is_none()
                && !traits::has_concrete_model_contracts(&self.traits[id].declaration)
                && self.traits[id].declaration.methods.iter().all(|method|method.function.generics.is_empty()) => Some(id),
            _=>None,
        }
    }
}

struct Loader<'a> {
    header_dirs: Vec<PathBuf>,
    project: Project,
    diagnostics: Vec<Diagnostic>,
    files: HashMap<FileIdentity, usize>,
    source_fragment_bytes: usize,
    source_fragments: usize,
    sources: &'a mut Sources,
    cache: Option<&'a mut ParseCache>,
    syntax_cache: Option<&'a Path>,
    default_metal: bool,
    shader_dxc: Option<Result<crate::shader::DxcTarget,String>>,
    external_target: Option<ExternalTarget>,
    target_directive: Option<Span>,
    manifest_target: Option<TargetKind>,
    impls: Vec<(usize, Span, Visibility, ImplDecl)>,
    inherent_impls: Vec<(usize, Visibility, InherentImplDecl)>,
    pending_inherent_method_bounds: Vec<PendingBoundMethod>,
    impl_uses: Vec<(usize, Span, syntax::Type, syntax::Type)>,
    attributes: Vec<(usize, Option<usize>, Option<usize>, Attribute)>,
    declaration_macros: Vec<(usize, Attribute)>,
    needs_staging: bool,
    std_hints: modules::StdHints,
    std_discovery: modules::StdDiscovery,
    /// Loader-local demand policy, never cached or visible to users.
    eager_std_reexports: bool,
    lazy_std_facades: std::collections::BTreeSet<usize>,
    dormant_std_reexports: std::collections::BTreeSet<usize>,
    syntax_globs: Vec<(usize, Visibility, Span)>,
    package_globs: Vec<(usize, Visibility, Span, Vec<String>)>,
    entry_text: Option<String>,
    path_requests: Vec<(usize, modules::PathRequest)>,
    capacity_uses: Vec<(usize, syntax::CapacityUse)>,
    discovered_paths: usize,
    directories: HashMap<PathBuf, modules::Directory>,
    package_dirs: Option<&'a std::collections::BTreeSet<PathBuf>>,
    disk_collisions: std::collections::BTreeSet<(usize, String)>,
}

impl Loader<'_> {
    fn mount_external_targets(&mut self, target: Option<&ExternalTarget>, _root: usize) {
        let Some(target) = target else { return };
        for (name, path) in &target.modules {
            let (tokens, errors) = syntax::lex(0, name);
            let valid_identifier = tokens.len() == 2
                && tokens[0].kind == syntax::TokenKind::Ident
                && tokens[0].span == Span::new(0, 0, name.len())
                && errors.is_empty();
            if !valid_identifier
                || matches!(name.as_str(), "pkg" | "self" | "super" | "std" | "dep")
                || self.project.custom_roots.contains_key(name)
            {
                let span = self.empty_file_span(path);
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R008",
                    format!("external target root '{name}' is not a valid or unique source name"),
                    span,
                ));
                continue;
            }
            if !path.is_absolute() || path.extension().is_none_or(|ext| ext != "hue") {
                let span = self.empty_file_span(path);
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R008",
                    format!("external target module '{name}' must be an absolute .hue entry file"),
                    span,
                ));
                continue;
            }
            if !path.is_file() {
                let span = self.empty_file_span(path);
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R008",
                    format!(
                        "external target module '{name}' does not exist: {}",
                        path.display()
                    ),
                    span,
                ));
                continue;
            }
            let directory = path.parent().unwrap_or_else(|| Path::new("."));
            let root = self.mount_package(name.clone(), path.clone(), directory);
            self.project.custom_roots.insert(name.clone(), root);
            self.read_module(root, None);
        }
    }

    fn load_external_packages(&mut self, externs: &BTreeMap<String, PathBuf>) {
        for (name, path) in externs {
            let (tokens, errors) = syntax::lex(0, name);
            let valid_identifier = tokens.len() == 2
                && tokens[0].kind == syntax::TokenKind::Ident
                && tokens[0].span == Span::new(0, 0, name.len())
                && errors.is_empty();
            if !valid_identifier
                || matches!(name.as_str(), "pkg" | "self" | "super" | "std" | "dep")
            {
                let span = self.empty_file_span(path);
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R001",
                    format!("'{name}' is not a valid external package name"),
                    span,
                ));
                continue;
            }
            let dir = path.parent().unwrap_or_else(|| Path::new("."));
            let root = self.mount_package(name.clone(), path.clone(), dir);
            self.project.extern_packages.insert(name.clone(), root);
            self.read_module(root, None);
        }
    }

    fn load_standard_library(&mut self, span: Span, bare_name_only: bool) {
        let lookup_start = Instant::now();
        let selected = standard_entry();
        let lookup_time = lookup_start.elapsed();
        self.project.load_time += lookup_time;
        self.project.std_discovery_time += lookup_time;
        let path = match selected {
            Ok(path) => path,
            Err(_) if bare_name_only => return,
            Err(message) => {
                self.std_discovery = modules::StdDiscovery::Missing;
                self.diagnostics
                    .push(Diagnostic::error("HUE-R011", message, span));
                return;
            }
        };
        let dir = path
            .parent()
            .expect("absolute standard-library path")
            .to_path_buf();
        // The distributed library's implicit providers are covered by the
        // full-library regression. An arbitrary replacement may define global
        // implementations in unrelated files, so retain its original discovery.
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("std/src");
        let portable=crate::installation::portable_root().is_ok_and(|root|root.is_some());
        let shipped = portable
            || (path.file_name().is_some_and(|file| file == "lib.hue")
                && (dir == checkout
                    || dir
                        .canonicalize()
                        .is_ok_and(|p| checkout.canonicalize().is_ok_and(|c| p == c))));
        if bare_name_only && shipped {
            return;
        }
        let library = self.mount_package("std".into(), path, &dir);
        self.project.std_root = Some(library);
        self.project.distributed_std = shipped
            && (portable
                || std::env::var_os("HUE_STD_PATH").is_none());
        self.read_module(library, Some(span));
        if shipped {
            // std::alloc exports an impl. Keep scoped method selection and
            // coherence diagnostics independent of whether alloc was requested.
            self.project.scoped.has_exports = true;
        } else {
            self.discover_standard_modules(library);
        }
    }

    fn resolve_syntax_globs(&mut self) {
        let requests = std::mem::take(&mut self.syntax_globs);
        if requests.is_empty() {
            return;
        }
        let names = self
            .project
            .syntax_module
            .filter(|_| self.project.std_root.is_some())
            .map(|module| {
                let scope = &self.project.modules[module];
                scope.names.iter().chain(scope.macro_names.iter())
                    .filter(|(_, binding)| binding.visibility.is_exported())
                    .map(|(name, _)| name.to_owned())
                    .chain(scope.import_names.iter().filter(|(_, aliases)| aliases.iter().any(|binding| binding.visibility.is_exported()))
                        .map(|(name, _)| name.clone()))
                    .collect::<BTreeSet<_>>()
            });
        for (module, visibility, span) in requests {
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
                    visibility,
                ) {
                    self.project.imports.push(Import {
                        module,
                        visibility,
                        path: vec!["std".into(), "syntax".into(), name.clone()],
                        span,
                    });
                }
            }
        }
    }

    fn resolve_package_globs(&mut self) {
        for (module, visibility, span, prefix) in std::mem::take(&mut self.package_globs) {
            let resolved = self.project.lookup(module, &prefix);
            let package = prefix.last().expect("nonempty package path");
            let entry = self.project.extern_packages.get(package).copied();
            let target = match (resolved, entry) {
                (Ok((Target::Module(target), _)), Some(entry))
                    if self.project.namespaces[&entry] == target => entry,
                _ => {
                    self.diagnostics.push(Diagnostic::error("HUE-X010",
                        "glob import must select the public entry of a direct dependency package", span));
                    continue;
                }
            };
            let scope = &self.project.modules[target];
            let names = scope.names.iter().chain(scope.macro_names.iter())
                .filter(|(_, binding)| binding.visibility.is_exported())
                .map(|(name, _)| name.clone())
                .chain(scope.import_names.iter().filter(|(_, aliases)| aliases.iter().any(|binding| binding.visibility.is_exported()))
                    .map(|(name, _)| name.clone()))
                .collect::<BTreeSet<_>>();
            let mut entry_path = vec!["dep".to_owned(), package.clone()];
            entry_path.extend(self.project.module_path(target));
            for name in names {
                if self.insert_name(module, &name, span, Symbol::Import(self.project.imports.len()), visibility) {
                    let mut path = entry_path.clone();
                    path.push(name);
                    self.project.imports.push(Import { module, visibility, path, span });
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
        if parent.is_some()
            && self
                .project
                .std_root
                .is_some_and(|root| parent == Some(self.project.namespaces[&root]))
        {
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
            macro_names: BTreeMap::new(),
            import_names: BTreeMap::new(),
            children: BTreeMap::new(),
            namespace: false,
            directory: None,
        });
        id
    }

    fn read_module(&mut self, module: usize, declaration: Option<Span>) {
        self.read_module_at(module, declaration, None);
    }

    fn read_module_at(&mut self, module: usize, declaration: Option<Span>, target: Option<&Path>) {
        let path = self.project.modules[module].path.clone();
        let source_path = target.unwrap_or(&path);
        let shader = path.extension().is_some_and(|ext| ext == "huesl");
        let load_start = Instant::now();
        let source = (|| {
            if shader && !source_path.metadata()?.is_file() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "expected a regular shader source file",
                ));
            }
            let file = File::open(source_path)?;
            FileIdentity::of(source_path, &file).map(|identity| (file, identity))
        })();
        self.record_load(module, load_start.elapsed());
        let (mut source, identity) = match source {
            Ok(source) => source,
            Err(error) => {
                self.file_error(&path, declaration, error);
                return;
            }
        };
        if module == 0 && path.file_name().is_some_and(|name| name == "lib.hue") {
            let discovery = Instant::now();
            let direct_check = standard_entry().ok().and_then(|entry| {
                File::open(&entry)
                    .ok()
                    .and_then(|file| FileIdentity::of(&entry, &file).ok())
            });
            if direct_check.as_ref() == Some(&identity) {
                self.project.std_root = Some(module);
                self.project.modules[module].name = "std".into();
            }
            self.record_load(module, discovery.elapsed());
        }
        if let Some(previous) = self.files.get(&identity) {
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
        if shader {
            let namespace = self.project.namespaces[&self.project.modules[module].root];
            let root = &self.project.modules[namespace].path;
            let root = if root.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                root.clone()
            };
            let start = Instant::now();
            let cache = self.cache.as_deref_mut().map(|cache| &mut cache.shaders);
            let result = crate::shader::compile_module(source_path, &root, cache, self.shader_dxc.as_ref(), self.syntax_cache, matches!(self.project.shader_backend,crate::shader::ShaderBackend::Metal));
            self.record_load(module, start.elapsed());
            match result {
                Ok((text, hit)) => {
                    self.project.shader_cache_hits += usize::from(hit);
                    // Generated Hue enters the normal syntax, type, proof and native caches.
                    // Its virtual path distinguishes generated failures from shader diagnostics.
                    let generated = path.with_extension("huesl.generated.hue");
                    self.load_shared(module, generated, identity, text);
                }
                Err(error) => {
                    self.files.insert(identity, module);
                    self.shader_error(&root, declaration, error);
                }
            }
            return;
        }
        let load_start = Instant::now();
        let text = if module == 0
            && let Some(text) = self.entry_text.take()
        {
            text
        } else {
            let mut text = String::new();
            if let Err(error) = source.read_to_string(&mut text) {
                self.record_load(module, load_start.elapsed());
                self.file_error(&path, declaration, error);
                return;
            }
            text
        };
        self.record_load(module, load_start.elapsed());
        self.load_text(module, path, identity, text);
    }

    fn shader_error(
        &mut self,
        root: &Path,
        declaration: Option<Span>,
        error: crate::shader::ShaderError,
    ) {
        const MAX_SOURCE_BYTES: u64 = 1024 * 1024;
        // Diagnostic reads obey the same package boundary as shader inputs. On
        // filesystem errors, the import still supplies a usable source span.
        let source = root.canonicalize().ok().and_then(|root| {
            let path = error.path.canonicalize().ok()?;
            if !path.starts_with(&root)
                || !path.is_file()
                || path
                    .ancestors()
                    .skip(1)
                    .take_while(|ancestor| *ancestor != root)
                    .any(|ancestor| {
                        self.package_dirs
                            .is_some_and(|dirs| dirs.contains(ancestor))
                            || ancestor.join(PACKAGE_MANIFEST).is_file()
                    })
            {
                return None;
            }
            let file = File::open(&path).ok()?;
            if !file.metadata().ok()?.is_file() {
                return None;
            }
            let mut text = String::new();
            file.take(MAX_SOURCE_BYTES + 1)
                .read_to_string(&mut text)
                .ok()?;
            (text.len() as u64 <= MAX_SOURCE_BYTES).then_some((path, text))
        });
        let (span, at_shader) = if let Some((path, text)) = source {
            let mut start = error.offset.min(text.len());
            while !text.is_char_boundary(start) {
                start -= 1;
            }
            let end = start + text[start..].chars().next().map_or(0, char::len_utf8);
            let file = self.sources.add(path, text);
            (Span::new(file, start, end), true)
        } else {
            (
                declaration.unwrap_or_else(|| self.empty_file_span(&error.path)),
                false,
            )
        };
        let message = if at_shader {
            error.message
        } else {
            format!("{}: {}", error.path.display(), error.message)
        };
        let mut diagnostic = Diagnostic::error("HUE-R014", message, span);
        if let Some(declaration) = declaration.filter(|_| at_shader) {
            diagnostic.related.push(Related {
                span: declaration,
                message: "Shader module imported here".into(),
            });
        }
        self.diagnostics.push(diagnostic);
    }

    fn load_text(&mut self, module: usize, path: PathBuf, identity: FileIdentity, text: String) {
        let shared = self
            .cache
            .as_ref()
            .and_then(|cache| cache.files.get(&identity))
            .filter(|entry| entry.text.as_str() == text)
            .map_or_else(|| Arc::new(text), |entry| Arc::clone(&entry.text));
        self.load_shared(module, path, identity, shared);
    }

    fn load_shared(
        &mut self,
        module: usize,
        path: PathBuf,
        identity: FileIdentity,
        shared: Arc<String>,
    ) {
        let file = self.sources.add_shared(path, shared);
        self.project.modules[module].file = file;
        let body = self.source_syntax(module, file, &identity);
        self.files.insert(identity, module);
        let body = self.expand_source_fragments(module, body, 0);
        self.discover(module, body);
    }

    /// Same-module source fragments preserve each authored file's spans and
    /// participate in ordinary parsing, name resolution and dependency/cache
    /// invalidation. Includes are explicit source, not a macro filesystem API.
    fn expand_source_fragments(&mut self, module: usize, body: Module, depth: usize) -> Module {
        let mut items = Vec::new();
        for item in body.items {
            let ItemKind::Directive(ref directive) = item.kind else {
                items.push(item);
                continue;
            };
            if directive.name != "include_source" {
                items.push(item);
                continue;
            }
            let span = directive.span;
            let ExprKind::Text(requested) = &directive.argument.kind else {
                self.diagnostics.push(Diagnostic::error("HUE-R014", "#include_source requires one relative .hue file path", span));
                continue;
            };
            let requested = Path::new(requested);
            if depth >= 32 || self.source_fragments >= 256 || requested.is_absolute()
                || !requested.extension().is_some_and(|ext| ext == "hue")
                || requested.to_string_lossy().chars().any(|ch| ch.is_control())
            {
                self.diagnostics.push(Diagnostic::error("HUE-R014", "invalid or over-budget source fragment path", span));
                continue;
            }
            let directory = self.sources.files[span.file].path.parent().unwrap_or(Path::new("."));
            let path = directory.join(requested);
            let start = Instant::now();
            let opened = File::open(&path).and_then(|file| FileIdentity::of(&path, &file).map(|identity| (file, identity)));
            let (source, identity) = match opened {
                Ok(value) => value,
                Err(error) => {
                    self.file_error(&path, Some(span), error);
                    continue;
                }
            };
            if self.files.contains_key(&identity) {
                self.diagnostics.push(Diagnostic::error("HUE-R002", format!("source fragment '{}' already loaded; duplicates and cycles are not allowed", path.display()), span));
                continue;
            }
            let mut text = String::new();
            if let Err(error) = source.take(1024 * 1024 + 1).read_to_string(&mut text) {
                self.file_error(&path, Some(span), error);
                continue;
            }
            if text.len() > 1024 * 1024 || self.source_fragment_bytes.saturating_add(text.len()) > 8 * 1024 * 1024 {
                self.diagnostics.push(Diagnostic::error("HUE-R014", "source fragment exceeds the source inclusion budget", span));
                continue;
            }
            self.record_load(module, start.elapsed());
            self.source_fragments += 1;
            self.source_fragment_bytes += text.len();
            let shared = self.cache.as_ref().and_then(|cache| cache.files.get(&identity))
                .filter(|entry| entry.text.as_str() == text)
                .map_or_else(|| Arc::new(text), |entry| Arc::clone(&entry.text));
            let file = self.sources.add_shared(path, shared);
            self.files.insert(identity.clone(), module);
            let fragment = self.source_syntax(module, file, &identity);
            // Parser-generated companions belong to the original #threaded
            // expression, not an authored native interface in the fragment.
            // Require the typed origin and its private worker in this file.
            let workers: std::collections::BTreeSet<_> = fragment.items.iter().filter_map(|item| {
                let ItemKind::Function(function) = &item.kind else { return None; };
                match function.origin {
                    syntax::FunctionOrigin::ThreadWorker(id)
                        if item.visibility.is_private() && function.ffi.is_none() && function.foreign.is_none() => Some(id),
                    _ => None,
                }
            }).collect();
            fn ordinary(item: &Item, workers: &std::collections::BTreeSet<syntax::ThreadArtifactId>) -> bool {
                match &item.kind {
                    ItemKind::Directive(directive) => directive.name == "include_source",
                    ItemKind::CSource(_) | ItemKind::CImport { .. } | ItemKind::Ffi(_) => false,
                    ItemKind::Attributed { item, .. } => ordinary(item, workers),
                    ItemKind::UseGroup(items) => items.iter().all(|item| ordinary(item, workers)),
                    ItemKind::Function(f) => match f.origin {
                        syntax::FunctionOrigin::ThreadCopyBridge(id) => item.visibility.is_private()
                            && workers.contains(&id)
                            && f.foreign.as_ref().is_some_and(|d| d.contract && d.trust.is_none())
                            && f.ffi.as_ref().is_some_and(|i| i.abi == syntax::FfiAbi::C
                                && i.symbol.as_deref() == Some("hue_std_thread_dispatch_copy")
                                && i.library.is_none() && !i.export && !i.trusted_caller),
                        _ => f.foreign.is_none() && f.ffi.is_none(),
                    },
                    _ => true,
                }
            }
            if let Some(item) = fragment.items.iter().find(|item| !ordinary(item, &workers)) {
                self.diagnostics.push(Diagnostic::error("HUE-R014", "source fragments contain ordinary Hue declarations, not native imports or project configuration", item.span));
                continue;
            }
            items.extend(self.expand_source_fragments(module, fragment, depth + 1).items);
        }
        Module { items }
    }

    fn source_syntax(&mut self, module: usize, file: usize, identity: &FileIdentity) -> Module {
        let text = &self.sources.files[file].text;
        // An entry edit can change which declarations and paths are active
        // in otherwise byte-identical children. Key on the incoming projection.
        let source_os = self.project.source_os;
        let shader_backend_key = self.project.shader_backend.key();
        let feature_key = crate::target::feature_key(self.project.external_target.as_ref(), self.project.target, self.project.firmware);
        if let Some(entry) = self
            .cache
            .as_ref()
            .and_then(|cache| cache.files.get(identity))
            && entry.file == file
            && entry.source_os == source_os
            && entry.shader_backend_key == shader_backend_key
            && entry.feature_key == feature_key
            && Arc::ptr_eq(&entry.text, text)
        {
            self.project.parse_cache_hits += 1;
            self.needs_staging |= entry.has_staging;
            self.std_hints.merge(&entry.std_hints);
            self.diagnostics.extend(entry.diagnostics.iter().cloned());
            if entry.diagnostics.is_empty()&&self.eligible_std_facade(module,file,&entry.body) {
                self.lazy_std_facades.insert(module);
            } else {
                self.path_requests.extend(entry.paths.iter().cloned().map(|path| (module, path)));
            }
            self.capacity_uses.extend(
                entry
                    .capacity_uses
                    .iter()
                    .cloned()
                    .map(|use_site| (module, use_site)),
            );
            return entry.body.clone();
        }

        let start = Instant::now();
        let disk = self.syntax_cache.and_then(|root| {
            syntax_cache::Entry::open(root, text, file, module == 0 && self.project.modules[module].file == file, &self.project)
        });
        let restored = disk.as_ref().and_then(syntax_cache::Entry::restore);
        if disk.is_some() {
            self.project.syntax_cache_time += start.elapsed();
        }
        let (
            syntax_cache::Parsed {
                body,
                has_staging,
                std_hints,
                paths,
                capacity_uses,
            },
            diagnostics,
        ) = if let Some(parsed) = restored {
            self.project.persistent_parse_hits += 1;
            (parsed, Vec::new())
        } else {
            let (parsed, diagnostics) = self.parse_source(module, file);
            // A target directive may reproject the whole program. Always
            // replay that transition from source, including on entry edits.
            if let Some(entry) = disk
                && diagnostics.is_empty()
                && source_os == self.project.source_os
                && shader_backend_key == self.project.shader_backend.key()
                && feature_key == crate::target::feature_key(self.project.external_target.as_ref(), self.project.target, self.project.firmware)
            {
                let start = Instant::now();
                entry.store(&parsed);
                self.project.syntax_cache_time += start.elapsed();
            }
            (parsed, diagnostics)
        };
        self.needs_staging |= has_staging;
        self.std_hints.merge(&std_hints);
        if diagnostics.is_empty()&&self.eligible_std_facade(module,file,&body) {
            self.lazy_std_facades.insert(module);
        } else {
            self.path_requests.extend(paths.iter().cloned().map(|path| (module, path)));
        }
        self.capacity_uses
            .extend(capacity_uses.iter().cloned().map(|site| (module, site)));
        let text = &self.sources.files[file].text;
        if let Some(cache) = &mut self.cache
            && source_os == self.project.source_os
            && shader_backend_key == self.project.shader_backend.key()
            && feature_key == crate::target::feature_key(self.project.external_target.as_ref(), self.project.target, self.project.firmware)
        {
            cache.files.insert(
                identity.clone(),
                CachedSyntax {
                    file,
                    source_os,
                    shader_backend_key,
                    feature_key,
                    text: text.clone(),
                    body: body.clone(),
                    has_staging,
                    std_hints,
                    diagnostics: diagnostics.clone(),
                    paths,
                    capacity_uses,
                },
            );
        }
        self.diagnostics.extend(diagnostics);
        body
    }

    fn parse_source(
        &mut self,
        module: usize,
        file: usize,
    ) -> (syntax_cache::Parsed, Vec<Diagnostic>) {
        let text = &self.sources.files[file].text;
        self.project.parse_cache_misses += 1;
        let lex = Instant::now();
        let (mut tokens, mut diagnostics) = syntax::lex(file, text);
        self.project.lex_time += lex.elapsed();
        let parse = Instant::now();
        let mut parsed = syntax::parse_declarations_for_project(&tokens,text,&self.project);
        // A source-only environment or non-native ABI declaration may appear
        // after gated items. Reproject before loading names or imports.
        if module == 0 && self.project.modules[module].file == file {
            let freestanding=self.project.target!=TargetKind::Freestanding
                && self.manifest_target.is_none() && parsed.body.items.iter().any(|item| matches!(&item.kind,
                ItemKind::Directive(d) if d.name=="target" && matches!(&d.argument.kind,ExprKind::Path(p) if p.as_slice()==["freestanding"])));
            let foreign_abi=self.default_metal && parsed.body.items.iter().any(|item| matches!(&item.kind,
                ItemKind::Directive(d) if d.name=="c_abi" && matches!(&d.argument.kind,ExprKind::Path(p) if p.as_slice()==["win64"] || p.as_slice()==["sysv64"] || p.as_slice()==["aapcs64"])));
            if freestanding || foreign_abi {
                if freestanding {self.project.source_os=SourceOs::Other;self.project.target=TargetKind::Freestanding;}
                if self.default_metal {self.project.shader_backend=crate::shader::ShaderBackend::Vulkan;}
                parsed=syntax::parse_declarations_for_project(&tokens,text,&self.project);
            }
        }
        let syntax::DeclarationParse {
            body,
            errors: parse_diagnostics,
            has_staging,
            inactive,
            capacity_uses,
        } = parsed;
        if !inactive.is_empty() {
            // Qualified paths and std discovery scan tokens, not the AST.
            let mut spans = inactive.into_iter().peekable();
            tokens.retain(|token| {
                while spans
                    .peek()
                    .is_some_and(|span| span.end <= token.span.start)
                {
                    spans.next();
                }
                !spans
                    .peek()
                    .is_some_and(|span| span.start <= token.span.start)
            });
        }
        let std_hints = modules::StdHints::collect(&tokens, text);
        let paths = Arc::new(modules::qualified_paths(&tokens, text));
        self.project.parse_time += parse.elapsed();
        diagnostics.extend(parse_diagnostics);
        (
            syntax_cache::Parsed {
                body,
                has_staging,
                std_hints,
                paths,
                capacity_uses: Arc::new(capacity_uses),
            },
            diagnostics,
        )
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

    fn register_proof(
        &mut self,
        module: usize,
        visibility: Visibility,
        function: Function,
        span: Span,
    ) {
        if matches!(
            function.name.as_str(),
            "old"
                | "Allocated"
                | "Aligned"
                | "Readable"
                | "Writable"
                | "Initialized"
                | "Uninitialized"
                | "Disjoint"
                | "SamePlace"
                | "SameInstance"
                | "CopiedFrom"
                | "WritesOnly"
        ) {
            self.diagnostics.push(Diagnostic::error(
                "HUE-R009",
                "name is reserved for a built-in proof operation",
                span,
            ));
            return;
        }
        if !self.insert_name(
            module,
            &function.name,
            span,
            Symbol::Definition(Target::Proof(self.project.proofs.len())),
            visibility,
        ) {
            return;
        }
        let lemma = (function.kind == FunctionKind::Lemma).then(|| {
            let id = self.project.functions.len();
            self.project.functions.push(FunctionEntry {
                module,
                span,
                visibility,
                function: function.clone(),
                trait_contract: None,
                trait_allocation: None,
                trait_ensures: None,
                bound_instance: None,
            });
            id
        });
        self.project.proofs.push(ProofEntry {
            module,
            span,
            visibility,
            function,
            lemma,
        });
    }

    fn discover(&mut self, module: usize, body: Module) {
        let tasks = async_tasks::ModuleTasks::new(&body);
        for Item {
            visibility,
            kind,
            span,
        } in body.items
        {
            // A loaded std module may include native shims. Only reachable std
            // boundaries matter. APE accepts C sources but never host header bindgen.
            if self.project.ape {
                let forbidden = match &kind {
                    ItemKind::CImport { path, .. } => !path.ends_with(".c"),
                    ItemKind::CSource(_) => !self.project.is_std_module(module),
                    _ => false,
                };
                if forbidden {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R008",
                        "target 'ape' accepts C source files, not C header imports or top-level trusted C",
                        span,
                    ));
                    continue;
                }
            }
            match kind {
                ItemKind::Ffi(items) | ItemKind::UseGroup(items) => {
                    self.discover(module, Module { items })
                }
                ItemKind::CSource(source) => {
                    self.project
                        .c_modules
                        .entry(module)
                        .or_default()
                        .blocks
                        .push(source);
                }
                ItemKind::CImport { path, span } => self.c_import(module, path, span),
                ItemKind::Function(function) if function.kind != FunctionKind::Runtime => {
                    self.register_proof(module, visibility, function, span);
                }
                ItemKind::Function(function) if function.async_contract.is_some() => {
                    match async_tasks::lower(function, visibility, span, &tasks) {
                        Ok(items) => {
                            self.path_requests.push((
                                module,
                                modules::PathRequest {
                                    path: vec!["std".into(), "task".into(), "Poll".into()],
                                    span,
                                },
                            ));
                            self.discover(module, Module { items });
                        }
                        Err(diagnostic) => self.diagnostics.push(diagnostic),
                    }
                }
                ItemKind::Function(function) => {
                    if associated::may_need_protocol(&function) {
                        self.path_requests.push((
                            module,
                            modules::PathRequest {
                                path: associated::protocol_path(),
                                span,
                            },
                        ));
                    }
                    let target = if !function.value_params.is_empty() {
                        Target::ValueFunction(self.project.value_functions.len())
                    } else if function.trait_bound.is_some() {
                        Target::BoundFunction(self.project.bound_functions.len())
                    } else {
                        Target::Function(self.project.functions.len())
                    };
                    if self.insert_name(
                        module,
                        &function.name,
                        span,
                        Symbol::Definition(target),
                        visibility,
                    ) {
                        match target {
                            Target::ValueFunction(_) => {
                                self.project.value_functions.push(value_generics::Template {
                                    entry: FunctionEntry {
                                        module,
                                        function,
                                        span,
                                        visibility,
                                        trait_contract: None,
                                        trait_allocation: None,
                                        trait_ensures: None,
                                        bound_instance: None,
                                    },
                                    instances: BTreeMap::new(),
                                })
                            }
                            Target::BoundFunction(_) => {
                                self.project.bound_functions.push(BoundFunction {
                                    module,
                                    pair_input:if function.second_trait_bound.is_some(){traits::pair_bound_inputs(&function)}else{None},
                                    function,
                                    span,
                                    instances: BTreeMap::new(),
                                    rejected_associated_witnesses:BTreeMap::new(),
                                    explicit_receiver: false,
                                    pair_instances:BTreeMap::new(),pair_traits:None,pair_witnesses:Default::default(),pair_demands:BTreeSet::new(),pair_unknown_demand:false,
                                })
                            }
                            _ => self.project.functions.push(FunctionEntry {
                                module,
                                function,
                                span,
                                visibility,
                                trait_contract: None,
                                trait_allocation: None,
                                trait_ensures: None,
                                bound_instance: None,
                            }),
                        }
                    }
                }
                ItemKind::Use { path, alias } => {
                    // Only an audited inert std facade is demand-driven;
                    // every ordinary user/dependency import remains eager.
                    let dormant=!self.eager_std_reexports&&self.lazy_std_facades.contains(&module);
                    if !dormant {
                        self.path_requests.push((
                            module,
                            modules::PathRequest {
                                path: path.clone(),
                                span,
                            },
                        ));
                    }
                    if path.last().is_some_and(|name| name == "*") {
                        if path.as_slice() == ["std", "syntax", "*"] && alias.is_none() {
                            self.syntax_globs.push((module, visibility, span));
                        } else if alias.is_none() && (path.len() == 2
                            || (path.len() == 3 && path[0] == "dep")) {
                            self.package_globs.push((module, visibility, span, path[..path.len()-1].to_vec()));
                        } else {
                            self.diagnostics.push(Diagnostic::error(
                                "HUE-X010",
                                "glob imports require std::syntax::* or a direct package entry",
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
                        visibility,
                    ) {
                        let id=self.project.imports.len();
                        self.project.imports.push(Import {
                            module,
                            visibility,
                            path,
                            span,
                        });
                        if dormant {
                            self.dormant_std_reexports.insert(id);
                        }
                    }
                }
                ItemKind::Directive(directive) => {
                    self.project_directive(module, visibility, directive)
                }
                ItemKind::Provider(declaration) => {
                    self.register_provider(module, visibility, declaration, span);
                }
                ItemKind::Trait(declaration) => {
                    if self.insert_name(
                        module,
                        &declaration.name,
                        span,
                        Symbol::Definition(Target::Trait(self.project.traits.len())),
                        visibility,
                    ) {
                        self.project.traits.push(TraitEntry {
                            module,
                            declaration,
                            span,
                            visibility,
                        });
                    }
                }
                ItemKind::Macro(declaration) => {
                    let name = declaration.name.clone();
                    self.add_macro(
                        module,
                        &name,
                        visibility,
                        span,
                        MacroKind::Pattern(std::sync::Arc::new(declaration)),
                    );
                }
                ItemKind::MacroFunction(declaration) => {
                    let name = declaration.name.clone();
                    self.add_macro(
                        module,
                        &name,
                        visibility,
                        span,
                        MacroKind::Procedural(std::sync::Arc::new(declaration)),
                    );
                }
                ItemKind::Struct(declaration)
                    if self.project.is_std_module(module) && declaration.fields.is_empty() =>
                {
                    let marker = if Some(module) == self.project.syntax_module {
                        match declaration.name.as_str() {
                            "StructSyntax" => StandardItem::SyntaxStruct,
                            "IdentSyntax" => StandardItem::SyntaxIdent,
                            "DeclSyntax" => StandardItem::SyntaxDecl,
                            "DeclListSyntax" => StandardItem::SyntaxDeclList,
                            "RecordBodySyntax" => StandardItem::SyntaxRecordBody,
                            "FunctionSyntax" => StandardItem::SyntaxFunction,
                            _ => StandardItem::Syntax,
                        }
                    } else if self.project.modules[module].name == "collections"
                        && self.project.is_std_top_module(module)
                    {
                        match declaration.name.as_str() {
                            "HashMap"
                                if declaration.generics.len() == 1
                                    && declaration.capacity_param.is_none() =>
                            {
                                StandardItem::HashMap
                            }
                            "HashSet"
                                if declaration.generics.is_empty() && declaration.capacity_param.is_none() =>
                            {
                                StandardItem::HashSet
                            }
                            "SlotMap"
                                if declaration.generics.len() == 1
                                    && declaration.capacity_param.is_some() =>
                            {
                                StandardItem::SlotMap
                            }
                            "SlotKey"
                                if declaration.generics.is_empty()
                                    && declaration.capacity_param.is_none() =>
                            {
                                StandardItem::SlotKey
                            }
                            _ => StandardItem::Opaque,
                        }
                    } else if self.project.modules[module].name == "simd"
                        && self.project.is_std_top_module(module)
                        && matches!(declaration.name.as_str(), "Simd" | "Mask")
                        && declaration.generics.len() == 1
                        && declaration.capacity_param.is_some()
                    {
                        if declaration.name == "Simd" {
                            StandardItem::Simd
                        } else {
                            StandardItem::SimdMask
                        }
                    } else if self.project.modules[module].name == "string"
                        && self.project.is_std_top_module(module)
                        && declaration.name == "String"
                        && declaration.generics.is_empty()
                        && declaration.capacity_param.is_none()
                    {
                        StandardItem::String
                    } else if declaration.name == "InlineString"
                        && declaration.generics.is_empty()
                        && declaration.capacity_param.is_some()
                        && self.project.qualified_module(module) == "std::string::inline"
                    {
                        StandardItem::InlineString
                    } else if self.project.modules[module].name == "ffi"
                        && self.project.is_std_top_module(module)
                        && declaration.generics.is_empty()
                        && declaration.capacity_param.is_none()
                    {
                        match declaration.name.as_str() {
                            "CInt" => StandardItem::CScalar(CScalar::Int),
                            "CUInt" => StandardItem::CScalar(CScalar::UInt),
                            "CLong" => StandardItem::CScalar(CScalar::Long),
                            "CChar" => StandardItem::CScalar(CScalar::Char),
                            "CFloat" => StandardItem::CScalar(CScalar::Float),
                            "CDouble" => StandardItem::CScalar(CScalar::Double),
                            "CSize" => StandardItem::CScalar(CScalar::Size),
                            "CStr" => StandardItem::CScalar(CScalar::Str),
                            _ => StandardItem::Opaque,
                        }
                    } else if self.project.modules[module].name == "memory"
                        && self.project.is_std_top_module(module)
                        && declaration.capacity_param.is_none()
                    {
                        match (declaration.name.as_str(), declaration.generics.len()) {
                            ("Shared", 2) => StandardItem::Shared,
                            ("Watch", 2) => StandardItem::Watch,
                            ("Local", 0) => StandardItem::Local,
                            ("Atomic", 0) => StandardItem::Atomic,
                            _ => StandardItem::Opaque,
                        }
                    } else {
                        StandardItem::Opaque
                    };
                    if self.insert_name(
                        module,
                        &declaration.name,
                        span,
                        Symbol::Definition(Target::Standard(marker, module)),
                        visibility,
                    ) {
                        self.project.standard_records.push(RecordEntry {
                            module,
                            span,
                            declaration,
                            visibility,
                        });
                    }
                }
                ItemKind::Struct(declaration) => {
                    let id = self.project.records.len();
                    if self.insert_name(
                        module,
                        &declaration.name,
                        span,
                        Symbol::Definition(Target::Record(id)),
                        visibility,
                    ) {
                        self.project.records.push(RecordEntry {
                            module,
                            span,
                            declaration,
                            visibility,
                        });
                    }
                }
                ItemKind::Enum(declaration) => {
                    let id = self.project.records.len();
                    let mut seen = BTreeMap::new();
                    for variant in &declaration.variants {
                        if let Some(previous) = seen.insert(&variant.name, variant.span) {
                            let mut error = Diagnostic::error(
                                "HUE-R003",
                                format!("duplicate enum variant '{}'", variant.name),
                                variant.span,
                            );
                            error.related.push(Related {
                                span: previous,
                                message: "first variant with this name".into(),
                            });
                            self.diagnostics.push(error);
                        }
                    }
                    if self.insert_name(
                        module,
                        &declaration.name,
                        span,
                        Symbol::Definition(Target::Record(id)),
                        visibility,
                    ) {
                        let name = declaration.name;
                        let generics = declaration.generics;
                        let variants = declaration.variants;
                        let unit_enum = variants.iter().all(|variant| variant.fields.is_empty());
                        // Preserve the established unit-enum representation. Newly introduced
                        // data enums use the smallest integer that fits their tags.
                        let tag = if unit_enum || variants.len() > 65536 {
                            "u32"
                        } else if variants.len() > 256 {
                            "u16"
                        } else {
                            "u8"
                        };
                        let discriminant = syntax::StructField {
                            visibility: Visibility::Private,
                            name: "<discriminant>".into(),
                            ty: syntax::Type {
                                kind: syntax::TypeKind::Named(vec![tag.into()]),
                                span,
                            },
                            serialization: None,
                            forward: false,
                            default: None,
                            span,
                        };
                        let mut fields = vec![discriminant.clone()];
                        for variant in &variants {
                            if !variant.fields.is_empty() {
                                fields.push(syntax::StructField {
                                    visibility: Visibility::Private,
                                    name: format!("<{}>", variant.name),
                                    ty: syntax::Type {
                                        kind: if generics.is_empty() {
                                            syntax::TypeKind::Named(vec![
                                                name.clone(),
                                                variant.name.clone(),
                                            ])
                                        } else {
                                            syntax::TypeKind::Generic(
                                                vec![name.clone(), variant.name.clone()],
                                                generics
                                                    .iter()
                                                    .map(|param| syntax::Type {
                                                        kind: syntax::TypeKind::Named(vec![
                                                            param.clone(),
                                                        ]),
                                                        span: variant.span,
                                                    })
                                                    .collect(),
                                            )
                                        },
                                        span: variant.span,
                                    },
                                    serialization: None,
                                    forward: false,
                                    default: None,
                                    span: variant.span,
                                });
                            }
                        }
                        self.project.records.push(RecordEntry {
                            module,
                            span,
                            visibility,
                            declaration: syntax::StructDecl {
                                name: name.clone(),
                                invariants: Vec::new(),
                                generics: generics.clone(),
                                capacity_param: None,
                                c_layout: false,
                                minimum_align: None,
                                fields,
                            },
                        });
                        let mut records = Vec::with_capacity(variants.len());
                        for (tag, variant) in variants.iter().enumerate() {
                            let record = self.project.records.len();
                            records.push(record);
                            self.project.variant_records.insert(record, (id, tag));
                            let visibility =
                                visibility.min(variant.visibility.unwrap_or(Visibility::Export));
                            let fields = if variant.fields.is_empty() {
                                vec![discriminant.clone()]
                            } else {
                                variant
                                    .fields
                                    .iter()
                                    .cloned()
                                    .map(|mut field| {
                                        field.visibility = visibility.min(field.visibility);
                                        field
                                    })
                                    .collect()
                            };
                            self.project.records.push(RecordEntry {
                                module,
                                span: variant.span,
                                visibility,
                                declaration: syntax::StructDecl {
                                    name: format!("{name}::{}", variant.name),
                                    invariants: Vec::new(),
                                    generics: generics.clone(),
                                    capacity_param: None,
                                    c_layout: false,
                                    minimum_align: None,
                                    fields,
                                },
                            });
                        }
                        self.project.enum_records.insert(id, records);
                        self.project.enums.insert(id, variants);
                    }
                }
                ItemKind::TypeAlias { name, ty } => {
                    let id = self.project.type_aliases.len();
                    if self.insert_name(
                        module,
                        &name,
                        span,
                        Symbol::Definition(Target::TypeAlias(id)),
                        visibility,
                    ) {
                        self.project.type_aliases.push((module, name, ty));
                    }
                }
                ItemKind::Static(declaration) => {
                    let id = self.project.statics.len();
                    if self.insert_name(
                        module,
                        &declaration.name,
                        span,
                        Symbol::Definition(Target::Static(id)),
                        visibility,
                    ) {
                        self.project.statics.push(StaticEntry {
                            module,
                            span,
                            declaration,
                        });
                    }
                }
                ItemKind::DeclarationMacro(attribute) => {
                    self.declaration_macros.push((module, attribute));
                }
                ItemKind::Attributed { attributes, item } => {
                    let record = matches!(&item.kind, ItemKind::Struct(_));
                    let function = matches!(&item.kind, ItemKind::Function(_));
                    let first = self.project.records.len();
                    let function_id = self.project.functions.len();
                    self.discover(module, Module { items: vec![*item] });
                    let record =
                        (record && self.project.records.len() == first + 1).then_some(first);
                    let function = (function && self.project.functions.len() == function_id + 1)
                        .then_some(function_id);
                    for attribute in attributes {
                        if attribute.path.as_slice() == ["simd"] {
                            staging::register_strict_simd(self, function, &attribute);
                        } else {
                            self.attributes.push((module, record, function, attribute));
                        }
                    }
                }
                ItemKind::Impl(declaration) => {
                    self.project.scoped.has_exports |= !visibility.is_private();
                    self.impls.push((module, span, visibility, declaration));
                }
                ItemKind::InherentImpl(declaration) => {
                    self.inherent_impls.push((module, visibility, declaration));
                }
                ItemKind::UseImpl { trait_ty, target } => {
                    self.impl_uses.push((module, span, trait_ty, target))
                }
            }
        }
    }

    fn c_import(&mut self, module: usize, path: String, span: Span) {
        let requested = Path::new(&path);
        let extension = requested
            .extension()
            .and_then(|extension| extension.to_str());
        if (!matches!(extension, Some("c" | "h"))
            && !(extension == Some("m") && self.project.source_os == SourceOs::Macos))
            || path.chars().any(|ch| ch.is_control() || ch == '"')
        {
            self.diagnostics.push(Diagnostic::error(
                "HUE-F007",
                "C imports require a .c or .h file path (.m is supported on macOS)",
                span,
            ));
            return;
        }
        let directory = self.sources.files[self.project.modules[module].file]
            .path
            .parent()
            .unwrap_or(Path::new("."));
        let mut path = directory.join(requested);
        if extension == Some("h")
            && requested.is_relative()
            && !path.is_file()
            && let Some(found) = self
                .header_dirs
                .iter()
                .map(|dir| dir.join(requested))
                .find(|file| file.is_file())
        {
            path = found;
        }
        let canonical = match path.canonicalize() {
            Ok(canonical) if canonical.is_file() => canonical,
            _ => {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-F007",
                    format!("C import file is unavailable: {}", path.display()),
                    span,
                ));
                return;
            }
        };
        let c = self.project.c_modules.entry(module).or_default();
        let imports = if matches!(extension, Some("c" | "m")) {
            &mut c.sources
        } else {
            &mut c.headers
        };
        if !imports.iter().any(|(path, _)| *path == canonical) {
            imports.push((canonical, span));
        }
    }

    fn add_macro(
        &mut self,
        module: usize,
        name: &str,
        visibility: Visibility,
        span: Span,
        kind: MacroKind,
    ) {
        if reserved_directive(name) {
            self.diagnostics.push(Diagnostic::error(
                "HUE-X009",
                format!("'{name}' is reserved for a compiler directive"),
                span,
            ));
            return;
        }
        // A single name may have one procedural struct or function attribute role and
        // one declaration-list role. Resolve the actual std syntax identities
        // after imports; spelling alone cannot establish overload eligibility.
        if let Some(binding) = self.project.modules[module].macro_names.get(name)
            && let Symbol::Definition(Target::Macro(primary)) = binding.symbol
            && binding.visibility == visibility
            && matches!(kind, MacroKind::Procedural(_))
            && matches!(self.project.macros[primary].kind, MacroKind::Procedural(_))
            && !self.project.macro_role_alternates.contains_key(&primary)
        {
            let alternate = self.project.macros.len();
            self.project.macros.push(MacroEntry { module, span, kind });
            self.project.macro_role_alternates.insert(primary, alternate);
            return;
        }
        if self.insert_name(
            module,
            name,
            span,
            Symbol::Definition(Target::Macro(self.project.macros.len())),
            visibility,
        ) {
            self.project.macros.push(MacroEntry { module, span, kind });
        }
    }

    fn validate_macro_roles(&mut self) {
        for (&primary, &alternate) in &self.project.macro_role_alternates {
            let roles = (self.project.procedural_role(primary), self.project.procedural_role(alternate));
            if !matches!(roles, (Some(StandardItem::SyntaxStruct | StandardItem::SyntaxFunction), Some(StandardItem::SyntaxDeclList | StandardItem::SyntaxRecordBody))
                | (Some(StandardItem::SyntaxDeclList | StandardItem::SyntaxRecordBody), Some(StandardItem::SyntaxStruct | StandardItem::SyntaxFunction))) {
                let mut diagnostic = Diagnostic::error("HUE-X017", "A same-name procedural macro pair must have distinct StructSyntax or FunctionSyntax attribute and DeclListSyntax or RecordBodySyntax block roles, each returning DeclListSyntax", self.project.macros[alternate].span);
                diagnostic.related.push(Related { span: self.project.macros[primary].span, message: "First procedural macro declared here".into() });
                self.diagnostics.push(diagnostic);
            }
        }
    }

    fn project_directive(&mut self, module: usize, visibility: Visibility, directive: Directive) {
        let Directive {
            name,
            argument,
            span,
        } = directive;
        if name == "allocator" && visibility.is_private() {
            let previous = if module == 0 {
                self.project.allocator.as_ref()
            } else {
                self.project.module_allocators.get(&module)
            };
            if let Some(previous) = previous {
                self.duplicate_directive(&name, previous.span, span);
                return;
            }
            let ExprKind::Path(path) = argument.kind else {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R008",
                    "'#allocator' expects an allocator provider path",
                    argument.span,
                ));
                return;
            };
            let selection = AllocatorSelection { path, span };
            if module == 0 {
                self.project.allocator = Some(selection);
            } else {
                self.project.module_allocators.insert(module, selection);
            }
            return;
        }
        if !matches!(
            name.as_str(),
            "allocator" | "asset" | "icon" | "target" | "c_abi" | "link"
        ) && !c_config::is_directive(&name)
        {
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
        if module != 0 || !visibility.is_private() {
            self.diagnostics.push(Diagnostic::error(
                "HUE-R006",
                format!("'#{name}' belongs at the project root and has no visibility modifier"),
                span,
            ));
            return;
        }
        if self.project.ape && (name == "link" || c_config::is_directive(&name)) {
            self.diagnostics.push(Diagnostic::error(
                "HUE-R008",
                format!("target 'ape' does not support '#{name}'"),
                span,
            ));
            return;
        }
        if c_config::is_directive(&name) {
            if let Err(error) =
                self.project
                    .c_build
                    .record(&name, &argument, &self.project.modules[0].path)
            {
                self.diagnostics.push(*error);
            }
            return;
        }
        match name.as_str() {
            "icon" => {
                if let Some(previous) = &self.project.application_icon {
                    self.duplicate_directive(&name, previous.span, span);
                    return;
                }
                let entry = &self.project.modules[0].path;
                match app_icon::load(entry, &argument, span) {
                    Ok(icon) => self.project.application_icon = Some(icon),
                    Err(diagnostic) => self.diagnostics.push(*diagnostic),
                }
            }
            "asset" => {
                let entry = &self.project.modules[0].path;
                match assets::load(entry, &mut self.project.assets, &argument, span) {
                    Ok(()) => {}
                    Err(diagnostic) => self.diagnostics.push(*diagnostic),
                }
            }
            "c_abi" => {
                if let Some(previous) = self.project.c_abi_selection {
                    self.duplicate_directive(&name, previous, span);
                    return;
                }
                let abi = match &argument.kind {
                    ExprKind::Path(path) if path.as_slice() == ["sysv64"] => CAbi::Sysv64,
                    ExprKind::Path(path) if path.as_slice() == ["win64"] => CAbi::Win64,
                    ExprKind::Path(path) if path.as_slice() == ["aapcs64"] => CAbi::Aapcs64,
                    ExprKind::Path(path) if path.as_slice() == ["apple_arm64"] => CAbi::AppleArm64,
                    _ => {
                        self.diagnostics.push(Diagnostic::error(
                            "HUE-R008",
                            "C ABI expects sysv64, win64, aapcs64 or apple_arm64",
                            argument.span,
                        ));
                        return;
                    }
                };
                self.project.c_abi_selection = Some(span);
                if abi == CAbi::Aapcs64 && self.external_target.is_none() {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R008",
                        "aapcs64 requires an explicit AArch64 external C target",
                        argument.span,
                    ));
                    return;
                }
                if abi == CAbi::AppleArm64 && self.external_target.is_none() && CAbi::default()!=CAbi::AppleArm64 {
                    self.diagnostics.push(Diagnostic::error("HUE-R008", "apple_arm64 requires an Apple ARM64 host or explicit macOS external C target", argument.span));
                    return;
                }
                if let Some(target) = &self.external_target
                    && abi != target.abi
                {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R008",
                        format!(
                            "'#c_abi' selects {}, but external target requires {}",
                            abi.name(),
                            target.abi.name(),
                        ),
                        argument.span,
                    ));
                    return;
                }
                if self.project.ape && abi != CAbi::Sysv64 {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R008",
                        "target 'ape' requires the sysv64 C ABI",
                        argument.span,
                    ));
                    return;
                }
                if let Some(firmware) = self.project.firmware
                    && abi != firmware.c_abi()
                {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R008",
                        format!(
                            "'#c_abi' selects {}, but firmware target '{}' requires {}",
                            abi.name(),
                            firmware.name(),
                            firmware.c_abi().name(),
                        ),
                        argument.span,
                    ));
                    return;
                }
                self.project.c_abi = abi;
                if self.default_metal && abi!=CAbi::AppleArm64 {self.project.shader_backend=crate::shader::ShaderBackend::Vulkan;}
            }
            "link" => {
                let library = match &argument.kind {
                    ExprKind::Call(callee, args, syntax::AllocationEffect::Free) => {
                        match (&callee.kind, args.as_slice()) {
                            (
                                ExprKind::Path(path),
                                [
                                    syntax::Expr {
                                        kind: ExprKind::Text(library),
                                        ..
                                    },
                                ],
                            ) if !library.is_empty() && !library.chars().any(char::is_control) => {
                                match path.as_slice() {
                                    [kind] if kind == "static" => Some((library, LinkKind::Static)),
                                    [kind] if kind == "dynamic" => {
                                        Some((library, LinkKind::Dynamic))
                                    }
                                    _ => None,
                                }
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                };
                if let Some((library, kind)) = library {
                    if let Some(&(_, previous)) = self.project.links.get(library) {
                        self.duplicate_directive(&format!("link {library}"), previous, span);
                    } else {
                        self.project.links.insert(library.clone(), (kind, span));
                    }
                } else {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R008",
                        "Expected static or dynamic with a nonempty library name",
                        argument.span,
                    ));
                }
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
                if self
                    .manifest_target
                    .is_some_and(|selected| selected != target)
                {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R008",
                        "'#target' conflicts with the build environment selected in hue.toml",
                        span,
                    ));
                    return;
                }
                self.project.target = target;
                if target == TargetKind::Freestanding {
                    self.project.source_os = SourceOs::Other;
                    if self.default_metal {self.project.shader_backend = crate::shader::ShaderBackend::Vulkan;}
                }
            }
            _ => unreachable!(),
        }
    }

    fn validate_application_icon(&mut self) {
        if let Some(icon) = &self.project.application_icon {
            if self.project.library_entry() || self.project.target != TargetKind::Hosted
                || self.project.ape || self.project.firmware.is_some()
                || self.project.external_target.is_some()
                || self.project.source_os == SourceOs::Other {
                self.diagnostics.push(Diagnostic::error("HUE-R015",
                    "Application icon requires an ordinary hosted desktop executable", icon.span));
            }
        }
    }

    fn validate_allocator_scopes(&mut self) {
        use crate::ir::AllocatorMode;
        for (&module, selection) in &self.project.module_allocators {
            match self.project.allocator_mode(module, &selection.path) {
                None => self.diagnostics.push(Diagnostic::error(
                    "HUE-M014",
                    "Selected allocator has no verified adapter",
                    selection.span,
                )),
                Some(AllocatorMode::SlotProvider(_)) if self.project.slot_provider().is_none() => {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-M014",
                        "Select a custom slot provider at the executable root before adding another pool",
                        selection.span,
                    ));
                }
                Some(AllocatorMode::Heap)
                    if self.project.target == TargetKind::Freestanding
                        || self.project.slot_provider().is_some() =>
                {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-M013",
                        "The hosted Heap provider requires a hosted target without a custom slot provider",
                        selection.span,
                    ));
                }
                _ => {}
            }
        }
        if self.project.target == TargetKind::Freestanding
            && self.project.default_allocator_mode() == Some(AllocatorMode::Heap)
            && let Some(selection) = &self.project.allocator
        {
            self.diagnostics.push(Diagnostic::error(
                "HUE-M013",
                "The hosted Heap provider requires a hosted target",
                selection.span,
            ));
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
        let mut coherence = coherence::Coherence::default();
        let mut lexical = BTreeMap::<usize, coherence::Coherence>::new();
        let mut instances = BTreeMap::<(usize, Vec<String>), Vec<ResolvedImpl>>::new();
        let mut pending_methods = std::mem::take(&mut self.pending_inherent_method_bounds);
        let need_instances = !pending_methods.is_empty() || !self.project.bound_functions.is_empty()
            || self.project.traits.iter().any(|entry| entry.declaration.methods.iter()
                .any(|method| method.function.trait_bound.is_some()));
        let implementations: Vec<_> = std::mem::take(&mut self.impls)
            .into_iter()
            .flat_map(|(module, span, visibility, implementation)| {
                adt_impls::split_variant_impl(
                    &self.project,
                    module,
                    implementation,
                    span,
                    &mut self.diagnostics,
                )
                .into_iter()
                .map(move |implementation| (module, span, visibility, implementation))
            })
            .collect();
        for (module, span, visibility, implementation) in implementations {
            if let syntax::TypeKind::Named(path)=&implementation.target.kind
                && matches!(self.project.lookup(module,path),Ok((Target::Provider(_),_)))
            {
                self.diagnostics.push(Diagnostic::error("HUE-R017","a provider is a target capability, not a trait receiver type; implement the trait for an actual type",implementation.target.span));
                continue;
            }
            let exported = !visibility.is_private();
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
            let trait_module = &self.project.modules[trait_entry.module];
            if visibility > trait_entry.visibility {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "an implementation provider cannot be more visible than its trait",
                    implementation.trait_ty.span,
                ));
                continue;
            }
            if self.project.is_std_top_module(trait_entry.module)
                && matches!(
                    (
                        trait_module.name.as_str(),
                        trait_entry.declaration.name.as_str()
                    ),
                    ("ops", "Drop") | ("memory", "Allocator")
                )
            {
                let mut diagnostic = Diagnostic::error(
                    "HUE-R013",
                    "custom cleanup and allocator implementations require verified compiler integration",
                    implementation.trait_ty.span,
                );
                diagnostic.related.push(Related {
                    span: trait_entry.span,
                    message: "Reserved standard-library interface".into(),
                });
                diagnostic.help.push("Use ordinary functions and built-in cleanup until implicit destructor and provider effects are available.".into());
                self.diagnostics.push(diagnostic);
                continue;
            }
            let record = |path: &[String]| self.project.record_key(module, path);
            let Some(target_key) = traits::concrete_type_key(&implementation.target, &record)
            else {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "implementation targets require a supported concrete type",
                    implementation.target.span,
                ));
                continue;
            };
            let trait_name = &trait_entry.declaration.name;
            let arity = trait_entry.declaration.generics.len();
            let Some(arguments) = self.project.trait_argument_keys(module, args, arity, None)
            else {
                let mut diagnostic = Diagnostic::error(
                    "HUE-R009",
                    format!("trait '{trait_name}' needs {arity} supported concrete type arguments"),
                    implementation.trait_ty.span,
                );
                diagnostic.related.push(Related {
                    span: trait_entry.span,
                    message: "trait declared here".into(),
                });
                self.diagnostics.push(diagnostic);
                continue;
            };
            let input_arity=trait_entry.declaration.input_generics().len();
            let key = coherence::ImplementationKey {
                trait_id,
                // Coherence is over caller inputs. Implementor-defined
                // output substitutions cannot make overlapping headers unique.
                arguments: arguments[..input_arity].to_vec(),
                receiver: target_key.clone(),
            };
            let origin = coherence::Origin { module, span };
            let first_local = !self.project.scoped.has_exports
                || lexical
                    .entry(module)
                    .or_default()
                    .claim(key.clone(), origin);
            let first = first_local && (exported || coherence.claim(key, origin));
            let impl_id = self.project.scoped.implementations.len();
            let functions = traits::instantiate(
                &trait_entry.declaration,
                &implementation,
                args,
                span,
                impl_id,
                &mut self.diagnostics,
                &|path| self.project.record_key(trait_entry.module, path),
                &record,
            );
            // Validate all conflicting headers, independent of discovery order.
            // The graph is rejected before any resulting method can be used.
            if !first {
                continue;
            }
            let associated_output = trait_entry
                .declaration
                .associated
                .as_ref()
                .map(|_| args[input_arity..].to_vec());
            let associated_inputs=if associated_output.is_some(){args[..input_arity].to_vec()}else{Vec::new()};
            let trait_identity =
                trait_application(self.project.qualified_trait(trait_id), &arguments);
            let provider = exported.then(|| self.project.qualified_module(module));
            self.project
                .scoped
                .implementations
                .push(scoped::Implementation {
                    key: scoped::Key {
                        trait_id,
                        receiver: target_key.clone(),
                        arguments: arguments[..input_arity].to_vec(),
                    },
                    full_arguments:arguments.clone(),
                    module,
                    span,
                    exported,
                    visibility,
                });
            self.project
                .scoped
                .providers
                .entry(module)
                .or_default()
                .push(impl_id);
            let mut methods = BTreeMap::new();
            let mut proof_methods = Vec::new();
            for (name, mut function, span, trait_contract, trait_allocation) in functions {
                if function.kind != syntax::FunctionKind::Runtime {
                    proof_methods.push((function, span));
                    continue;
                }
                function.name = match &provider {
                    Some(provider) => {
                        format!("{provider}::impl({trait_identity} for {target_key})::{name}")
                    }
                    None => format!("{trait_identity}::{target_key}::{name}"),
                };
                let id = self.project.functions.len();
                let declared = trait_entry
                    .declaration
                    .methods
                    .iter()
                    .find(|declaration| declaration.function.name == name)
                    .expect("resolved method declaration");
                let trait_visibility = trait_entry
                    .visibility
                    .min(declared.visibility.unwrap_or_default());
                if let Some(modifier) = implementation
                    .methods
                    .iter()
                    .find(|method| method.function.name == name)
                    .and_then(|method| method.visibility)
                    && modifier != trait_visibility
                {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R009",
                        "an implementation method must keep its trait method's visibility",
                        span,
                    ));
                }
                if function.trait_bound.is_some() {
                    let expected=declared.function.trait_bound.as_ref().and_then(|bound|self.project.method_bound_trait(trait_entry.module,bound));
                    let actual=function.trait_bound.as_ref().and_then(|bound|self.project.method_bound_trait(module,bound));
                    if expected.is_none() || expected!=actual
                        || traits::method_bound_input(&function).is_none()
                        || !matches!(&implementation.target.kind,syntax::TypeKind::Named(_) | syntax::TypeKind::Generic(..) | syntax::TypeKind::CapacityGeneric(..))
                    {
                        self.diagnostics.push(Diagnostic::error("HUE-R009",
                            "bounded trait method needs the same resolved parameter-free interface bound and a concrete by-value receiver",
                            span));
                        continue;
                    }
                    let template=self.project.bound_methods.len();
                    self.project.bound_methods.push(BoundMethodTemplate{
                        outer:BoundMethodOwner::Trait(impl_id),receiver_key:target_key.clone(),name:name.clone(),
                        input_index:traits::method_bound_input(&function).expect("checked method shape"),bound:actual.expect("checked bound"),arity:function.params.len(),
                        owner:trait_entry.module,visibility:trait_visibility,instances:BTreeMap::new(),
                    });
                    pending_methods.push(PendingBoundMethod{
                        template,module,function,span,trait_contract:Some(trait_contract),trait_allocation:Some(trait_allocation),
                        trait_ensures:Some(declared.function.ensures.len()),declared:None,bound:actual.expect("checked bound"),
                    });
                    continue;
                }
                self.project
                    .method_visibility
                    .insert(id, (trait_entry.module, trait_visibility));
                let receiver_method = declared
                    .function
                    .params
                    .first()
                    .is_some_and(|p| p.name == "self");
                if need_instances && receiver_method {
                    methods.insert(name.clone(), id);
                }
                if receiver_method
                    && matches!(
                        implementation.target.kind,
                        syntax::TypeKind::Named(_) | syntax::TypeKind::Generic(..) | syntax::TypeKind::CapacityGeneric(..) | syntax::TypeKind::Owner(_) | syntax::TypeKind::HeapArray(_)
                    )
                {
                    self.project
                        .scoped
                        .dot_methods
                        .entry(target_key.clone())
                        .or_default()
                        .entry(name.clone())
                        .or_default()
                        .push((impl_id, id));
                }
                self.project.functions.push(FunctionEntry {
                    module,
                    function,
                    span,
                    visibility: trait_visibility,
                    trait_contract: Some(trait_contract),
                    trait_allocation: Some(trait_allocation),
                    trait_ensures: Some(declared.function.ensures.len()),
                    bound_instance: None,
                });
                self.project
                    .trait_methods
                    .entry((trait_id, name))
                    .or_default()
                    .push(TraitMethod {
                        function: id,
                        implementation: impl_id,
                        arguments: arguments.clone(),
                        target_name: (trait_entry.declaration.associated.is_some()
                            || matches!(
                                implementation.target.kind,
                                syntax::TypeKind::Named(_) | syntax::TypeKind::Generic(..) | syntax::TypeKind::CapacityGeneric(..) | syntax::TypeKind::Owner(_) | syntax::TypeKind::HeapArray(_)
                            ))
                        .then(|| target_key.clone()),
                    });
            }
            for (function, span) in proof_methods {
                self.register_proof(module, Visibility::Private, function, span);
            }
            if need_instances
                && matches!(
                    implementation.target.kind,
                    syntax::TypeKind::Named(_) | syntax::TypeKind::Generic(..) | syntax::TypeKind::CapacityGeneric(..) | syntax::TypeKind::Owner(_) | syntax::TypeKind::HeapArray(_)
                )
            {
                instances
                    .entry((trait_id, arguments))
                    .or_default()
                    .push(ResolvedImpl {
                        receiver_key: target_key,
                        associated_output,
                        associated_inputs,
                        instance: BoundInstance {
                            receiver: implementation.target,
                            receiver_module: module,
                            methods,
                            implementation: impl_id,
                            method_input: None, secondary:None,
                        },
                    });
            }
        }
        coherence.report(&self.project, self.sources, &mut self.diagnostics);
        for claims in lexical.into_values() {
            claims.report(&self.project, self.sources, &mut self.diagnostics);
        }
        self.resolve_impl_uses();
        associated::verify_output_trait_checks(&self.project,&mut self.diagnostics);
        self.resolve_bound_methods(pending_methods, &instances);
        self.resolve_bound_functions(&instances);
        self.publish_bound_inherent_methods();
    }

    fn resolve_bound_methods(&mut self, pending: Vec<PendingBoundMethod>,
        implementations: &BTreeMap<(usize, Vec<String>), Vec<ResolvedImpl>>) {
        // Use the existing finite concrete witness registry; do not publish
        // a polymorphic executable or make unbounded witness products.
        let mut count=0usize;
        for method in pending {
            let Some(matches)=implementations.get(&(method.bound,Vec::new())) else {continue;};
            let (owner,visibility)={
                let template=&self.project.bound_methods[method.template];
                (template.owner,template.visibility)
            };
            for choice in matches {
                if count>=256 {
                    self.diagnostics.push(Diagnostic::error("HUE-R009",
                        "method-bound specialization exceeds the 256 instance budget",method.span));
                    return;
                }
                let mut function=method.function.clone();
                let mut witness=choice.instance.clone();
                witness.method_input=Some(self.project.bound_methods[method.template].input_index);
                // Unique identity includes the outer method and the exact
                // selected inner implementation, not just its receiver.
                function.name=format!("{}::<{}>@{}",function.name,choice.receiver_key,
                    self.project.qualified_module(self.project.scoped.implementations[witness.implementation].module));
                let id=self.project.functions.len();
                self.project.method_visibility.insert(id,(owner,visibility));
                if let Some(declared)=method.declared { self.project.declared_method_visibility.insert(id,declared); }
                self.project.functions.push(FunctionEntry{
                    module:method.module,function,span:method.span,visibility:Visibility::Private,
                    trait_contract:method.trait_contract,trait_allocation:method.trait_allocation,
                    trait_ensures:method.trait_ensures,bound_instance:Some(Box::new(witness)),
                });
                self.project.bound_methods[method.template].instances.entry(choice.receiver_key.clone()).or_default().push(id);
                count+=1;
            }
        }
    }

    fn resolve_bound_functions(
        &mut self,
        implementations: &BTreeMap<(usize, Vec<String>), Vec<ResolvedImpl>>,
    ) {
        for index in 0..self.project.bound_functions.len() {
            let template = self.project.bound_functions[index].clone();
            let function = &template.function;
            if function.second_trait_bound.is_some() {
                self.resolve_bound_pair(index,&template,implementations);
                continue;
            }
            let bound = function
                .trait_bound
                .as_ref()
                .expect("registered trait-bounded function");
            let [parameter, remaining @ ..] = function.generics.as_slice() else {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "trait-bounded functions require a receiver type parameter first",
                    function.header,
                ));
                continue;
            };
            if remaining.iter().any(|name| !function.copy_generics.contains(name)) {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R009", "additional trait-bound function parameters require Copy", function.header,
                ));
                continue;
            }
            if traits::is_named_concrete(parameter)
                || matches!(parameter.as_str(), "Option" | "Self")
            {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    format!("reserved type parameter '{parameter}'"),
                    function.header,
                ));
                continue;
            }
            let first_ty = function.params.first().map(|param| match &param.ty.kind {
                syntax::TypeKind::Pointer {
                    mutable: false,
                    inner,
                } => match &inner.kind {
                    syntax::TypeKind::Slice(element) => element.as_ref(),
                    _ => inner.as_ref(),
                },
                syntax::TypeKind::Pointer { inner, .. } => inner.as_ref(),
                _ => &param.ty,
            });
            let direct = first_ty.is_some_and(|ty| matches!(&ty.kind, syntax::TypeKind::Named(path) if path.as_slice() == [parameter.as_str()]));
            let record_argument = bound_receiver_record_argument(function).is_some()
                && first_ty.is_some_and(|ty| match &ty.kind {
                    syntax::TypeKind::Generic(path, _) => self.project.lookup_record(template.module, path)
                        .is_ok_and(|id| !self.project.enums.contains_key(&id)),
                    syntax::TypeKind::CapacityGeneric(path, _, capacity) => {
                        let mut specialized=path.clone();specialized.push(syntax::value_member(&[*capacity]));
                        self.project.lookup_record(template.module,&specialized).is_ok_and(|id| !self.project.enums.contains_key(&id))
                    }
                    _ => false,
                });
            if !template.explicit_receiver && !direct && !record_argument {
                self.diagnostics.push(Diagnostic::error("HUE-R009", format!("the first parameter of a trait-bounded function must have type {parameter}, &{parameter}, &mut {parameter}, &[{parameter}], or a nominal record with {parameter} as one direct type argument"), function.header));
                continue;
            }
            let Some((path, args)) = traits::trait_reference(bound) else {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R009",
                    "expected a trait path in the generic bound",
                    bound.span,
                ));
                continue;
            };
            let trait_id = match self.project.lookup(template.module, path) {
                Ok((Target::Trait(id), _)) => id,
                Ok(_) => {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R009",
                        format!("'{}' is not a trait", path.join("::")),
                        bound.span,
                    ));
                    continue;
                }
                Err(message) => {
                    self.diagnostics
                        .push(Diagnostic::error("HUE-R009", message, bound.span));
                    continue;
                }
            };
            let declaration = &self.project.traits[trait_id];
            if declaration.declaration.methods.iter().any(|method| method.function.trait_bound.is_some()) {
                self.diagnostics.push(Diagnostic::error("HUE-R009",
                    "a trait with method-bound inputs currently requires a concrete outer receiver",bound.span));
                continue;
            }
            if traits::has_concrete_model_contracts(&declaration.declaration) {
                let mut diagnostic = Diagnostic::error(
                    "HUE-R010",
                    "generic dispatch cannot yet verify trait contracts over abstract proof models",
                    bound.span,
                );
                diagnostic.related.push(Related {
                    span: declaration.span,
                    message: "Trait model declared here".into(),
                });
                diagnostic.help.push("Call a concrete implementation or use a trait interface with directly verifiable contracts.".into());
                self.diagnostics.push(diagnostic);
                continue;
            }
            let mut constraints=match associated::bound_output_constraints(&self.project,template.module,trait_id,bound,parameter) {
                Ok(constraints)=>constraints,
                Err(message)=>{
                    self.diagnostics.push(Diagnostic::error("HUE-R009",message,bound.span));
                    continue;
                }
            };
            let arity = declaration.declaration.generics.len();
            let input_arity=declaration.declaration.input_generics().len();
            let associated=declaration.declaration.associated.is_some();
            if associated && input_arity>0 && args.len()!=input_arity {
                self.diagnostics.push(Diagnostic::error("HUE-R009",
                    format!("trait '{}' needs {input_arity} caller input arguments; constrain associated outputs in brackets",declaration.declaration.name),bound.span));
                continue;
            }
            let inferred_output=associated && args.len()==input_arity;
            if inferred_output && !remaining.is_empty() {
                self.diagnostics.push(Diagnostic::error(
                    "HUE-R009", "an inferred associated output with additional Copy parameters is not yet supported", bound.span,
                ));
                continue;
            }
            // Legacy output-only angle arguments remain equality constraints,
            // not a second witness selection namespace.
            if associated && !inferred_output {
                let Some(legacy)=self.project.trait_argument_keys(template.module,args,arity,Some(parameter)) else{
                    self.diagnostics.push(Diagnostic::error("HUE-R009","legacy associated output arguments must be concrete supported types",bound.span));
                    continue;
                };
                constraints.extend(legacy.into_iter().skip(input_arity).enumerate());
            }
            let matching: Vec<&ResolvedImpl> = if associated {
                let Some(input_keys)=self.project.trait_argument_keys(template.module,&args[..input_arity],input_arity,Some(parameter)) else {
                    self.diagnostics.push(Diagnostic::error("HUE-R009","associated trait caller inputs must be concrete supported types",bound.span));
                    continue;
                };
                implementations
                    .iter()
                    .filter(|((id, arguments), _)| *id == trait_id
                        && arguments.get(..input_arity)==Some(input_keys.as_slice()))
                    .flat_map(|(_, entries)| entries.iter())
                    .collect()
            } else {
                let Some(arguments) =
                    self.project
                        .trait_argument_keys(template.module, args, arity, Some(parameter))
                else {
                    self.diagnostics.push(Diagnostic::error(
                        "HUE-R009",
                        format!(
                            "trait '{}' needs {arity} supported concrete type arguments",
                            declaration.declaration.name
                        ),
                        bound.span,
                    ));
                    continue;
                };
                implementations
                    .get(&(trait_id, arguments))
                    .into_iter()
                    .flatten()
                    .collect()
            };
            // Validate outputs only after a witness is chosen at the call.
            // Remember invalid candidates without creating a specialized body.
            // This prevents output constraints from hiding a competing provider.
            let (matching,rejected):(Vec<_>,Vec<_>)=matching.into_iter().partition(|implementation|{
                let full=&self.project.scoped.implementations[implementation.instance.implementation].full_arguments;
                constraints.iter().all(|(index,key)|full.get(input_arity+*index)==Some(key))
            });
            for implementation in rejected {
                self.project.bound_functions[index].rejected_associated_witnesses.entry(implementation.receiver_key.clone()).or_default()
                    .push(implementation.instance.implementation);
            }
            let start = self.project.functions.len();
            for implementation in &matching {
                let mut function = template.function.clone();
                if let Some(output) = &implementation.associated_output {
                    associated::lower_bound_projection(
                        &mut self.project,
                        template.module,
                        &mut function,
                        trait_id,
                        parameter,
                        implementation.instance.receiver_module,
                        &implementation.receiver_key,
                        &implementation.associated_inputs,
                        output,
                    );
                }
                let provider =
                    &self.project.scoped.implementations[implementation.instance.implementation];
                function.name = if provider.exported {
                    format!(
                        "{}::<{}>@{}",
                        function.name,
                        implementation.receiver_key,
                        self.project.qualified_module(provider.module)
                    )
                } else {
                    format!("{}::<{}>", function.name, implementation.receiver_key)
                };
                self.project.functions.push(FunctionEntry {
                    module: template.module,
                    function,
                    span: template.span,
                    visibility: Visibility::Private,
                    trait_contract: None,
                    trait_allocation: None,
                    trait_ensures: None,
                    bound_instance: Some(Box::new(implementation.instance.clone())),
                });
            }
            for (offset, implementation) in matching.iter().enumerate() {
                self.project.bound_functions[index]
                    .instances
                    .entry(implementation.receiver_key.clone())
                    .or_default()
                    .push(start + offset);
            }
        }
    }

    fn resolve_bound_pair(&mut self,index:usize,template:&BoundFunction,
        implementations:&BTreeMap<(usize,Vec<String>),Vec<ResolvedImpl>>) {
        let f=&template.function;
        let Some(slot)=template.pair_input.filter(|&slot|traits::pair_bound_inputs(f)==Some(slot))else{
            self.diagnostics.push(Diagnostic::error("HUE-R009","two-bound function needs independent direct by-value inputs and only checked direct interface methods or second-input forwarding",f.header));return;
        };
        // Resolve each caller input application independently. Output equality
        // is remembered as a validation requirement, never as a selector.
        let parse=|bound:&syntax::Type,parameter:&str|->Result<(usize,Vec<String>,Vec<(usize,String)>),String>{
            let (path,args)=traits::trait_reference(bound).ok_or("expected a trait path in a two-bound function")?;
            let (Target::Trait(id),_)=self.project.lookup(template.module,path)? else{return Err("expected a visible trait in a two-bound function".into());};
            let decl=&self.project.traits[id].declaration;
            if traits::has_concrete_model_contracts(decl)||decl.methods.iter().any(|method|!method.function.generics.is_empty()){
                return Err("two-bound function needs interfaces without abstract proof models or method-generic parameters".into());
            }
            let input_arity=decl.input_generics().len();
            let mut constraints=associated::bound_output_constraints(&self.project,template.module,id,bound,parameter)?;
            if args.len()!=input_arity{
                if decl.associated.is_some()&&input_arity==0&&args.len()==decl.generics.len(){
                    let legacy=self.project.trait_argument_keys(template.module,args,decl.generics.len(),Some(parameter)).ok_or("legacy associated output constraints need concrete types")?;
                    constraints.extend(legacy.into_iter().enumerate());
                }else{
                    return Err(format!("trait '{}' needs {input_arity} caller input arguments in a two-bound function",decl.name));
                }
            }
            let inputs=self.project.trait_argument_keys(template.module,&args[..input_arity],input_arity,Some(parameter)).ok_or("two-bound caller inputs need concrete supported types")?;
            Ok((id,inputs,constraints))
        };
        let first=parse(f.trait_bound.as_ref().expect("pair"),&f.generics[0]);
        let second=parse(f.second_trait_bound.as_ref().expect("pair"),&f.generics[1]);
        let ((first,first_inputs,first_constraints),(second,second_inputs,second_constraints))=match (first,second){
            (Ok(a),Ok(b))=>(a,b),
            (Err(message),_)|(_,Err(message))=>{self.diagnostics.push(Diagnostic::error("HUE-R009",message,template.span));return;},
        };
        self.project.bound_functions[index].pair_traits=Some(((first,first_inputs.clone()),(second,second_inputs.clone())));
        let mut left=BTreeMap::<&str,Vec<&ResolvedImpl>>::new();
        let mut right=BTreeMap::<&str,Vec<&ResolvedImpl>>::new();
        for (side,id,input_keys,constraints,valid) in [
            (0,first,&first_inputs,&first_constraints,&mut left),
            (1,second,&second_inputs,&second_constraints,&mut right),
        ]{
            for implementation in implementations.iter().filter(|((trait_id,args),_)|*trait_id==id&&args.get(..input_keys.len())==Some(input_keys.as_slice())).flat_map(|(_,entries)|entries){
                let witness=implementation.instance.implementation;
                let full=&self.project.scoped.implementations[witness].full_arguments;
                let matches=constraints.iter().all(|(output,key)|full.get(input_keys.len()+*output)==Some(key));
                self.project.bound_functions[index].pair_witnesses[side].entry(implementation.receiver_key.clone()).or_default().push((witness,matches));
                if matches{valid.entry(&implementation.receiver_key).or_default().push(implementation);}
            }
        }
        // Exact discovered receiver pairs do not enumerate unrelated products.
        // For unknown demand, enumerate at most 257 candidate pairs and refuse
        // before publishing a partial set of specializations.
        let mut pairs:Vec<(&ResolvedImpl,&ResolvedImpl)>=Vec::new();
        if !template.pair_unknown_demand && !template.pair_demands.is_empty(){
            'demand: for (a,b) in &template.pair_demands {
                for a in left.get(a.as_str()).into_iter().flatten(){for b in right.get(b.as_str()).into_iter().flatten(){pairs.push((*a,*b));if pairs.len()>256{break 'demand;}}}
            }
        }else{
            'fallback: for a in left.values().flatten(){for b in right.values().flatten(){pairs.push((*a,*b));if pairs.len()>256{break 'fallback;}}}
        }
        let existing=self.project.bound_functions.iter().flat_map(|f|f.pair_instances.values()).map(Vec::len).fold(0usize,usize::saturating_add);
        if pairs.len().saturating_add(existing)>256{self.diagnostics.push(Diagnostic::error("HUE-R009","two-bound specialization exceeds the 256 instance budget",f.header));return;}
        for (a,b) in pairs {
            let mut function=f.clone();
            if let Some(output)=&a.associated_output {
                associated::lower_bound_projection(&mut self.project,template.module,&mut function,first,&f.generics[0],a.instance.receiver_module,&a.receiver_key,&a.associated_inputs,output);
            }
            if let Some(output)=&b.associated_output {
                associated::lower_bound_projection(&mut self.project,template.module,&mut function,second,&f.generics[1],b.instance.receiver_module,&b.receiver_key,&b.associated_inputs,output);
            }
            let mut primary=a.instance.clone();primary.method_input=Some(0);
            let mut secondary=b.instance.clone();secondary.method_input=Some(slot);primary.secondary=Some(Box::new(secondary));
            let ap=self.project.scoped.implementations[primary.implementation].module;
            let bp=self.project.scoped.implementations[b.instance.implementation].module;
            function.name=format!("{}::{}::<{},{}>@{},{}",self.project.qualified_module(template.module),f.name,a.receiver_key,b.receiver_key,self.project.qualified_module(ap),self.project.qualified_module(bp));
            let id=self.project.functions.len();
            self.project.functions.push(FunctionEntry{module:template.module,function,span:template.span,visibility:Visibility::Private,
                trait_contract:None,trait_allocation:None,trait_ensures:None,bound_instance:Some(Box::new(primary))});
            self.project.bound_functions[index].pair_instances.entry((a.receiver_key.clone(),b.receiver_key.clone())).or_default().push(id);
        }
    }

    fn insert_name(
        &mut self,
        module: usize,
        name: &str,
        span: Span,
        symbol: Symbol,
        visibility: Visibility,
    ) -> bool {
        if matches!(name, "pkg" | "self" | "super" | "std" | "dep") {
            self.diagnostics.push(Diagnostic::error(
                "HUE-R003",
                format!("'{name}' is reserved for module paths"),
                span,
            ));
            return false;
        }
        let scope = &mut self.project.modules[module];
        let binding = Binding { symbol, visibility, span };
        if matches!(symbol, Symbol::Import(_)) {
            scope.import_names.entry(name.to_owned()).or_default().push(binding);
            // Discovery also consults import_names. Do not put an
            // unclassified alias in the ordinary binding table.
            return true;
        }
        let names = if matches!(symbol, Symbol::Definition(Target::Macro(_))) {
            &mut scope.macro_names
        } else { &mut scope.names };
        if names.get(name).is_some_and(|binding| matches!(binding.symbol, Symbol::Import(_))) {
            names.remove(name);
        }
        match names.entry(name.to_owned()) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(Binding {
                    symbol,
                    visibility,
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
                if matches!(symbol, Symbol::Import(_))
                    || matches!(entry.get().symbol, Symbol::Import(_))
                {
                    diagnostic.help.push("Rename an import with `as` or use the fully qualified path without importing it.".into());
                }
                self.diagnostics.push(diagnostic);
                false
            }
        }
    }

    fn resolve_imports(&mut self, finalize: bool) {
        // Recheck immediately before freezing imports; staged declarations,
        // headers and glob handling can add requirements after discovery.
        if !self.dormant_std_reexports.is_empty()&&self.std_facade_requires_eager() {
            self.force_eager_std_reexports();
            self.discover_paths();
        }
        let count = self.project.imports.len();
        let mut state = vec![[ImportState::Unvisited, ImportState::Unvisited]; count];
        for &id in &self.dormant_std_reexports {
            let deferred = ImportState::Finished(Err("deferred std re-export was not requested".into()));
            state[id] = [deferred.clone(), deferred];
        }
        let mut results = Vec::with_capacity(count);
        for index in 0..count {
            let import = &self.project.imports[index];
            let resolved = [NameNamespace::Value, NameNamespace::Macro]
                .map(|lane| resolve_import(&self.project, &mut state, index, lane, 0));
            if finalize && !self.dormant_std_reexports.contains(&index) {
                let mut dependencies = Vec::new();
                for lane in &resolved {
                    if let Ok(resolved) = lane {
                        if self.project.scoped.has_exports && let Target::Module(provider) = resolved.target {
                            self.project.scoped.imports.insert((import.module, provider));
                        }
                        dependencies.extend(resolved.via.iter().copied());
                        dependencies.extend(self.project.target_module(resolved.target));
                    }
                }
                dependencies.sort_unstable();
                dependencies.dedup();
                for to in dependencies.into_iter().filter(|&to| to != import.module) {
                    self.project.dependencies.push(Dependency { from: import.module, to, kind: DependencyKind::Import, span: import.span });
                }
                let failure = match (&resolved[0], &resolved[1]) {
                    (Err(value), Err(mac)) => Some(if value.starts_with("no item") && !mac.starts_with("no macro") { mac } else { value }),
                    (Err(error), Ok(_)) | (Ok(_), Err(error)) if error.starts_with("cannot re-export") || error.starts_with("ambiguous ") => Some(error),
                    _ => None,
                };
                if let Some(message) = failure {
                    self.diagnostics.push(Diagnostic::error("HUE-R004",
                        format!("cannot import '{}': {message}", import.path.join("::")), import.span));
                }
            }
            results.push(resolved.map(|lane| lane.map(|target| (target.target, target.ceiling))));
        }
        self.project.imported = results;

        // Materialize resolved aliases separately for package export, glob
        // enumeration, related locations and existing discovery infrastructure.
        // The resolver itself always uses the complete provisional alias list.
        for module in &mut self.project.modules {
            for names in [&mut module.names, &mut module.macro_names] {
                names.retain(|_, binding| !matches!(binding.symbol, Symbol::Import(_)));
            }
            for (name, aliases) in &module.import_names {
                for lane in [NameNamespace::Value, NameNamespace::Macro] {
                    let names = if lane == NameNamespace::Macro { &mut module.macro_names } else { &mut module.names };
                    for binding in aliases {
                        let Symbol::Import(index) = binding.symbol else { unreachable!() };
                        if !self.project.imported[index][lane.index()].is_ok() { continue; }
                        if let Some(previous) = names.get(name) {
                            if finalize {
                                let mut diagnostic = Diagnostic::error("HUE-R003",
                                    format!("'{}' is already defined in this module's {} namespace", name,
                                       if lane == NameNamespace::Macro { "macro" } else { "ordinary" }), binding.span);
                                diagnostic.related.push(Related { span: previous.span, message: format!("'{name}' first defined here") });
                                diagnostic.help.push("Rename an import with `as` or use the fully qualified path without importing it.".into());
                                self.diagnostics.push(diagnostic);
                            }
                        } else {
                            names.insert(name.clone(), *binding);
                        }
                    }
                }
            }
        }
        if finalize { self.check_import_cycles(); }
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
                    let target_root = self.project.modules[target].root;
                    if stack[start..]
                        .iter()
                        .any(|(module, _, _)| self.project.modules[*module].root != target_root)
                    {
                        diagnostic.help.push("Keep shared declarations in a package both sides can import. Put the trait implementation and concrete wiring in the package that imports both.".into());
                    }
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
    ceiling: Visibility,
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
    state: &mut [[ImportState; 2]],
    index: usize,
    lane: NameNamespace,
    depth: usize,
) -> Result<ResolvedImport, String> {
    if depth >= 128 {
        return Err("import alias chain exceeds the resolver limit".into());
    }
    let import = &project.imports[index];
    match &state[index][lane.index()] {
        ImportState::Unvisited => {}
        ImportState::Resolving => {
            return Err(format!("cyclic alias for '{}'", import.path.join("::")));
        }
        ImportState::Finished(result) => return result.clone(),
    }
    state[index][lane.index()] = ImportState::Resolving;
    let mut via = Vec::new();
    let result = project
        .resolve_path(import.module, &import.path, Some(index), lane, |dependency, namespace| {
            resolve_import(project, state, dependency, namespace, depth + 1)
                .map(|resolved| {
                    via.push(project.imports[dependency].module);
                    (resolved.target, resolved.ceiling)
                })
        })
        .and_then(|(target, visibility)| {
            if import.visibility > visibility {
                Err(format!(
                    "cannot re-export an item that {}",
                    visibility.denial()
                ))
            } else {
                Ok(ResolvedImport {
                    target,
                    ceiling: visibility,
                    via,
                })
            }
        });
    state[index][lane.index()] = ImportState::Finished(result.clone());
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};

            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("hue-resolve-{}-{nonce}-{id}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn write(&self, file: &str, text: &str) {
            fs::write(self.0.join(file), text).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            for file in [
                "main.hue",
                "first.hue",
                "second.hue",
                "caller.hue",
                "child.hue",
                "alias.hue",
                "bridge.hue",
                "bridge/main.hue",
                "engine/lib.hue",
                "platform_impl.hue",
            ] {
                let _ = fs::remove_file(self.0.join(file));
            }
            for directory in ["bridge", "engine"] {
                let _ = fs::remove_dir(self.0.join(directory));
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
        fixture.write("main.hue", "use first; use second;");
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

        fixture.write("main.hue", "use second;");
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
        fixture.write("main.hue", "use first; use second;");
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

        fixture.write("main.hue", "use second;");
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
    fn file_identity_rejects_hardlinks_to_an_already_loaded_module() {
        let fixture = Fixture::new();
        fixture.write("main.hue", "use first; use alias;");
        fixture.write("first.hue", "fn method() {}");
        fs::hard_link(fixture.0.join("first.hue"), fixture.0.join("alias.hue")).unwrap();

        let (_, errors) = load(&fixture.0, &mut Sources::default());
        assert!(
            errors
                .iter()
                .any(|error| error.code == "HUE-R002" && error.message.contains("pkg::first")),
            "{errors:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn file_identity_rejects_symlinks_to_an_already_loaded_module() {
        let fixture = Fixture::new();
        fixture.write("main.hue", "use first; use alias;");
        fixture.write("first.hue", "fn method() {}");
        std::os::unix::fs::symlink(fixture.0.join("first.hue"), fixture.0.join("alias.hue"))
            .unwrap();

        let (_, errors) = load(&fixture.0, &mut Sources::default());
        assert!(
            errors
                .iter()
                .any(|error| error.code == "HUE-R002" && error.message.contains("pkg::first")),
            "{errors:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_module_files_cannot_cross_workspace_package_boundaries() {
        let fixture = Fixture::new();
        let root = fixture.0.canonicalize().unwrap();
        let engine = root.join("engine");
        fs::create_dir(&engine).unwrap();
        fs::create_dir(root.join("bridge")).unwrap();
        fixture.write("engine/lib.hue", "pkg fn private() {}");
        fixture.write("main.hue", "use alias; fn main() {}");
        fixture.write("bridge/main.hue", "fn main() {}");
        for alias in ["alias.hue", "bridge.hue"] {
            std::os::unix::fs::symlink(engine.join("lib.hue"), root.join(alias)).unwrap();
        }

        for entry in ["main.hue", "bridge/main.hue"] {
            let graph = PackageGraph {
                name: "app".into(),
                root: SourcePackage {
                    entry: root.join(entry),
                    source_root: root.clone(),
                    kind: PackageKind::Exe,
                    dependencies: Default::default(),
                },
                dependencies: BTreeMap::new(),
                target: None,
                firmware: None,
                ape: false,
                forbid_heap: false,
                asset_limits: Default::default(),
                native_interfaces: Default::default(),
                package_dirs: [root.clone(), engine.clone()].into_iter().collect(),
            };
            let (_, errors) = load_cached_with_externs(
                &graph.root.entry,
                &mut Sources::default(),
                None,
                &BTreeMap::new(),
                Some(&graph),
                None,
                LoadOptions {
                    value_requests: None, syntax_cache: None, os: SourceOs::default(),
                    c_headers: Some(&HeaderOptions::default()), firmware: None,
                    external_target: None, shader_backend: None, native_shader_default: false, detailed_timings: false,
                },
            );
            assert!(
                errors.iter().any(|error| {
                    error.code == "HUE-R001" && error.message.contains("outside nested packages")
                }),
                "{entry}: {errors:?}"
            );
        }
    }

    #[test]
    fn parse_cache_checks_bytes_even_when_size_and_timestamp_stay_the_same() {
        let fixture = Fixture::new();
        fixture.write("main.hue", "fn one() {}");
        let source = fixture.0.join("main.hue");
        let modified = fs::metadata(&source).unwrap().modified().unwrap();
        let mut cache = ParseCache::default();
        let (first, errors) = load_cached(&fixture.0, &mut Sources::default(), &mut cache);
        assert!(errors.is_empty());
        assert_eq!(first.functions[0].function.name, "one");

        fixture.write("main.hue", "fn two() {}");
        File::options()
            .write(true)
            .open(&source)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert_eq!(fs::metadata(&source).unwrap().modified().unwrap(), modified);
        let (edited, errors) = load_cached(&fixture.0, &mut Sources::default(), &mut cache);
        assert!(errors.is_empty());
        assert_eq!(edited.functions[0].function.name, "two");
        assert_eq!(edited.parse_cache_misses, 1);
    }

    #[test]
    fn cached_children_follow_the_entry_target_when_selecting_std_paths() {
        let fixture = Fixture::new();
        fixture.write(
            "child.hue",
            "#[target(Windows)] fn win() -> i32 { std::primitive::min_i32(0, 1) }",
        );
        let mut cache = ParseCache::default();
        for (target, windows) in [
            ("hosted", true),
            ("freestanding", false),
            ("freestanding", false),
            ("hosted", true),
        ] {
            fixture.write(
                "main.hue",
                &format!("#[target({target})] use child; fn main() {{}}"),
            );
            let (project, diagnostics) = load_cached_with_externs(
                &fixture.0,
                &mut Sources::default(),
                Some(&mut cache),
                &BTreeMap::new(),
                None,
                None,
                LoadOptions {
                    os: SourceOs::Windows,
                    ..Default::default()
                },
            );
            assert!(diagnostics.is_empty(), "{diagnostics:?}");
            assert_eq!(project.std_root.is_some(), windows, "{target}");
            assert_eq!(
                project.functions.iter().any(|f| f.function.name == "win"),
                windows,
                "{target}"
            );
        }
    }

    #[test]
    fn std_consumers_load_only_requested_modules_and_their_dependencies() {
        let fixture = Fixture::new();
        let mut cache = ParseCache::default();
        for (input, files) in [
            ("fn f() { let std = 1; }", &[][..]),
            (
                "fn f() -> i32 { std::primitive::min_i32(3, 4) }",
                &["lib", "primitive"],
            ),
            (
                "use std::serialize::Serialize;",
                &["lib", "result", "serialize"],
            ),
            ("use std::syntax::*;", &["lib", "syntax"]),
            (
                "use std as s; fn f() -> i32 { s::primitive::min_i32(0, 1) }",
                &["lib", "primitive"],
            ),
            (
                "use std::collections as c; fn f() { let a: [Option<i32>; 2] = [None, None]; let x = c::buffer::get(&a, 1); }",
                &["collections", "collections::buffer", "lib"],
            ),
            (
                "fn f(std: i32) -> i32 { std.to_c() }",
                &["ffi", "lib", "result"],
            ),
            (
                "use std::parallel as p; use p::pool::map_u64;",
                &[
                    "lib",
                    "parallel",
                    "parallel::disjoint",
                    "parallel::handle",
                    "parallel::pool",
                ],
            ),
            (
                "use std::{array::get, option::or_i32};",
                &["array", "lib", "option"],
            ),
            (
                "use std::primitive::min_i32; fn f(x: i32) -> i32 { x.to_c() }",
                &["ffi", "lib", "primitive", "result"],
            ),
            (
                "use std::primitive::min_i32; @fn f(x: i32) -> i32 { (&x).clone@() }",
                &["clone", "lib", "primitive"],
            ),
        ] {
            fixture.write("main.hue", input);
            for _ in 0..2 {
                let mut sources = Sources::default();
                let (project, errors) = load_cached(&fixture.0, &mut sources, &mut cache);
                assert!(errors.is_empty(), "{input}: {errors:?}");
                let mut loaded: Vec<_> = (0..project.modules.len())
                    .filter(|&id| project.is_std_module(id) && project.module_source(id).is_some())
                    .map(|id| project.module_path(id).join("::"))
                    .collect();
                loaded.sort();
                assert_eq!(loaded, files, "{input}");
                assert_eq!(sources.files.len(), 1 + files.len(), "{input}");
            }
        }
    }

    #[test]
    fn collections_facade_demand_and_eager_fallback_are_reprojected_on_warm_edits() {
        let fixture=Fixture::new();
        let mut cache=ParseCache::default();
        let leafs=[
            "use std::collections as c; fn f() { let a:[Option<i32>;2]=[None,None]; let x=c::buffer::get(&a,1); }",
            "use std::collections::buffer as b; fn f() { let a:[Option<i32>;2]=[None,None]; let x=b::get(&a,1); }",
            "use std::collections::buffer::{get as take}; fn f() { let a:[Option<i32>;2]=[None,None]; let x=take(&a,1); }",
        ];
        let staged="use std::collections as c; use c::MapKey; #[derive(MapKey)] struct K{a:u64} fn main(){}";
        // This initially non-staged source demands only Map. Its newly
        // discovered key module contains a procedural macro; that is a
        // late eager-fallback trigger, not an assumption on source tokens.
        let late="use std::collections as c; fn f(value:c::Map<u64,u64>) {}";
        let cases=[leafs[0],leafs[0],leafs[1],leafs[2],late,staged,staged,leafs[0],leafs[0]];
        for input in cases {
            fixture.write("main.hue",input);
            let mut sources=Sources::default();
            let (project,errors)=load_cached(&fixture.0,&mut sources,&mut cache);
            assert!(errors.is_empty(),"{input}: {errors:?}");
            let mut loaded=project.modules.iter().enumerate().filter(|(id,_)|
                project.is_std_module(*id)&&project.module_source(*id).is_some())
                .map(|(id,_)|project.module_path(id).join("::")).collect::<Vec<_>>();
            loaded.sort();
            if input==staged||input==late {
                for name in ["collections::map","collections::set","collections::fixed_vec","collections::key"]{
                    assert!(loaded.contains(&name.to_owned()),"{loaded:?}");
                }
            }else{
                assert_eq!(loaded,["collections","collections::buffer","lib"],"{input}");
                assert_eq!(sources.files.len(),4);
                // The undemanded facade alias is deliberately not a usable
                // resolved target. No invented missing symbol is tolerated.
                assert!(project.lookup(0,&["std".into(),"collections".into(),"Map".into()]).is_err());
            }
        }
    }

    #[test]
    fn ordinary_user_reexports_still_eagerly_check_missing_private_and_cycles() {
        let fixture=Fixture::new();
        let mut cache=ParseCache::default();
        fixture.write("child.hue","pub struct Public{} fn hidden(){}");
        for (input,code) in [
            ("pub use pkg::child::Missing; fn main(){}","HUE-R004"),
            ("pub use pkg::child::hidden; fn main(){}","HUE-R004"),
            ("pub use pkg::first::A; fn main(){}","HUE-R005"),
        ]{
            fixture.write("first.hue","pub use pkg::second::B; pub struct A{}");
            fixture.write("second.hue","pub use pkg::first::A; pub struct B{}");
            fixture.write("main.hue",input);
            let (_,errors)=load_cached(&fixture.0,&mut Sources::default(),&mut cache);
            assert!(errors.iter().any(|d|d.code==code),"{input}: {errors:?}");
        }
    }

    #[test]
    fn std_pattern_macros_can_assemble_paths_after_import_resolution() {
        let fixture = Fixture::new();
        fixture.write(
            "main.hue",
            r#"
            macro pick { ($m: ident) => { std::$m::min_i32(7, 4) } }
            fn main() -> i32 { #pick[primitive] }
        "#,
        );
        let checked = crate::Session::default().check(&fixture.0, Default::default());
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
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

        fixture.write("main.hue", "use caller; fn user_only() {}");
        fixture.write("caller.hue", "use std::array::get; use std::syntax::*;");
        let mut sources = Sources::default();
        let (project, errors) = load_cached(&fixture.0, &mut sources, &mut cache);
        assert!(errors.is_empty(), "{errors:?}");
        let library = project.std_root.expect("qualified import loads std");
        assert_ne!(library, 0);
        assert!(project.is_std_module(library));
        let caller = project
            .modules
            .iter()
            .position(|module| module.name == "caller")
            .unwrap();
        assert!(!project.is_std_module(caller));
        assert!(project.std_discovery_time <= project.load_time);
        let imported = project
            .lookup_function(caller, &["get".into()])
            .unwrap();
        let entry = &project.functions[imported];
        assert!(sources.files[entry.span.file].path.ends_with("array.hue"));
        assert!(project.is_std_module(entry.module));
        assert_eq!(
            project.lookup_standard(caller, &["ExprSyntax".into()]),
            Some(StandardItem::Syntax)
        );
        assert!(
            project
                .lookup_function(entry.module, &["pkg".into(), "user_only".into()])
                .is_err()
        );
        assert!(
            project
                .lookup_function(
                    entry.module,
                    &["pkg".into(), "array".into(), "get".into()]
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
                #[target(freestanding)]
                #[allocator(platform::RegionAllocator)]
                use std::memory::Allocator as Alloc;
                use child;
            "#,
        );
        fixture.write(
            "child.hue",
            "use std::collections::Map; use std::path::Path;",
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
        let child = project
            .modules
            .iter()
            .position(|scope| scope.name == "child")
            .unwrap();
        assert!(matches!(project.lookup(child, &["Map".into()]), Ok((Target::Record(_), _))));
        assert_eq!(
            project.lookup_standard(child, &["Path".into()]),
            Some(StandardItem::Opaque)
        );
    }

    #[test]
    fn external_target_mounts_platform_root_and_selects_its_abi() {
        let fixture = Fixture::new();
        fixture.write(
            "main.hue",
            "use platform::value; fn main() -> i32 { value() }",
        );
        fixture.write("platform_impl.hue", "pub fn value() -> i32 { 7 }");
        let mut target = crate::target::ExternalTarget::new(CAbi::Sysv64);
        target
            .modules
            .insert("platform".into(), fixture.0.join("platform_impl.hue"));
        let mut session = crate::Session::default();
        session.set_external_target(target);
        let checked = session.check(&fixture.0.join("main.hue"), Default::default());
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        assert_eq!(checked.project.c_abi, CAbi::Sysv64);
        assert!(checked.project.custom_roots.contains_key("platform"));
        assert!(
            checked
                .project
                .functions
                .iter()
                .any(|function| function.function.name == "value")
        );
    }

    #[test]
    fn external_target_rejects_unlisted_optional_standard_capability() {
        let fixture = Fixture::new();
        fixture.write("main.hue", "use std::io::read_u8;");
        let target = crate::target::ExternalTarget::new(CAbi::default());
        let mut session = crate::Session::default();
        session.set_external_target(target);
        let checked = session.check(&fixture.0.join("main.hue"), Default::default());
        assert!(
            checked
                .diagnostics
                .iter()
                .any(|error| { error.code == "HUE-R008" && error.message.contains("std::io") }),
            "{:?}",
            checked.diagnostics
        );
    }

    #[test]
    fn external_target_rejects_missing_capability_through_std_alias() {
        let fixture = Fixture::new();
        fixture.write("main.hue", "use std as sdk; use sdk::io::read_u8;");
        let target = crate::target::ExternalTarget::new(CAbi::default());
        let mut session = crate::Session::default();
        session.set_external_target(target);
        let checked = session.check(&fixture.0.join("main.hue"), Default::default());
        assert!(
            checked
                .diagnostics
                .iter()
                .any(|error| { error.code == "HUE-R008" && error.message.contains("std::io") }),
            "{:?}",
            checked.diagnostics
        );
    }

    #[test]
    fn rejects_project_directive_conflicts_and_reserved_shadowing() {
        let fixture = Fixture::new();
        fixture.write(
            "main.hue",
            r#"
                #[allocator(First)]
                #[allocator(Second)]
                use child;
                #[allocator_hint(true)]
                fn std() {}
            "#,
        );
        fixture.write("child.hue", "#[target(hosted)]");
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
            "#[target(freestanding)] use std::os::Clock;",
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
                use first;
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
                pkg trait Identity<Output> {
                    #[requires(value >= 0)]
                    #[ensures(result >= 0)]
                    pkg fn value(self, value: i32) -> Output;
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
                    #[requires(n >= 0)]
                    #[ensures(result >= 0)]
                    fn read(n: i32) -> i32;
                }
                impl Read for i32 {
                    #[requires(value > 0)]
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
