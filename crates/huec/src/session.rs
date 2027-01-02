use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    call_graph,
    compiler_events::CompilerEvent,
    diag::{Diagnostic, Related, Sources, Span},
    inference::{self, InferredContract},
    ir::{Expr, Function, Signature},
    resolve::{self, AllocatorSelection, ParseCache, Project, TargetKind},
    sema,
    summaries::{FunctionSummary, Summaries, VerificationStatus},
    target::{ExternalTarget, FirmwareTarget},
    verify,
};

pub(crate) mod heap_policy;
pub(crate) mod provider_bridge;
mod library;
mod persistent;
pub(crate) mod target_capabilities;
mod unavailable_providers;

use library::{LibraryLayout, LibrarySnapshot};
pub use persistent::{
    DEFAULT_PROOF_CACHE_BYTES, PersistentCacheStats, ProofCacheInventory, inspect_proof_cache,
    prune_proof_cache,
};
use persistent::{DiskCache, FingerprintConfiguration};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub assume_allocation_success: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Timings {
    pub load: Duration,
    pub std_discovery: Duration,
    pub c_header: Duration,
    pub syntax_cache: Duration,
    pub macro_expansion_scope: Duration,
    pub generic_specialization_scope: Duration,
    pub resolution_replay_wall: Duration,
    pub resolution_replay_count: usize,
    pub sema_lower_wall: Duration,
    pub cache: Duration,
    pub diagnostics: Duration,
    pub lex: Duration,
    pub parse: Duration,
    pub resolve: Duration,
    pub types: Duration,
    pub verify: Duration,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CacheStats {
    pub hits: usize,
    pub misses: usize,
}

/// Size of process-local caches in entries, with retained parser source bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct CacheInventory {
    pub parsed_files: usize,
    pub parsed_source_bytes: usize,
    pub macro_entries: usize,
    pub typed_bodies: usize,
    pub staged_expressions: usize,
    pub function_reports: usize,
    pub portable_std_reports: usize,
    pub portable_std_relocated_reports: usize,
}

#[derive(Debug)]
pub struct Check {
    pub sources: Sources,
    pub project: Project,
    pub(crate) strict_heap_forbidden: bool,
    pub functions: Vec<Arc<Function>>,
    pub reports: Vec<Arc<verify::Report>>,
    pub summaries: Vec<FunctionSummary>,
    pub inferred_contracts: Vec<Option<String>>,
    /// Verified, body-derived caller conditions, indexed by function ID.
    /// Conditions are joined by `&&`. The corresponding typed signature
    /// holds the predicates and their operation spans in `inferred_origins`.
    pub inferred_requirements: Vec<Option<String>>,
    pub verification_layers: Vec<Vec<Vec<usize>>>,
    pub diagnostics: Vec<Diagnostic>,
    pub timings: Timings,
    pub cache: CacheStats,
    pub type_cache: CacheStats,
    pub persistent_type_hits: usize,
    pub body_lowering_workers: usize,
    pub std_cache: CacheStats,
    pub std_portable_hits: usize,
    pub persistent_cache: Option<PersistentCacheStats>,
    /// Per-function cache decision when explanations are requested.
    pub cache_decisions: Vec<&'static str>,
}

/// A source-level reservation. Native specialization and link reachability can
/// change which instances are present in an executable.
#[derive(Debug, serde::Serialize)]
pub struct DataStackRegion<'a> {
    pub function: usize,
    pub binding: &'a str,
    pub span: Span,
    pub capacity_elements: usize,
    pub alignment_bytes: u64,
    pub reserved_bytes: u64,
}

impl Check {
    pub fn data_stack_regions(&self) -> impl Iterator<Item = DataStackRegion<'_>> {
        self.functions.iter().flat_map(|function| {
            function.locals.iter().filter_map(|local| {
                let crate::ir::Type::DataArray(item, capacity) = &local.ty else {
                    return None;
                };
                let layout = crate::layout::value(item)?;
                Some(DataStackRegion {
                    function: function.id,
                    binding: &local.name,
                    span: local.span,
                    capacity_elements: *capacity,
                    alignment_bytes: layout.align,
                    reserved_bytes: layout.size * (*capacity as u64),
                })
            })
        })
    }

    /// Typed scalar static declarations, excluding linker padding and runtime data.
    pub fn scalar_static_payload_bytes(&self) -> Option<u64> {
        if self.project.statics.is_empty() {
            return Some(0);
        }
        let statics = self.project.typed_statics.get()?;
        statics.iter().try_fold(0u64, |total, storage| {
            let storage = storage.as_ref()?;
            if storage.constant {
                return Some(total);
            }
            let bytes = crate::layout::value(&storage.ty)?.size;
            total.checked_add(bytes)
        })
    }

    /// The verified transitive effects of the executable entry, if present.
    pub fn runtime_entry_summary(&self) -> Option<&FunctionSummary> {
        self.project
            .functions
            .iter()
            .position(|entry| self.project.is_runtime_entry(entry))
            .and_then(|id| self.summaries.get(id))
    }

    /// Audit all application modules. Imported std contributes through its
    /// callers, unless std itself is the entry being audited (module zero).
    pub fn is_trust_audit_root(&self, module: usize) -> bool {
        self.project.std_root == Some(0) || !self.project.is_std_module(module)
    }

    pub fn has_unchecked_operations(&self) -> bool {
        self.summaries
            .iter()
            .zip(&self.project.functions)
            .any(|(summary, function)| {
                summary.status == VerificationStatus::Unverified
                    && self.is_trust_audit_root(function.module)
            })
    }

    /// Reached scalar premises in the application and its dependencies.
    pub fn assumes_local_trust(&self) -> bool {
        self.summaries
            .iter()
            .zip(&self.project.functions)
            .any(|(summary, function)| {
                summary.assumes_local_trust && self.is_trust_audit_root(function.module)
            })
    }

    /// Foreign trust in the checked program, including transitive library calls.
    pub fn assumes_foreign_contracts(&self) -> bool {
        self.functions.iter().any(|function| {
            function
                .signature
                .ffi
                .as_ref()
                .is_some_and(|ffi| ffi.trusted_caller)
        }) || self
            .summaries
            .iter()
            .zip(&self.project.functions)
            .any(|(summary, function)| {
                summary.assumes_foreign_contracts && self.is_trust_audit_root(function.module)
            })
            || self
                .project
                .c_modules
                .keys()
                .any(|&module| self.is_trust_audit_root(module))
            || !self.project.links.is_empty()
    }
}

type EventSink = Box<dyn for<'a> FnMut(CompilerEvent<'a>) + Send>;

#[derive(Default)]
pub struct Session {
    source_os: crate::target::SourceOs,
    path: PathBuf,
    externs: BTreeMap<String, PathBuf>,
    packages: Option<resolve::PackageGraph>,
    firmware: Option<FirmwareTarget>,
    external_target: Option<ExternalTarget>,
    shader_backend: crate::shader::ShaderBackend,
    native_shader_default: bool,
    c_options: crate::ffi::bindgen::HeaderOptions,
    cache: HashMap<usize, Cached>,
    parsed: ParseCache,
    typed: sema::TypeCache,
    std_snapshot: Option<LibrarySnapshot>,
    proof_cache_path: Option<PathBuf>,
    shared_proof_cache: bool,
    adaptive_default_shared: bool,
    proof_cache_budget: Option<usize>,
    verification_jobs: Option<usize>,
    detailed_timings: bool,
    one_shot: bool,
    explain_cache: bool,
    compiler_events: Option<EventSink>,
}

struct Cached {
    function: Arc<Function>,
    settings: Settings,
    contracts: Vec<(usize, Signature)>,
    callees: Vec<(usize, Option<FunctionSummary>)>,
    report: Arc<verify::Report>,
    heap: Arc<HeapConfiguration>,
    inferred: Option<InferredContract>,
    call_memory: Option<Arc<crate::ir::CallMemory>>,
    requirements: Vec<LiftedRequirement>,
    can_infer: bool,
    track_statics: bool,
}

impl Session {
    /// Optional extra phase measurements; never changes verification or cache authority.
    pub fn set_detailed_timings(&mut self, enabled:bool) {self.detailed_timings=enabled;}
    /// Observe a compilation in phase order. Callbacks are synchronous and
    /// read-only. They see the same typed functions that the verifier receives.
    pub fn set_compiler_events(
        &mut self,
        listener: impl for<'a> FnMut(CompilerEvent<'a>) + Send + 'static,
    ) {
        self.compiler_events = Some(Box::new(listener));
    }

    pub fn clear_compiler_events(&mut self) {
        self.compiler_events = None;
    }

    fn reset_frontend(&mut self) {
        self.parsed = ParseCache::default();
        self.typed = sema::TypeCache::default();
        self.cache.clear();
        self.std_snapshot = None;
    }

    /// Select declarations for one APE projection without changing its ABI.
    pub fn set_source_os(&mut self, os: crate::target::SourceOs) {
        if self.source_os != os {
            self.source_os = os;
            self.reset_frontend();
        }
    }

    pub fn set_c_header_options(&mut self, options: crate::ffi::bindgen::HeaderOptions) {
        if self.c_options != options {
            self.c_options = options;
            self.reset_frontend();
        }
    }

    /// Select the ABI of an explicit CLI firmware recipe. When unset, an
    /// existing board selection in the package graph still applies.
    pub fn set_firmware_target(&mut self, firmware: Option<FirmwareTarget>) {
        if self.firmware != firmware {
            self.firmware = firmware;
            self.reset_frontend();
        }
    }

    /// Select a local external toolchain target. The target is part of source
    /// resolution, ABI checking and cache identity, so changing it clears all
    /// reusable frontend state before the next check.
    pub fn set_external_target(&mut self, target: ExternalTarget) {
        if self.external_target.as_ref() != Some(&target) {
            self.external_target = Some(target);
            self.reset_frontend();
        }
    }

    /// Choose GPU bytecode for imports; C/Cranelift CPU selection is unrelated.
    pub fn set_shader_backend(&mut self, backend: crate::shader::ShaderBackend) {
        if self.native_shader_default || self.shader_backend != backend {
            self.native_shader_default = false;
            self.shader_backend = backend;
            self.reset_frontend();
        }
    }

    /// Select the CLI's ordinary native-host shader default. This is resolved
    /// with the actual project environment; explicit backend selections and
    /// the programmatic session's existing Vulkan default remain available.
    pub fn use_native_shader_default(&mut self) {
        if !self.native_shader_default {
            self.native_shader_default = true;
            self.shader_backend = crate::shader::ShaderBackend::Vulkan;
            self.reset_frontend();
        }
    }

    /// Remove a previously selected local external target.
    pub fn clear_external_target(&mut self) {
        if self.external_target.take().is_some() {
            self.reset_frontend();
        }
    }

    /// Check without preparing process-local cache entries for a subsequent check.
    pub fn one_shot() -> Self {
        Self {
            one_shot: true,
            ..Self::default()
        }
    }

    /// Use a trusted local file to persist unconditional verified proofs.
    pub fn set_proof_cache_path(&mut self, path: PathBuf) {
        self.proof_cache_path = Some(path);
        self.shared_proof_cache = false;
        self.adaptive_default_shared = false;
    }

    /// Use a trusted shared cache snapshot instead of a project-local snapshot.
    pub fn set_shared_proof_cache_path(&mut self, path: PathBuf) {
        self.proof_cache_path = Some(path);
        self.shared_proof_cache = true;
        self.adaptive_default_shared = false;
    }

    /// Automatic shared-cache admission for a one-shot CLI check. Explicit
    /// persistent/shared cache setters retain their previous semantics.
    pub fn set_default_shared_proof_cache_path(&mut self,path:PathBuf){
        self.set_shared_proof_cache_path(path);
        self.adaptive_default_shared=true;
    }

    pub fn set_proof_cache_budget(&mut self, bytes: usize) {
        self.proof_cache_budget = Some(bytes);
    }

    /// Limit independent body-lowering and verification workers.
    pub fn set_verification_jobs(&mut self, jobs: usize) {
        self.verification_jobs = Some(jobs.max(1));
    }

    pub fn explain_cache(&mut self, explain: bool) {
        self.explain_cache = explain;
    }

    /// Discard all reusable results, including the portable std snapshot.
    /// Previously returned checks remain valid.
    pub fn clear_cache(&mut self) {
        *self = Self::default();
    }

    pub fn cache_inventory(&self) -> CacheInventory {
        let (parsed_files, parsed_source_bytes, macro_entries) = self.parsed.inventory();
        let (typed_bodies, staged_expressions) = self.typed.inventory();
        CacheInventory {
            parsed_files,
            parsed_source_bytes,
            macro_entries,
            typed_bodies,
            staged_expressions,
            function_reports: self.cache.len(),
            portable_std_reports: self
                .std_snapshot
                .as_ref()
                .map_or(0, LibrarySnapshot::report_count),
            portable_std_relocated_reports: self.std_snapshot.as_ref().map_or(0, LibrarySnapshot::relocated_report_count),
        }
    }

    pub fn check(&mut self, path: &Path, settings: Settings) -> Check {
        self.check_with_externs(path, settings, &BTreeMap::new())
    }

    /// Check the entry package and explicitly supplied external package roots together.
    pub fn check_with_externs(
        &mut self,
        path: &Path,
        settings: Settings,
        externs: &BTreeMap<String, PathBuf>,
    ) -> Check {
        self.check_sources(path, settings, externs, None, None, false)
    }

    /// Check a proposed entry edit with a fresh session before publishing it.
    pub fn check_entry_text(
        path: &Path,
        settings: Settings,
        externs: &BTreeMap<String, PathBuf>,
        text: String,
    ) -> Check {
        Self::one_shot().check_edited_entry(path, settings, externs, text)
    }

    /// Check a proposed source edit using this session's C tool configuration.
    pub fn check_edited_entry(
        &mut self,
        path: &Path,
        settings: Settings,
        externs: &BTreeMap<String, PathBuf>,
        text: String,
    ) -> Check {
        self.check_sources(path, settings, externs, None, Some(text), false)
    }

    /// Check a native library for publication with its header and contract sidecar.
    pub fn check_native_library(packages: &resolve::PackageGraph) -> Check {
        Self::one_shot().check_native_library_source(packages, None)
    }

    /// Analyze the producer's source or a proposed edit under the same policy.
    /// The export exception applies only to this call. The caller must also
    /// validate the generated interface before accepting a library contract.
    pub fn check_native_library_source(
        &mut self,
        packages: &resolve::PackageGraph,
        entry_text: Option<String>,
    ) -> Check {
        let contract_library = packages.root.kind == resolve::PackageKind::Lib
            && packages.target == Some(TargetKind::Hosted)
            && !packages.ape
            && packages.firmware.is_none()
            && self.firmware.is_none();
        self.check_sources(
            &packages.root.entry,
            Settings::default(),
            &BTreeMap::new(),
            Some(packages),
            entry_text,
            contract_library,
        )
    }

    pub fn check_package(&mut self, packages: &resolve::PackageGraph, settings: Settings) -> Check {
        self.check_sources(
            &packages.root.entry,
            settings,
            &BTreeMap::new(),
            Some(packages),
            None,
            false,
        )
    }

    pub fn check_edited_package(
        &mut self,
        packages: &resolve::PackageGraph,
        settings: Settings,
        text: String,
    ) -> Check {
        self.check_sources(
            &packages.root.entry,
            settings,
            &BTreeMap::new(),
            Some(packages),
            Some(text),
            false,
        )
    }

    fn check_sources(
        &mut self,
        path: &Path,
        settings: Settings,
        externs: &BTreeMap<String, PathBuf>,
        packages: Option<&resolve::PackageGraph>,
        entry_text: Option<String>,
        contract_library: bool,
    ) -> Check {
        if path != self.path || externs != &self.externs || packages != self.packages.as_ref() {
            self.cache.clear();
            self.parsed = ParseCache::default();
            self.typed = sema::TypeCache::default();
            self.path = path.to_path_buf();
            self.externs.clone_from(externs);
            self.packages = packages.cloned();
        }
        if let Some(emit) = &mut self.compiler_events {
            emit(CompilerEvent::Started { entry: path });
        }
        let mut sources = Sources::default();
        let shared = self
            .proof_cache_path
            .as_deref()
            .filter(|_| self.shared_proof_cache)
            .and_then(Path::parent);
        let mut value_requests = BTreeSet::new();
        let (mut project, mut diagnostics) = resolve::load_cached_with_externs(
            path,
            &mut sources,
            (!self.one_shot).then_some(&mut self.parsed),
            externs,
            packages,
            entry_text.clone(),
            resolve::LoadOptions {
                value_requests: Some(&value_requests),
                syntax_cache: shared,
                os: self.source_os,
                c_headers: Some(&self.c_options),
                firmware: self.firmware,
                external_target: self.external_target.as_ref(),
                shader_backend: Some(&self.shader_backend),
                native_shader_default: self.native_shader_default,
                detailed_timings: self.detailed_timings,
            },
        );
        let mut timings = Timings {
            load: project.load_time,
            std_discovery: project.std_discovery_time,
            c_header:project.c_header_time,
            syntax_cache:project.syntax_cache_time,
            macro_expansion_scope:project.macro_expansion_scope_time,
            generic_specialization_scope:project.generic_specialization_scope_time,
            lex: project.lex_time,
            parse: project.parse_time,
            resolve: project.resolution_time,
            ..Timings::default()
        };
        let mut functions = Vec::new();
        let mut verification = ProjectVerification::default();

        let mut type_cache = CacheStats::default();
        let mut persistent_type_hits = 0;
        let mut body_lowering_workers = 0;
        if diagnostics.is_empty() {
            let start = Instant::now();
            // Request value specializations only after semantic argument types
            // are known. Replay name resolution so generated instances pass
            // through staging/associated lowering and every normal proof phase.
            let mut replay_count = 0usize;
            let mut replay_time = Duration::ZERO;
            let (signatures, lowered, errors, hits, staged) = loop {
                let lower_started=self.detailed_timings.then(Instant::now);
                let result = sema::lower_cached(
                    &project,
                    &mut self.typed,
                    !self.one_shot,
                    shared,
                    self.verification_jobs.unwrap_or(8).min(
                        std::thread::available_parallelism().map_or(1, usize::from),
                    ),
                );
                if let Some(started)=lower_started {timings.sema_lower_wall+=started.elapsed();}
                let requested = project.take_value_requests();
                if requested.is_empty() {
                    break result;
                }
                let bound_demand=requested.iter().any(|request|request.is_bound_demand());
                let old = value_requests.len();
                value_requests.extend(requested);
                replay_count += 1;
                if value_requests.len() == old || value_requests.len() > 256 || replay_count > 32 {
                    if let Some(d)=result.2.first() {
                        diagnostics.push(Diagnostic::error(
                            "HUE-T015",
                            if bound_demand {"inferred bound specialization cannot progress or exceeds the 256 instance / 32 replay budget"} else {"inferred value specialization cannot progress or exceeds the 256 instance / 32 replay budget"},
                            d.span,
                        ));
                    }
                    break result;
                }
                let replay_started = Instant::now();
                let mut new_sources = Sources::default();
                let (new_project, new_diagnostics) = resolve::load_cached_with_externs(
                    path,
                    &mut new_sources,
                    (!self.one_shot).then_some(&mut self.parsed),
                    externs,
                    packages,
                    entry_text.clone(),
                    resolve::LoadOptions {
                        value_requests: Some(&value_requests),
                        syntax_cache: shared,
                        os: self.source_os,
                        c_headers: Some(&self.c_options),
                        firmware: self.firmware,
                        external_target: self.external_target.as_ref(),
                shader_backend: Some(&self.shader_backend),
                native_shader_default: self.native_shader_default,
                detailed_timings: self.detailed_timings,
                    },
                );
                replay_time += replay_started.elapsed();
                timings.resolution_replay_wall=replay_time;
                timings.resolution_replay_count=replay_count;
                timings.load += new_project.load_time;
                timings.std_discovery += new_project.std_discovery_time;
                timings.c_header += new_project.c_header_time;
                timings.syntax_cache += new_project.syntax_cache_time;
                timings.macro_expansion_scope += new_project.macro_expansion_scope_time;
                timings.generic_specialization_scope += new_project.generic_specialization_scope_time;
                timings.lex += new_project.lex_time;
                timings.parse += new_project.parse_time;
                timings.resolve += new_project.resolution_time;
                if !new_diagnostics.is_empty() {
                    // Retain diagnostic span identities from the replay while
                    // preventing all partial IR from entering verification.
                    sources = new_sources;
                    project = new_project;
                    diagnostics.extend(new_diagnostics);
                    break (Vec::new(), Vec::new(), Vec::new(), 0, sema::empty_staged_metadata());
                }
                project = new_project;
                sources = new_sources;
            };
            // Publish only the final consistent project (including inferred instances).
            if diagnostics.is_empty() && let Some(emit) = &mut self.compiler_events {
                emit(CompilerEvent::Resolved {
                    project: &project,
                    sources: &sources,
                });
            }
            persistent_type_hits = self.typed.disk_hits;
            body_lowering_workers = self.typed.body_lowering_workers;
            type_cache = CacheStats {
                hits,
                misses: lowered.len() - hits,
            };
            functions = lowered;
            project.functions.extend(staged.entries);
            diagnostics.extend(errors);

            if diagnostics.is_empty() {
                timings.types = start.elapsed().saturating_sub(replay_time);
                if let Some(emit) = &mut self.compiler_events {
                    emit(CompilerEvent::Typed {
                        project: &project,
                        sources: &sources,
                        functions: &functions,
                        records: &staged.records,
                        deferred_templates: &staged.templates,
                    });
                }
                let start = Instant::now();
                let (unavailable, gate)=unavailable_providers::classify(&project,&functions);
                diagnostics.extend(gate);
                verification = self.verify(
                    &functions,
                    signatures,
                    settings,
                    &project,
                    &sources,
                    &staged.templates,
                    &unavailable,
                );
                for (function, requirements) in functions.iter_mut().zip(&verification.requirements)
                {
                    if !requirements.is_empty() {
                        publish_requirements(&mut Arc::make_mut(function).signature, requirements);
                    }
                }

                timings.cache = verification.cache_time;
                timings.verify = start.elapsed().saturating_sub(timings.cache);
                let diagnostics_start = Instant::now();
                for report in &verification.reports {
                    diagnostics.extend(report.diagnostics.iter().cloned().map(|mut diagnostic| {
                        if diagnostic.code == "HUE-M018"
                            && let Some(call) = report
                                .reached_calls
                                .iter()
                                .find(|call| call.span == diagnostic.span)
                        {
                            attach_allocation_trace(
                                &mut diagnostic,
                                call.callee,
                                &verification.reports,
                            );
                        }
                        diagnostic
                    }));
                }
                diagnose_data_stack_reentry(&functions, &verification.layers, project.native_virtual_data_stacks(), &mut diagnostics);
                diagnose_native_exports(
                    &functions,
                    &verification,
                    !project.library_entry(),
                    contract_library.then_some(&project),
                    &mut diagnostics,
                );
                if let Some(root) = project.slot_provider() {
                    let mut selectors = BTreeMap::from([(
                        root,
                        project.allocator.as_ref().expect("selected provider").span,
                    )]);
                    for (_, selection, mode) in project.module_allocator_selections() {
                        if let Some(crate::ir::AllocatorMode::SlotProvider(id)) = mode {
                            selectors.entry(id).or_insert(selection.span);
                        }
                    }
                    for function in &functions {
                        for block in &function.blocks {
                            if let crate::ir::AllocatorMode::SlotProvider(id) = block.allocator {
                                selectors
                                    .entry(id)
                                    .or_insert(function.signature.declaration);
                            }
                        }
                    }
                    for (id, span) in selectors {
                        if let Some(diagnostic) = crate::native::verify_slot_selector(
                            &functions[id],
                            &verification.summaries[id],
                            span,
                        ) {
                            diagnostics.push(diagnostic);
                        }
                    }
                }
                timings.diagnostics += diagnostics_start.elapsed();
            } else {
                timings.types = start.elapsed().saturating_sub(replay_time);
            }
        }
        let diagnostics_start = Instant::now();
        diagnostics.sort_by(|a, b| {
            match (&a.coherence, &b.coherence) {
                (Some(a), Some(b)) => {
                    return (&a.trait_path, &a.trait_arguments, &a.receiver).cmp(&(
                        &b.trait_path,
                        &b.trait_arguments,
                        &b.receiver,
                    ));
                }
                (Some(_), None) => return std::cmp::Ordering::Greater,
                (None, Some(_)) => return std::cmp::Ordering::Less,
                (None, None) => {}
            }
            (a.span.file, a.span.start, a.span.end, &a.code, &a.message).cmp(&(
                b.span.file,
                b.span.start,
                b.span.end,
                &b.code,
                &b.message,
            ))
        });
        diagnostics.dedup();
        timings.diagnostics += diagnostics_start.elapsed();
        let mut check = Check {
            strict_heap_forbidden: packages.is_some_and(|graph|graph.forbid_heap),
            sources,
            project,
            functions,
            reports: verification.reports,
            summaries: verification.summaries,
            inferred_contracts: verification.inferred_contracts,
            inferred_requirements: verification
                .requirements
                .iter()
                .map(|requirements| {
                    (!requirements.is_empty()).then(|| {
                        requirements
                            .iter()
                            .map(|requirement| requirement.description.as_str())
                            .collect::<Vec<_>>()
                            .join(" && ")
                    })
                })
                .collect(),
            verification_layers: verification.layers,
            diagnostics,
            timings,
            cache: verification.cache,
            type_cache,
            persistent_type_hits,
            body_lowering_workers,
            std_cache: verification.std_cache,
            std_portable_hits: verification.std_portable_hits,
            persistent_cache: verification.persistent_cache,
            cache_decisions: verification.cache_decisions,
        };
        let approved_provider = match provider_bridge::admit(&check) {
            Ok(bridge) => bridge,
            Err(diagnostic) => { check.diagnostics.push(diagnostic); None }
        };
        if let Some(diagnostic) = target_capabilities::check(&check,approved_provider.as_ref().map(|b|b.leaf)) {
            check.diagnostics.push(diagnostic);
        } else if check.project.ape && check.diagnostics.is_empty() {
            // Keep the entry-package ban on foreign declarations. Reachable
            // calls get the more useful call chain from target_capabilities.
            if let Some(entry) = check.functions.iter().find(|function| {
                let entry = &check.project.functions[function.id];
                check.project.is_entry_package(entry.module)
                    && entry.function.ffi.is_some()
                    && !target_capabilities::ape_project_c_import(&check, function.id)
            }) {
                check.diagnostics.push(crate::diag::Diagnostic::error(
                    "HUE-R008",
                    "target 'ape' FFI declarations require a trusted C import backed by a C source in the same module",
                    entry.signature.declaration,
                ));
            }
        }
        if check.project.external_target.as_ref().is_some_and(|t|t.static_slots())
            && check.project.slot_provider().is_none()
        {
            check.diagnostics.push(crate::diag::Diagnostic::error("HUE-PKG002",
                "static_slots requires a root #[allocator(selector)] with an independently verified bounded slot policy",
                Span::default()));
        }
        if (packages.is_some_and(|graph| graph.forbid_heap)
            || self.external_target.as_ref().is_some_and(|target| !target.capabilities.contains("heap")))
            && let Some(diagnostic) = heap_policy::check(
                &check,
                packages.map_or(resolve::PackageKind::Exe, |graph| graph.root.kind),
                approved_provider.as_ref()
                    .filter(|_|!check.strict_heap_forbidden).map(|p|&p.conditional_heap_functions),
                heap_policy::bounded_static_slots(&check),
            )
        {
            check.diagnostics.push(diagnostic);
        }
        if let Some(emit) = &mut self.compiler_events {
            emit(CompilerEvent::Finished { check: &check });
        }
        check
    }

    fn verify(
        &mut self,
        functions: &[Arc<Function>],
        mut signatures: Vec<Signature>,
        settings: Settings,
        project: &Project,
        sources: &Sources,
        deferred: &BTreeSet<usize>,
        unavailable: &BTreeSet<usize>,
    ) -> ProjectVerification {
        let setup = Instant::now();
        // Publication is per verification run. A prior proof-state value is
        // never an input match in the current source signature.
        for signature in &mut signatures {
            if signature.trait_handle_contract == crate::ir::TraitHandleContract::Verified {
                signature.trait_handle_contract = crate::ir::TraitHandleContract::None;
            }
            if signature.trait_memory_contract == crate::ir::TraitMemoryContract::Verified {
                signature.trait_memory_contract = crate::ir::TraitMemoryContract::None;
            }
        }
        let heap = Arc::new(HeapConfiguration {
            target: project.target,
            firmware: project.firmware,
            ape: project.ape,
            source_os: project.source_os,
            c_abi: project.c_abi,
            links: project
                .links
                .iter()
                .map(|(name, (kind, _))| (name.clone(), *kind))
                .collect(),
            allocator: project.allocator.clone(),
            allocator_mode: project.default_allocator_mode(),
            scoped_refusal: functions.iter().any(|function| {
                function
                    .blocks
                    .iter()
                    .any(|block| block.allocator == crate::ir::AllocatorMode::Refuse)
            }),
        });
        let policy = heap.policy();
        let track_statics = project.statics.iter().any(|entry| entry.declaration.mutable);
        self.cache.retain(|id, _| *id < functions.len());
        let layers = call_graph::schedule(functions);
        let eligible = eligible_functions(project, functions, &layers);
        let mut requirements: Vec<Vec<LiftedRequirement>> = vec![Vec::new(); functions.len()];
        let mut reports = vec![None; functions.len()];
        let mut trusted_callees = vec![false; functions.len()];
        let mut inferred_contracts = vec![None; functions.len()];
        let mut summaries = Summaries::new(functions.len());
        let mut cache = CacheStats::default();
        // Cache admission is a performance decision only: no report or
        // verification authority is derived from this syntactic class.
        // Restrict it to automatic one-shot CLI checks so explicit cache
        // experiments and the ordinary in-process proof cache are unchanged.
        let skip_cheap=if self.adaptive_default_shared&&self.shared_proof_cache&&self.one_shot
            &&!self.explain_cache&&self.proof_cache_path.is_some()&&project.statics.is_empty(){
            functions.iter().enumerate().map(|(id,f)|
                !eligible[id]&&!deferred.contains(&id)&&!unavailable.contains(&id)&&cheap_shared_body(f)
            ).collect::<Vec<_>>()
        }else{Vec::new()};
        let cheap_count=skip_cheap.iter().filter(|&&skip|skip).count();
        let bypass_disk=cheap_count>0&&functions.iter().enumerate().all(|(id,f)|
            skip_cheap[id]||deferred.contains(&id)||unavailable.contains(&id)||f.signature.foreign.is_some());
        let disk_path = self.proof_cache_path.as_deref()
            .filter(|_| project.statics.is_empty()&&!bypass_disk).map(Path::to_owned);
        let budget = self.proof_cache_budget.unwrap_or(DEFAULT_PROOF_CACHE_BYTES);
        let disk_jobs = self.verification_jobs.unwrap_or(8);
        let shared = self.shared_proof_cache;
        let open_disk = || disk_path.as_deref().map(|path| {
            if shared {
                DiskCache::open_shared_jobs(path, budget, disk_jobs)
            } else {
                DiskCache::open_with_budget_jobs(path, budget, disk_jobs)
            }
        });
        // Only the automatic cache of an already-populated reusable Session
        // may avoid touching disk. Every in-memory proof still goes through
        // cache_invalidation, and a single miss opens the latest snapshot.
        // Explicit cache paths/budgets/explanations retain normal behavior.
        let mut deferred_disk = disk_path.is_some() && shared
            && self.adaptive_default_shared && !self.one_shot
            && !self.explain_cache && self.proof_cache_budget.is_none()
            && !self.cache.is_empty();
        let mut disk = if deferred_disk { None } else { open_disk() };
        let mut fingerprint_active = deferred_disk
            || disk.as_ref().is_some_and(DiskCache::available);
        // Keep the usual exact fingerprints even for earlier memory hits.
        // If a later layer misses, publication can merge all current reports
        // using the same per-layer dependency summaries as an eager open.
        let fingerprint_configuration = fingerprint_active.then(|| {
            let config = FingerprintConfiguration::new(settings, &heap, &self.externs);
            if shared {
                config.shared(project, sources, functions)
            } else {
                config
            }
        });
        let mut fingerprint_bytes = persistent::FingerprintBytes::default();
        let mut fingerprints = (disk.is_some() || deferred_disk)
            .then(|| vec![None; functions.len()]);
        let mut cache_decisions = if self.explain_cache {
            vec![""; functions.len()]
        } else {
            Vec::new()
        };
        let max_threads = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(self.verification_jobs.unwrap_or(8));

        let layout = if self.one_shot || !project.statics.is_empty() {
            None
        } else {
            LibraryLayout::discover(project, functions)
        };
        let mut portable = self.std_snapshot.as_mut().zip(layout.as_ref())
            .and_then(|(snapshot, layout)| snapshot.prepare_reuse(layout, sources, settings, heap.as_ref()));
        let mut std_portable_hits = 0;
        let mut cache_time = setup.elapsed();
        let mut std_cache = CacheStats::default();
        let mut fingerprint_workers = usize::from(fingerprint_configuration.is_some());
        for layer in &layers {
            let lookup_start = Instant::now();
            let mut misses = Vec::new();
            let mut imported = Vec::new();
            // Current signatures and completed dependency summaries remain
            // immutable until the whole layer has been looked up and verified.
            // Fingerprints do not access the mutable cache. Keep lookup and
            // policy decisions in the original layer order.
            let parallel_fingerprints = if fingerprint_active && max_threads > 1
                && layer.iter().map(Vec::len).sum::<usize>() >= 256
                && let Some(configuration) = fingerprint_configuration.as_ref()
            {
                let ids = layer.iter().flatten().copied().collect::<Vec<_>>();
                let chunk = ids.len().div_ceil(max_threads.min(8));
                fingerprint_workers = fingerprint_workers.max(ids.len().div_ceil(chunk));
                let signatures = &signatures;
                let summaries = &summaries.completed;
                let eligible = &eligible;
                let skip_cheap=&skip_cheap;
                Some(std::thread::scope(|scope| {
                    let mut tasks = Vec::new();
                    for group in ids.chunks(chunk) {
                        tasks.push(scope.spawn(move || {
                            let mut scratch = persistent::FingerprintBytes::default();
                            group
                                .iter()
                                .map(|&id| {
                                    if deferred.contains(&id) || unavailable.contains(&id)
                                        ||skip_cheap.get(id).copied().unwrap_or(false) {
                                        return None;
                                    }
                                    persistent::fingerprint(
                                        &functions[id],
                                        project,
                                        signatures,
                                        summaries,
                                        configuration,
                                        &mut scratch,
                                        eligible[id],
                                    )
                                })
                                .collect::<Vec<_>>()
                        }));
                    }
                    let mut values = Vec::with_capacity(ids.len());
                    for task in tasks {
                        values.extend(task.join().expect("fingerprint worker completed"));
                    }
                    values.into_iter()
                }))
            } else {
                None
            };
            let mut parallel_fingerprints = parallel_fingerprints;
            for &id in layer.iter().flatten() {
                let precomputed = parallel_fingerprints
                    .as_mut()
                    .map(|values| values.next().expect("one fingerprint per layer member"));
                if deferred.contains(&id) || unavailable.contains(&id) {
                    reports[id] = Some(Arc::new(verify::Report::default()));
                    self.cache.remove(&id);
                    continue;
                }
                let function = &functions[id];
                let fingerprint = if fingerprint_active { precomputed.unwrap_or_else(|| {
                    if skip_cheap.get(id).copied().unwrap_or(false){return None;}
                    fingerprint_configuration
                        .as_ref()
                        .and_then(|configuration| {
                            persistent::fingerprint(
                                function,
                                project,
                                &signatures,
                                &summaries.completed,
                                configuration,
                                &mut fingerprint_bytes,
                                eligible[id],
                            )
                        })
                }) } else { None };
                let previous = self.cache.get(&id);
                let invalidation = previous.map_or(Some("cold"), |entry| {
                    cache_invalidation(
                        entry,
                        function,
                        settings,
                        &heap,
                        eligible[id],
                        track_statics,
                        &signatures,
                        &summaries.completed,
                    )
                });
                let hit = previous.filter(|_| invalidation.is_none());
                if deferred_disk && hit.is_none() {
                    disk = open_disk();
                    deferred_disk = false;
                    fingerprint_active = disk.as_ref().is_some_and(DiskCache::available);
                }
                let in_std = project.is_std_module(project.functions[id].module);
                let decision = if let Some(entry) = hit {
                    cache.hits += 1;
                    std_cache.hits += usize::from(in_std);
                    reports[id] = Some(Arc::clone(&entry.report));
                    requirements[id].clone_from(&entry.requirements);
                    "memory_hit"
                } else if in_std
                    && let Some(reuse) = portable.as_mut()
                    && let Some(report) = reuse.report(id)
                {
                    cache.hits += 1;
                    std_cache.hits += 1;
                    std_portable_hits += 1;
                    // Standard-library proofs are not eligible for inference.
                    imported.push((id, report, Vec::new()));
                    "portable_std_hit"
                } else {
                    let restore = if let (Some(disk), Some(fingerprint)) =
                        (disk.as_mut().filter(|disk| disk.available()), &fingerprint)
                    {
                        disk.lookup(id, fingerprint, function, sources, eligible[id])
                    } else {
                        Err("persistent_ineligible")
                    };
                    match restore {
                        Ok(proof) => {
                            cache.hits += 1;
                            std_cache.hits += usize::from(in_std);
                            imported.push((id, Arc::new(proof.report), proof.requirements));
                            "persistent_hit"
                        }
                        Err(reason) => {
                            cache.misses += 1;
                            std_cache.misses += usize::from(in_std);
                            misses.push(id);
                            if previous.is_none() && disk.is_some() {
                                reason
                            } else {
                                invalidation.unwrap_or("cold")
                            }
                        }
                    }
                };
                if let Some(decisions) = cache_decisions.get_mut(id) {
                    *decisions = decision;
                }
                if let Some(fingerprints) = &mut fingerprints {
                    fingerprints[id] = fingerprint;
                }
            }

            cache_time += lookup_start.elapsed();
            let checked = verify_layer(&misses, max_threads, |id| {
                verify_with_requirements(
                    &functions[id],
                    &signatures,
                    settings,
                    &trusted_callees,
                    policy,
                    eligible[id],
                    track_statics,
                )
            });
            let commit_start = Instant::now();
            let new_reports = misses
                .into_iter()
                .zip(checked)
                .map(|(id, proof)| (id, Arc::new(proof.report), proof.requirements));
            for (id, report, lifted) in new_reports.chain(imported) {
                if self.one_shot {
                    reports[id] = Some(report);
                    requirements[id] = lifted;
                    continue;
                }
                let function = &functions[id];
                let reached: BTreeSet<_> = report
                    .reached_calls
                    .iter()
                    .map(|call| call.callee)
                    .collect();
                self.cache.insert(
                    id,
                    Cached {
                        function: Arc::clone(function),
                        settings,
                        contracts: function
                            .callees
                            .iter()
                            .map(|&callee| (callee, signatures[callee].clone()))
                            .collect(),
                        callees: reached
                            .into_iter()
                            .map(|callee| (callee, summaries.completed[callee]))
                            .collect(),
                        report: Arc::clone(&report),
                        heap: Arc::clone(&heap),
                        inferred: inference::infer(function, report.return_facts),
                        call_memory: call_memory(function, &report),
                        requirements: lifted.clone(),
                        can_infer: eligible[id],
                        track_statics,
                    },
                );
                reports[id] = Some(report);
                requirements[id] = lifted;
            }

            for group in layer {
                summaries.complete_group(group, functions, &mut reports);
                for &id in group {
                    if deferred.contains(&id) || unavailable.contains(&id) {
                        summaries.completed[id]
                            .as_mut()
                            .expect("template summary")
                            .status = if unavailable.contains(&id) { VerificationStatus::Unavailable } else { VerificationStatus::Declared };
                        continue;
                    }
                    trusted_callees[id] =
                        summaries.completed[id].expect("completed summary").status
                            == VerificationStatus::Verified;
                    if trusted_callees[id] {
                        publish_requirements(&mut signatures[id], &requirements[id]);
                        let report = reports[id].as_deref().expect("verified function report");
                        let summary = summaries.completed[id].expect("completed summary");
                        if signatures[id].trait_handle_contract == crate::ir::TraitHandleContract::Matched
                            && group.len() == 1 && !functions[id].callees.contains(&id)
                            && functions[id].trait_contract.is_some()
                            && signatures[id].foreign.is_none() && signatures[id].ffi.is_none()
                            && signatures[id].type_params == 0
                            && signatures[id].unavailable_effect_closers.is_empty()
                            && !summary.assumes_local_trust && !summary.assumes_allocation_success
                            && report.unchecked_bounds.is_empty()
                            && signatures[id].permission_frame.as_ref().is_some_and(|frame|
                                !frame.handle_borrows.is_empty()
                                && report.proven_sites.iter().any(|site|
                                    site.code == "HUE-M097" && site.span == frame.span))
                        {
                            // Conditional declared native contracts remain
                            // conditional through the same reached-call edge.
                            // This fact supplies only the declared borrow
                            // obligation, not implementation-specific effects.
                            signatures[id].trait_handle_contract = crate::ir::TraitHandleContract::Verified;
                        }
                        // complete_group rejects an explicit empty projection
                        // unless its entire current proof qualifies. Publish
                        // only now, never in a source or restored body.
                        if signatures[id].trait_memory_contract==crate::ir::TraitMemoryContract::Matched
                            && functions[id].signature.trait_memory_contract==crate::ir::TraitMemoryContract::Matched
                            && functions[id].trait_contract.is_some()
                            && signatures[id].permission_frame==functions[id].signature.permission_frame
                            && signatures[id].empty_trait_memory_shape()
                            && group.len()==1 && !functions[id].callees.contains(&id)
                            && summary.independently_verified()
                        {
                            signatures[id].trait_memory_contract=crate::ir::TraitMemoryContract::Verified;
                        }
                        if signatures[id].provider_allocation==crate::ir::ProviderAllocation::Candidate
                            && signatures[id].body_allocation==crate::syntax::AllocationEffect::Free
                            && summary.independently_verified() && !summary.effects.may_allocate
                            && !summary.effects.may_resize && !summary.effects.may_deallocate
                        {
                            signatures[id].provider_allocation=crate::ir::ProviderAllocation::VerifiedFree;
                        }
                        signatures[id].dispatch_ready = persistent::trusted(summary)
                            && signatures[id].foreign.is_none()
                            && signatures[id].permission_frame.as_ref().is_none_or(|frame| frame.handle_borrows.is_empty())
                            && signatures[id].allocation == crate::syntax::AllocationEffect::Free
                            && !summary.effects.may_allocate
                            && !summary.effects.may_deallocate
                            && report.static_effects.is_empty();
                        // Certified empty interfaces need a definite summary even
                        // in programs without statics; absence remains unknown.
                        if (!project.statics.is_empty()
                            || signatures[id].trait_memory_contract==crate::ir::TraitMemoryContract::Verified)
                            && persistent::trusted(summary) {
                            signatures[id].static_effects =
                                Some(Arc::new(report.static_effects.clone()));
                        }
                        if persistent::trusted(summary)
                            || (summary.assumes_foreign_contracts
                                && !summary.assumes_local_trust
                                && !summary.assumes_allocation_success
                                && !report.read_footprint.unknown
                                && !report.write_footprint.unknown)
                        {
                            let footprint = &report.write_footprint;
                            signatures[id].call_write_footprint = Some(if footprint.is_empty() {
                                static EMPTY: std::sync::OnceLock<Arc<crate::ir::WriteFootprint>> =
                                    std::sync::OnceLock::new();
                                EMPTY.get_or_init(Arc::default).clone()
                            } else {
                                Arc::new(footprint.clone())
                            });
                            let deallocates = summaries.completed[id]
                                .expect("completed summary")
                                .effects
                                .may_deallocate;
                            signatures[id].call_permissions =
                                Some(if !deallocates && report.read_footprint.is_empty() {
                                    static EMPTY: std::sync::OnceLock<
                                        Arc<crate::ir::CallPermissions>,
                                    > = std::sync::OnceLock::new();
                                    EMPTY
                                        .get_or_init(|| {
                                            Arc::new(crate::ir::CallPermissions {
                                                reads: Default::default(),
                                                deallocates: false,
                                            })
                                        })
                                        .clone()
                                } else {
                                    Arc::new(crate::ir::CallPermissions {
                                        reads: report.read_footprint.clone(),
                                        deallocates,
                                    })
                                });
                        }
                        let inferred = if let Some(cached) = self.cache.get(&id) {
                            signatures[id].call_memory = cached.call_memory.clone();
                            cached.inferred.clone()
                        } else {
                            let report = reports[id].as_deref().expect("verified function report");
                            signatures[id].call_memory = call_memory(&functions[id], report);
                            inference::infer(&functions[id], report.return_facts)
                        };
                        // The local report/memory entry may have been cached
                        // before transitive verdicts were complete. Only the
                        // final independent summary publishes enum tag facts.
                        let publish_owner_enum=summary.independently_verified()
                            && group.len()==1 && !functions[id].callees.contains(&id)
                            && functions[id].trait_contract.is_none();
                        if !publish_owner_enum
                            && let Some(memory)=&mut signatures[id].call_memory
                            && memory.owner_enum_result.is_some()
                        {
                            Arc::make_mut(memory).owner_enum_result=None;
                            if memory.scalar_update.is_none() && memory.owner_result.is_none()
                                && memory.text_result.is_none() && memory.slice_result.is_none()
                            {signatures[id].call_memory=None;}
                        }
                        if let Some(inferred) = inferred {
                            signatures[id].ensures.push(inferred.expression);
                            inferred_contracts[id] = Some(inferred.description);
                        }
                    } else if summaries.completed[id]
                        .is_some_and(|s| s.status == VerificationStatus::Unverified)
                    {
                        // Unchecked bodies can still owe ordinary preconditions.
                        // Never publish inferred results or memory summaries.
                        publish_requirements(&mut signatures[id], &requirements[id]);
                    } else {
                        requirements[id].clear();
                    }
                }
            }
            cache_time += commit_start.elapsed();
        }
        // This is capability availability, not proof elision: the ordinary
        // verifier checked every body above. Only dormant distributed std
        // depending on an actually missing allocator may be unavailable.
        // Complete the gate before publishing ANY portable/disk proof.
        if matches!(policy, verify::HeapPolicy::Missing) {
            let unavailable = unavailable_providers::missing_allocator_dormant(
                project, functions, &reports);
            for (id, diagnostics) in unavailable {
                let original = Arc::clone(reports[id].as_ref().expect("checked dormant std report"));
                // Preserve unrelated diagnostics and audit sites, but no
                // arithmetic, memory, inferred contract or success proof.
                reports[id] = Some(Arc::new(verify::Report {
                    diagnostics,
                    local_trust: original.local_trust.clone(),
                    unchecked_bounds: original.unchecked_bounds.clone(),
                    trusted_c: original.trusted_c.clone(),
                    assumes_foreign_contracts: original.assumes_foreign_contracts,
                    allocation_assumptions: original.allocation_assumptions.clone(),
                    ..Default::default()
                }));
                summaries.completed[id].as_mut().expect("completed summary").status =
                    VerificationStatus::Unavailable;
                self.cache.remove(&id);
                requirements[id].clear();
                inferred_contracts[id] = None;
                if let Some(decision) = cache_decisions.get_mut(id) {
                    *decision = "unavailable_allocator";
                }
                if let Some(fingerprints) = &mut fingerprints {
                    fingerprints[id] = None;
                }
            }
        }
        let snapshot_start = Instant::now();
        if portable.is_none()
            && let Some(layout) = layout.as_ref()
            && let Some(snapshot) = LibrarySnapshot::capture(
                layout,
                sources,
                settings,
                heap,
                layout.functions.iter().map(|&id| {
                    // A foreign or allocation assumption is tied to the
                    // originating check rather than to a portable proof.
                    summaries.completed[id]
                        .is_some_and(persistent::trusted)
                        .then(|| Arc::clone(&self.cache[&id].report))
                }),
            )
        {
            self.std_snapshot = Some(snapshot);
        }
        let persistent_cache = disk.map(|mut disk| {
            disk.stats.fingerprint_workers = fingerprint_workers;
            disk.stats.skipped_cheap=cheap_count;
            for (id, fingerprint) in fingerprints
                .expect("configured proof fingerprints")
                .into_iter()
                .enumerate()
            {
                if let Some(fingerprint) = fingerprint
                    && summaries.completed[id].is_some_and(persistent::trusted)
                    && let Some(report) = &reports[id]
                    && persistent::eligible(report)
                {
                    disk.store(id, fingerprint, &functions[id], report, &requirements[id]);
                }
            }
            disk.finish()
        }).or_else(|| deferred_disk.then(|| PersistentCacheStats {
            // No snapshot was observed or consumed, so bytes/retained entries
            // are intentionally unobserved (zero), not a report of disk usage.
            // Do not undo another process's publication or prune on a no-op.
            status: "deferred_memory_only",
            budget_bytes: budget.min(DEFAULT_PROOF_CACHE_BYTES),
            fingerprint_workers,
            ..PersistentCacheStats::default()
        })).or_else(|| bypass_disk.then(||PersistentCacheStats{
            status:"bypassed_cheap",
            budget_bytes:self.proof_cache_budget.unwrap_or(DEFAULT_PROOF_CACHE_BYTES).min(DEFAULT_PROOF_CACHE_BYTES),
            skipped_cheap:cheap_count,
            ..PersistentCacheStats::default()
        }));
        cache_time += snapshot_start.elapsed();
        ProjectVerification {
            reports: reports.into_iter().map(Option::unwrap).collect(),
            summaries: summaries
                .completed
                .into_iter()
                .map(Option::unwrap)
                .collect(),
            inferred_contracts,
            layers,
            cache,
            cache_time,
            std_cache,
            std_portable_hits,
            persistent_cache,
            cache_decisions,
            requirements,
        }
    }
}

/// Native code can call an export with arbitrary scalar values and may call it
/// concurrently. Only the explicit library producer may restrict the scalar
/// input domain using a representable, published cross-language contract.
fn diagnose_native_exports(
    functions: &[Arc<Function>],
    verification: &ProjectVerification,
    executable: bool,
    contract_library: Option<&Project>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for function in functions.iter().filter(|function| {
        function
            .signature
            .ffi
            .as_ref()
            .is_some_and(|ffi| ffi.export)
    }) {
        let id = function.id;
        let signature = &function.signature;
        let summary = &verification.summaries[id];
        let report = &verification.reports[id];
        let trusted = signature.ffi.as_ref().is_some_and(|ffi| ffi.trusted_caller);
        let raw_parameters = if trusted { verify::raw_boundary_parameters(signature) } else { Vec::new() };
        // An executable-internal, explicitly trusted ownership bridge receives
        // unique live initialized owners, not arbitrary C addresses. Its
        // allocator must be the same thread-safe Hue allocator on both sides.
        // Do not admit this private representation to a published C library.
        let owner_parameters: Vec<usize> = signature.params.iter().enumerate()
            .filter_map(|(index, param)| param.ty.is_opaque_owner_transfer().then_some(index))
            .collect();
        let has_opaque_borrow = signature.params.iter().any(|p| p.ty.is_opaque_owner_borrow());
        let has_opaque_owners = !owner_parameters.is_empty() || signature.ret.is_opaque_owner_transfer();
        let opaque_transfer = trusted && executable && contract_library.is_none()
            && has_opaque_owners
            && signature.requires.is_empty()
            && !signature.inferred_requirement
            && signature.params.iter().all(|param| {
                param.ty.is_opaque_owner_transfer()
                    || matches!(param.ty, crate::ir::Type::Int(_) | crate::ir::Type::Bool | crate::ir::Type::CFloat(_))
            });
        // The private executable can enter a verified scalar callback that
        // allocates and retires local ownership using Hue's hosted allocator.
        // No foreign caller pointers, owner transfers, or preconditions are
        // admitted here. Public native libraries retain the original policy.
        let private_allocating_scalar = trusted && executable && contract_library.is_none()
            && signature.allocation == crate::syntax::AllocationEffect::MayAllocate
            && !signature.inferred_requirement && signature.requires.is_empty()
            && !has_opaque_owners && !has_opaque_borrow
            && signature.params.iter().all(|param| matches!(param.ty, crate::ir::Type::Int(_) | crate::ir::Type::CFloat(_)))
            && matches!(signature.ret, crate::ir::Type::Int(_) | crate::ir::Type::CFloat(_) | crate::ir::Type::Unit);
        let span_parameters: Vec<usize> = signature.params.iter().enumerate()
            .filter_map(|(index,param)| param.ty.is_native_byte_span().then_some(index)).collect();
        let private_byte_span = trusted && executable && contract_library.is_none()
            && span_parameters.len() == 1 && owner_parameters.is_empty() && !has_opaque_borrow
            && !signature.inferred_requirement && signature.requires.is_empty()
            && signature.params.iter().all(|param| param.ty.is_native_byte_span()
                || matches!(param.ty, crate::ir::Type::Int(_) | crate::ir::Type::CFloat(_)))
            && (signature.ret.is_opaque_owner_transfer() || matches!(signature.ret, crate::ir::Type::Int(_) | crate::ir::Type::CFloat(_) | crate::ir::Type::Unit));
        let local_parameters = |index: usize| raw_parameters.contains(&index)
            || private_byte_span && span_parameters.contains(&index)
            || opaque_transfer && owner_parameters.contains(&index);
        // Private read-only record exports may allocate only locally and
        // use explicitly reviewed native resources, while their incoming
        // owner graph remains live and immutable. Published libraries retain
        // their stricter ABI. The common footprint gate below still applies.
        let opaque_read = has_opaque_borrow && trusted && executable && contract_library.is_none()
            && raw_parameters.len()==1 && !signature.inferred_requirement
            && (summary.independently_verified() || (summary.assumes_foreign_contracts && crate::FunctionSummary {
                assumes_foreign_contracts:false, ..*summary
            }.independently_verified()))
            && !report.write_footprint.unknown && report.write_footprint.writes.is_empty();
        let library_export = contract_library
            .filter(|project| project.is_entry_package(project.functions[id].module));
        let reason = if library_export
            .is_some_and(|project| project.projected_contract_exports.contains(&id))
        {
            "A CRepr adapter cannot carry the logical req or ens into a native contract table. Export a scalar wrapper instead."
        } else if has_opaque_borrow && !opaque_read {
            "The opaque read bridge needs one shared, live initialized Hue record and independently verified read-only executable work."
        } else if !span_parameters.is_empty() && !private_byte_span {
            "A trusted byte-span bridge is restricted to one initialized read-only span and scalar inputs with a scalar or unique closed owner result."
        } else if has_opaque_owners && !opaque_transfer && !private_byte_span {
            "An opaque ownership bridge is restricted to trusted executable definitions with scalar and unique-owner inputs and no inferred or explicit preconditions."
        } else if trusted && !opaque_transfer && !private_allocating_scalar && !private_byte_span && (raw_parameters.is_empty() || signature.inferred_requirement) {
            "The trusted caller boundary needs an explicit whole-object raw memory contract."
        } else if !trusted
            && !signature.requires.is_empty()
            && !(library_export.is_some()
                && crate::huelib::producer_contracts::allows_preconditions(signature))
        {
            if library_export.is_some() {
                "A native library req must be a supported explicit integer comparison on a scalar C export."
            } else {
                "Foreign callers can supply any ABI-valid arguments."
            }
        } else if !summary.independently_verified()
            && !(executable
                && summary.assumes_foreign_contracts
                && crate::FunctionSummary {
                    assumes_foreign_contracts: false,
                    ..*summary
                }
                .independently_verified())
        {
            // Executable adapters may call reviewed native code, including a
            // trusted whole-object caller boundary. The raw entry contract,
            // allocation and exact memory footprint still must pass below.
            // This relaxes admission only, never the proof or audit summary.
            "The exported body must verify. Only executable exports may depend on reviewed foreign contracts."
        } else if !opaque_transfer && !private_allocating_scalar && !private_byte_span && !opaque_read && (signature.allocation != crate::syntax::AllocationEffect::Free
            || summary.effects.may_deallocate)
        {
            "Exports currently require allocation-free code with no deallocation."
        } else if report.static_effects.unknown
            || report
                .static_effects
                .reads
                .iter()
                .any(|storage| storage.mutable)
            || !report.static_effects.writes.is_empty()
            || report.read_footprint.unknown
            || report.write_footprint.unknown
            || report
                .read_footprint
                .reads
                .iter()
                .any(|place| !local_parameters(place.parameter))
            || report
                .write_footprint
                .writes
                .iter()
                .any(|place| !local_parameters(place.parameter))
        {
            "Foreign callers can enter concurrently, so the export needs a verified local memory footprint."
        } else {
            continue;
        };
        let mut error = Diagnostic::error(
            "HUE-F020",
            "Hue export does not establish its native entry contract",
            signature.declaration,
        );
        error.reason.push(reason.into());
        error.help.push("Handle invalid inputs inside the export and keep its reachable work independent of mutable global storage and allocator state.".into());
        if contract_library.is_none()
            && !signature.requires.is_empty()
            && crate::huelib::producer_contracts::allows_preconditions(signature)
        {
            error.help.push("For a standalone native library with a published caller contract, analyze with `hue check FILE.hue --library` and publish with `hue lib build`.".into());
        }
        diagnostics.push(error);
    }
}

/// Fixed global backing cannot have overlapping invocations. Hosted regions
/// with an activation-private layout instead use a real frame or isolated
/// virtual mapping and require no extra reentry restriction. The ordinary
/// escape/lifetime and native entry contracts remain independently checked.
fn diagnose_data_stack_reentry(
    functions: &[Arc<Function>],
    layers: &[Vec<Vec<usize>>],
    activation_private:bool,
    diagnostics: &mut Vec<Diagnostic>,
) {
    use crate::ir::Type;

    let local_region = |function: &Function| {
        function
            .locals
            .iter()
            .find(|local| matches!(local.ty, Type::DataArray(..))
                && !(activation_private && crate::layout::activation_data_stack(&local.ty).is_some()))
            .map(|local| local.span)
    };
    if !functions
        .iter()
        .any(|function| local_region(function).is_some())
    {
        return;
    }

    let mut uses_region = vec![None; functions.len()];
    for component in layers.iter().flatten() {
        let recursive =
            component.len() > 1 || functions[component[0]].callees.contains(&component[0]);
        for &id in component {
            if let Some(span) = local_region(&functions[id])
                && recursive
            {
                let mut error = Diagnostic::error(
                    "HUE-M041",
                    "Recursive calls can reenter a live data-stack region",
                    span,
                );
                error.help.push("Move the data-stack local into a directly called nonrecursive helper or use a fixed inline array in each invocation.".into());
                diagnostics.push(error);
            }
        }
        let origin = component
            .iter()
            .find_map(|&id| local_region(&functions[id]))
            .or_else(|| {
                component
                    .iter()
                    .flat_map(|&id| &functions[id].callees)
                    .find_map(|&callee| uses_region[callee])
            });
        for &id in component {
            uses_region[id] = origin;
        }
    }

    for function in functions {
        if function
            .signature
            .ffi
            .as_ref()
            .is_some_and(|ffi| ffi.export)
            && let Some(span) = uses_region[function.id]
        {
            let mut error = Diagnostic::error(
                "HUE-M041",
                "A native export can reenter a data-stack region",
                function.signature.declaration,
            );
            error.related.push(Related {
                span,
                message: "This data-stack region is reachable from the export".into(),
            });
            error.help.push(
                "Use fixed inline storage within functions reachable from native exports.".into(),
            );
            diagnostics.push(error);
        }
        for &target in &function.address_taken {
            if let Some(span) = uses_region[target] {
                let mut error = Diagnostic::error(
                    "HUE-M041",
                    "A function value can reenter a data-stack region",
                    function.signature.declaration,
                );
                error.related.push(Related {
                    span,
                    message: "This data-stack region is reachable from the captured function"
                        .into(),
                });
                error.related.push(Related {
                    span: functions[target].signature.declaration,
                    message: "Captured function or trait implementation".into(),
                });
                error.help.push("Call the function directly, or use fixed inline storage for callbacks and dynamic trait methods.".into());
                diagnostics.push(error);
            }
        }
    }
}

fn call_memory(function: &Function, report: &verify::Report) -> Option<Arc<crate::ir::CallMemory>> {
    let scalar_update = inference::scalar_update(function);
    let owner_result = match report.return_facts {
        Some(inference::ReturnFacts::Owned(facts)) => Some(facts),
        _ => None,
    };
    let owner_enum_result=match report.return_facts {
        Some(inference::ReturnFacts::OwnerEnum { tag_field: Some((tag,field)) })
            if !report.inference_blocked && function.trait_contract.is_none()
                && !function.callees.contains(&function.id)
                && verify::valid_owner_enum_tag(&function.signature,tag,field) =>
                Some(crate::ir::OwnerEnumResult {return_ty:function.signature.ret.clone(),tag,field}),
        _=>None,
    };
    (scalar_update.is_some() || owner_result.is_some() || owner_enum_result.is_some()
        || report.text_return.is_some() || report.slice_return.is_some()).then(|| {
        Arc::new(crate::ir::CallMemory {
            scalar_update,
            owner_result,
            owner_enum_result,
            text_result: report.text_return.clone(),
            slice_result: report.slice_return,
        })
    })
}

#[derive(Default)]
struct ProjectVerification {
    reports: Vec<Arc<verify::Report>>,
    summaries: Vec<FunctionSummary>,
    inferred_contracts: Vec<Option<String>>,
    layers: Vec<Vec<Vec<usize>>>,
    cache: CacheStats,
    cache_time: Duration,
    std_cache: CacheStats,
    std_portable_hits: usize,
    persistent_cache: Option<PersistentCacheStats>,
    cache_decisions: Vec<&'static str>,
    requirements: Vec<Vec<LiftedRequirement>>,
}

fn cache_invalidation(
    entry: &Cached,
    function: &Function,
    settings: Settings,
    heap: &HeapConfiguration,
    can_infer: bool,
    track_statics: bool,
    signatures: &[Signature],
    completed: &[Option<FunctionSummary>],
) -> Option<&'static str> {
    if entry.settings != settings || entry.heap.as_ref() != heap || entry.track_statics != track_statics {
        Some("configuration_changed")
    } else if entry.function.as_ref() != function {
        Some("function_changed")
    } else if entry.can_infer != can_infer {
        Some("inference_scope_changed")
    } else if entry.contracts.len() != function.callees.len()
        || entry
            .contracts
            .iter()
            .zip(&function.callees)
            .any(|((old_id, contract), &id)| {
                *old_id != id
                    || !same_call_contract(contract, &signatures[id])
                    || (contract.call_write_footprint != signatures[id].call_write_footprint
                        || contract.call_permissions != signatures[id].call_permissions)
                        && entry
                            .callees
                            .binary_search_by_key(&id, |&(callee, _)| callee)
                            .is_ok()
            })
    {
        Some("dependency_contract_changed")
    } else if entry
        .callees
        .iter()
        .any(|&(callee, prior)| prior != completed[callee])
    {
        Some("dependency_verification_changed")
    } else {
        None
    }
}

fn attach_allocation_trace(
    diagnostic: &mut Diagnostic,
    callee: usize,
    reports: &[Arc<verify::Report>],
) {
    let mut pending = VecDeque::from([(callee, Vec::new())]);
    let mut visited = BTreeSet::new();
    while let Some((id, path)) = pending.pop_front() {
        if visited.len() == 64 {
            break;
        }
        if !visited.insert(id) {
            continue;
        }
        let report = &reports[id];
        if let Some(origin) = report.allocation_origin {
            diagnostic
                .related
                .extend(path.into_iter().map(|span| Related {
                    span,
                    message: "Allocation effect passes through this call".into(),
                }));
            diagnostic.related.push(Related {
                span: origin,
                message: "Heap operation reached here".into(),
            });
            return;
        }
        if path.len() < 8 {
            for call in &report.reached_calls {
                let mut next = path.clone();
                next.push(call.span);
                pending.push_back((call.callee, next));
            }
        }
    }
}

fn verify_layer<T: Send>(
    misses: &[usize],
    max_threads: usize,
    verify: impl Sync + Fn(usize) -> T,
) -> Vec<T> {
    let threads = max_threads.min(misses.len().div_ceil(64));
    let check_chunk = |chunk: &[usize]| -> Vec<T> { chunk.iter().copied().map(&verify).collect() };
    if threads <= 1 {
        return check_chunk(misses);
    }
    std::thread::scope(|scope| {
        let handles: Vec<_> = misses
            .chunks(misses.len().div_ceil(threads))
            .map(|chunk| scope.spawn(|| check_chunk(chunk)))
            .collect();
        handles
            .into_iter()
            .flat_map(|thread| thread.join().expect("verification worker"))
            .collect()
    })
}

#[derive(Clone)]
struct LiftedRequirement {
    condition: Expr,
    origins: Vec<Span>,
    description: String,
}

struct FunctionProof {
    report: verify::Report,
    requirements: Vec<LiftedRequirement>,
}

const MAX_INFERRED_REQUIREMENTS: usize = 8;

/// The narrow first admission class is demonstrably bounded: no inputs,
/// calls, control-flow splits, references, owners, effects, contracts or
/// static/staged work. Small scalar expressions are still fully verified on
/// every one-shot check; being cheap grants absolutely no proof facts.
fn cheap_shared_body(f:&Function)->bool{
    use crate::{ir::{ExprKind as E,InstrKind as I,Terminator as T,Type,IntBitsOp},syntax::{AllocationEffect,BinOp}};
    fn scalar(ty:&Type)->bool{
        matches!(ty,Type::Unit|Type::Bool|Type::Char)||matches!(ty,Type::Int(i) if i.bits<=64)
    }
    fn expression(e:&Expr,budget:&mut usize)->bool{
        let Some(left)=budget.checked_sub(1) else{return false;};
        *budget=left;
        if !scalar(&e.ty){return false;}
        match &e.kind{
            E::Int(_)|E::Bool(_)|E::Char(_)|E::Unit|E::Local(_)=>true,
            E::Binary(BinOp::Add|BinOp::Sub|BinOp::Mul,a,b)|
            E::IntBits(IntBitsOp::WrapAdd|IntBitsOp::WrapSub|IntBitsOp::WrapMul|
                IntBitsOp::And|IntBitsOp::Or|IntBitsOp::Xor,a,b)=>expression(a,budget)&&expression(b,budget),
            _=>false,
        }
    }
    let sig=&f.signature;
    if !sig.params.is_empty()||!scalar(&sig.ret)||sig.type_params!=0
        ||sig.foreign.is_some()||sig.ffi.is_some()
        ||sig.allocation!=AllocationEffect::Free||sig.body_allocation!=AllocationEffect::Free
        ||sig.provider_allocation!=crate::ir::ProviderAllocation::None
        ||!sig.requires.is_empty()||!sig.ensures.is_empty()||sig.declared_ensures.is_some()
        ||sig.inferred_requirement||sig.permission_frame.is_some()||sig.mutable_statics
        ||f.trait_contract.is_some()||f.iteration_bound.is_some()||f.has_staging
        ||!f.callees.is_empty()||!f.address_taken.is_empty()||f.effects!=crate::ir::Effects::default()
        ||f.locals.len()>8||!f.locals.iter().all(|p|!p.mutable&&scalar(&p.ty))
        ||f.blocks.is_empty()||f.blocks.len()>4{return false;}
    let mut seen=[false;4];let mut index=0;let mut budget=16usize;
    loop{
        let Some(block)=f.blocks.get(index) else{return false;};
        if seen[index]||block.allocator!=crate::ir::AllocatorMode::Inherit{return false;}
        seen[index]=true;
        for instruction in &block.instructions{
            let Some(left)=budget.checked_sub(1) else{return false;};budget=left;
            match &instruction.kind{
                I::Live(_,Some(value)) if expression(value,&mut budget)=>{},
                I::End(_)=>{},
                _=>return false,
            }
        }
        match &block.end{
            T::Goto(next)=>index=*next,
            T::Return(value)=>{
                if !expression(value,&mut budget){return false;}
                // An empty unreachable terminator after an explicit return
                // is harmless, but never classify additional actual work.
                return f.blocks.iter().enumerate().all(|(i,b)|seen[i]||
                    (b.instructions.is_empty()&&matches!(b.end,T::Unreachable)));
            }
            _=>return false,
        }
    }
}

fn eligible_functions(
    project: &Project,
    functions: &[Arc<Function>],
    layers: &[Vec<Vec<usize>>],
) -> Vec<bool> {
    let mut called = vec![false; functions.len()];
    for function in functions {
        for &callee in &function.callees {
            if callee != function.id {
                called[callee] = true;
            }
        }
    }
    let mut eligible = vec![false; functions.len()];
    for group in layers.iter().flatten() {
        let [id] = group.as_slice() else {
            continue;
        };
        let function = &functions[*id];
        eligible[*id] = called[*id]
            && !function.callees.contains(id)
            && function.signature.name != "main"
            && function.signature.requires.is_empty()
            && function.trait_contract.is_none()
            && !project.is_std_module(project.functions[*id].module);
    }
    eligible
}

fn verify_with_requirements(
    function: &Function,
    signatures: &[Signature],
    settings: Settings,
    trusted: &[bool],
    heap: verify::HeapPolicy,
    can_infer: bool,
    track_statics: bool,
) -> FunctionProof {
    let verify = |body: &Function| {
        if body.trait_contract.is_none() && body.signature.declared_ensures.is_some() {
            let interface = verify::verify_against_interfaces(
                body,
                signatures,
                settings.assume_allocation_success,
                trusted,
                heap,
                track_statics,
            );
            if !interface.diagnostics.is_empty() {
                return interface;
            }
        }
        verify::verify_in_project(
            body,
            signatures,
            settings.assume_allocation_success,
            trusted,
            heap,
            track_statics,
        )
    };
    let mut report = verify(function);
    let mut requirements = Vec::new();
    if !can_infer || report.diagnostics.is_empty() {
        return FunctionProof {
            report,
            requirements,
        };
    }
    let mut body = function.clone();
    loop {
        let Some(gaps) = lift_report(function, &report) else {
            return FunctionProof {
                report,
                requirements: Vec::new(),
            };
        };
        let previous = requirements.len();
        for gap in gaps {
            if !requirements.iter().any(|known: &LiftedRequirement| {
                inference::same_requirement(&gap.condition, &known.condition)
            }) {
                requirements.push(gap);
            }
        }
        if requirements.len() == previous {
            return FunctionProof {
                report,
                requirements: Vec::new(),
            };
        }
        if requirements.len() > MAX_INFERRED_REQUIREMENTS {
            let mut limit = Diagnostic::error(
                "HUE-M017",
                "automatic requirement inference reached its limit",
                function.signature.span,
            );
            limit.status = Some("UNPROVEN".into());
            limit.help.push("Group the required bounds and presence conditions into an explicit requires directive, or handle the invalid inputs inside the callee.".into());
            report.diagnostics.push(limit);
            return FunctionProof {
                report,
                requirements: Vec::new(),
            };
        }
        body.signature.clone_from(&function.signature);
        publish_requirements(&mut body.signature, &requirements);
        report = verify(&body);
        if report.diagnostics.is_empty() {
            return FunctionProof {
                report,
                requirements,
            };
        }
    }
}

fn lift_report(function: &Function, report: &verify::Report) -> Option<Vec<LiftedRequirement>> {
    if report.inference_blocked {
        return None;
    }
    if let [failure] = report.diagnostics.as_slice()
        && failure.code == "HUE-M007"
        && failure.status.as_deref() == Some("UNPROVEN")
        && let Some(update) = inference::scalar_update(function)
        && failure.span == update.origin
    {
        let (condition, description) = inference::update_requirement(function, update);
        return Some(vec![LiftedRequirement {
            condition,
            description,
            origins: vec![update.origin],
        }]);
    }
    if !report.diagnostics.iter().all(|diagnostic| {
        matches!(
            diagnostic.code.as_str(),
            "HUE-M001" | "HUE-M006" | "HUE-M009"
        ) && diagnostic.status.as_deref() == Some("UNPROVEN")
            && report
                .requirement_gaps
                .iter()
                .any(|gap| gap.condition.span == diagnostic.span)
    }) {
        return None;
    }
    report
        .requirement_gaps
        .iter()
        .map(|gap| {
            let (condition, description) = inference::lift_requirement(function, gap)?;
            Some(LiftedRequirement {
                condition,
                origins: gap.origins.clone(),
                description,
            })
        })
        .collect()
}

fn publish_requirements(signature: &mut Signature, requirements: &[LiftedRequirement]) {
    if !requirements.is_empty() {
        signature.inferred_requirement = true;
        signature.requires.extend(
            requirements
                .iter()
                .map(|requirement| requirement.condition.clone()),
        );
        signature.inferred_origins.extend(
            requirements
                .iter()
                .map(|requirement| requirement.origins.clone()),
        );
    }
}

fn same_call_contract(cached: &Signature, current: &Signature) -> bool {
    // A body's end offset can change independently of its call contract.
    cached.name == current.name
        && cached.generated_thread_copy == current.generated_thread_copy
        && cached.provider_allocation == current.provider_allocation
        && cached.trait_handle_contract == current.trait_handle_contract
        && cached.trait_memory_contract == current.trait_memory_contract
        && cached.unavailable_effect_closers == current.unavailable_effect_closers
        && cached.body_allocation == current.body_allocation
        && cached.type_params == current.type_params
        && cached.foreign == current.foreign
        && cached.ffi == current.ffi
        && cached.allocation == current.allocation
        && cached.declaration == current.declaration
        && cached.params == current.params
        && cached.ret == current.ret
        && cached.inferred_requirement == current.inferred_requirement
        && cached.inferred_origins == current.inferred_origins
        && cached.permission_frame == current.permission_frame
        && cached.call_memory == current.call_memory
        && cached.dispatch_ready == current.dispatch_ready
        && cached.static_effects == current.static_effects
        && cached.mutable_statics == current.mutable_statics
        && cached.declared_ensures == current.declared_ensures
        && cached.requires == current.requires
        && cached.ensures == current.ensures
}

#[derive(Debug, PartialEq, Eq)]
struct HeapConfiguration {
    source_os: crate::target::SourceOs,
    target: TargetKind,
    firmware: Option<FirmwareTarget>,
    ape: bool,
    c_abi: crate::ffi::CAbi,
    links: Vec<(String, crate::ffi::LinkKind)>,
    allocator: Option<AllocatorSelection>,
    allocator_mode: Option<crate::ir::AllocatorMode>,
    scoped_refusal: bool,
}

impl HeapConfiguration {
    fn policy(&self) -> verify::HeapPolicy {
        match (self.allocator_mode, &self.allocator, self.target) {
            (Some(crate::ir::AllocatorMode::SlotProvider(_)), _, _) => {
                verify::HeapPolicy::SlotProvider
            }
            (Some(crate::ir::AllocatorMode::Refuse), _, TargetKind::Freestanding) => {
                verify::HeapPolicy::Refuse
            }
            (Some(mode), _, TargetKind::Hosted)
                if self.scoped_refusal || mode == crate::ir::AllocatorMode::Refuse =>
            {
                verify::HeapPolicy::HostedOrRefuse
            }
            (Some(_), _, _) => verify::HeapPolicy::Hosted,
            (_, Some(selection), _) => verify::HeapPolicy::Custom(selection.span),
            (_, None, TargetKind::Freestanding) => verify::HeapPolicy::Missing,
            (_, None, TargetKind::Hosted) => verify::HeapPolicy::Hosted,
        }
    }
}
