use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    call_graph,
    diag::{Diagnostic, Sources},
    inference::{self, InferredContract},
    ir::{Function, Signature},
    resolve::{self, AllocatorSelection, ParseCache, Project, TargetKind},
    sema,
    summaries::{FunctionSummary, Summaries, VerificationStatus},
    verify,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub assume_allocation_success: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Timings {
    pub load: Duration,
    pub std_discovery: Duration,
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

#[derive(Debug)]
pub struct Check {
    pub sources: Sources,
    pub project: Project,
    pub functions: Vec<Arc<Function>>,
    pub reports: Vec<Arc<verify::Report>>,
    pub summaries: Vec<FunctionSummary>,
    pub inferred_contracts: Vec<Option<String>>,
    pub verification_layers: Vec<Vec<Vec<usize>>>,
    pub diagnostics: Vec<Diagnostic>,
    pub timings: Timings,
    pub cache: CacheStats,
    pub type_cache: CacheStats,
    pub std_cache: CacheStats,
    pub std_portable_hits: usize,
}

#[derive(Default)]
pub struct Session {
    path: PathBuf,
    cache: HashMap<usize, Cached>,
    parsed: ParseCache,
    typed: sema::TypeCache,
}

struct Cached {
    function: Arc<Function>,
    settings: Settings,
    contracts: Vec<(usize, Signature)>,
    callees: Vec<(usize, Option<FunctionSummary>)>,
    report: Arc<verify::Report>,
    heap: Arc<HeapConfiguration>,
    inferred: Option<InferredContract>,
}

impl Session {
    pub fn check(&mut self, path: &Path, settings: Settings) -> Check {
        if path != self.path {
            self.cache.clear();
            self.parsed = ParseCache::default();
            self.typed = sema::TypeCache::default();
            self.path = path.to_path_buf();
        }
        let mut sources = Sources::default();
        let (project, mut diagnostics) = resolve::load_cached(path, &mut sources, &mut self.parsed);
        let mut timings = Timings {
            load: project.load_time,
            std_discovery: project.std_discovery_time,
            lex: project.lex_time,
            parse: project.parse_time,
            resolve: project.resolution_time,
            ..Timings::default()
        };
        let mut functions = Vec::new();
        let mut verification = ProjectVerification::default();

        let mut type_cache = CacheStats::default();
        if diagnostics.is_empty() {
            let start = Instant::now();
            let (signatures, lowered, errors, hits) = sema::lower_cached(&project, &mut self.typed);
            type_cache = CacheStats {
                hits,
                misses: lowered.len() - hits,
            };
            functions = lowered;
            diagnostics.extend(errors);
            timings.types = start.elapsed();
            if diagnostics.is_empty() {
                let start = Instant::now();
                verification = self.verify(&functions, signatures, settings, &project);

                timings.cache = verification.cache_time;
                timings.verify = start.elapsed().saturating_sub(timings.cache);
                let diagnostics_start = Instant::now();
                for report in &verification.reports {
                    diagnostics.extend(report.diagnostics.iter().cloned());
                }
                timings.diagnostics += diagnostics_start.elapsed();
            }
        }
        let diagnostics_start = Instant::now();
        diagnostics.sort_by(|a, b| {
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
        Check {
            sources,
            project,
            functions,
            reports: verification.reports,
            summaries: verification.summaries,
            inferred_contracts: verification.inferred_contracts,
            verification_layers: verification.layers,
            diagnostics,
            timings,
            cache: verification.cache,
            type_cache,
            std_cache: verification.std_cache,
            std_portable_hits: 0,
        }
    }

    fn verify(
        &mut self,
        functions: &[Arc<Function>],
        mut signatures: Vec<Signature>,
        settings: Settings,
        project: &Project,
    ) -> ProjectVerification {
        let setup = Instant::now();
        let heap = Arc::new(HeapConfiguration {
            target: project.target,
            allocator: project.allocator.clone(),
        });
        let policy = heap.policy();
        self.cache.retain(|id, _| *id < functions.len());
        let layers = call_graph::schedule(functions);
        let mut reports = vec![None; functions.len()];
        let mut trusted_callees = vec![false; functions.len()];
        let mut inferred_contracts = vec![None; functions.len()];
        let mut summaries = Summaries::new(functions.len());
        let mut cache = CacheStats::default();
        let max_threads = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(8);

        let mut cache_time = setup.elapsed();
        let mut std_cache = CacheStats::default();
        for layer in &layers {
            let lookup_start = Instant::now();
            let mut misses = Vec::new();
            for &id in layer.iter().flatten() {
                let function = &functions[id];
                let hit = self.cache.get(&id).filter(|entry| {
                    entry.settings == settings
                        && entry.heap == heap
                        && entry.function == *function
                        && entry.contracts.len() == function.callees.len()
                        && entry.contracts.iter().zip(&function.callees).all(
                            |((old_id, contract), &new_id)| {
                                *old_id == new_id
                                    && same_call_contract(contract, &signatures[new_id])
                            },
                        )
                        && entry
                            .callees
                            .iter()
                            .all(|&(callee, prior)| prior == summaries.completed[callee])
                });
                let in_std = project.is_std_module(project.functions[id].module);
                if let Some(entry) = hit {
                    cache.hits += 1;
                    std_cache.hits += usize::from(in_std);
                    reports[id] = Some(Arc::clone(&entry.report));
                } else {
                    cache.misses += 1;
                    std_cache.misses += usize::from(in_std);
                    misses.push(id);
                }
            }

            cache_time += lookup_start.elapsed();
            let checked = verify_layer(&misses, max_threads, |id| {
                verify::verify_in_project(
                    &functions[id],
                    &signatures,
                    settings.assume_allocation_success,
                    &trusted_callees,
                    policy,
                )
            });
            let commit_start = Instant::now();
            for (id, report) in misses.into_iter().zip(checked) {
                let function = &functions[id];
                let report = Arc::new(report);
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
                        inferred: inference::infer(function),
                    },
                );
                reports[id] = Some(report);
            }

            for group in layer {
                summaries.complete_group(group, functions, &mut reports);
                for &id in group {
                    trusted_callees[id] =
                        summaries.completed[id].expect("completed summary").status
                            == VerificationStatus::Verified;
                    if trusted_callees[id]
                        && let Some(inferred) = self.cache[&id].inferred.as_ref()
                    {
                        signatures[id].ensures.push(inferred.expression.clone());
                        inferred_contracts[id] = Some(inferred.description.clone());
                    }
                }
            }
            cache_time += commit_start.elapsed();
        }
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
        }
    }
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
}

fn verify_layer(
    misses: &[usize],
    max_threads: usize,
    verify: impl Sync + Fn(usize) -> verify::Report,
) -> Vec<verify::Report> {
    let threads = max_threads.min(misses.len().div_ceil(64));
    let check_chunk = |chunk: &[usize]| -> Vec<_> { chunk.iter().copied().map(&verify).collect() };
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

fn same_call_contract(cached: &Signature, current: &Signature) -> bool {
    // A body's end offset can change independently of its call contract.
    cached.name == current.name
        && cached.unsafe_fn == current.unsafe_fn
        && cached.params == current.params
        && cached.ret == current.ret
        && cached.requires == current.requires
        && cached.ensures == current.ensures
}

#[derive(Debug, PartialEq, Eq)]
struct HeapConfiguration {
    target: TargetKind,
    allocator: Option<AllocatorSelection>,
}

impl HeapConfiguration {
    fn policy(&self) -> verify::HeapPolicy {
        match (&self.allocator, self.target) {
            (Some(selection), _) => verify::HeapPolicy::Custom(selection.span),
            (None, TargetKind::Freestanding) => verify::HeapPolicy::Missing,
            (None, TargetKind::Hosted) => verify::HeapPolicy::Hosted,
        }
    }
}
