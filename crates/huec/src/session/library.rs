use std::{path::PathBuf, sync::Arc};

use crate::{
    diag::{Sources, Span},
    ir::Function,
    resolve::Project,
    verify::Report,
};

use super::{HeapConfiguration, Settings};

pub(super) struct LibraryLayout {
    pub(super) files: Vec<usize>,
    pub functions: Vec<usize>,
}

pub(super) struct LibrarySnapshot {
    files: Vec<SourceKey>,
    functions: Vec<usize>,
    settings: Settings,
    heap: Arc<HeapConfiguration>,
    reports: Vec<Option<Arc<Report>>>,
    // Only one alternate identifier layout is retained. Ordinary checks use the
    // original snapshot directly and allocate no relocated report storage.
    relocated: Option<RelocatedReports>,
}

const MAX_RELOCATED_REPORTS: usize = 8192;
struct RelocatedReports {
    files: Vec<usize>,
    functions: Vec<usize>,
    reports: Vec<Option<Arc<Report>>>,
}

pub(super) struct LibraryReuse<'a> {
    snapshot: &'a mut LibrarySnapshot,
    layout: &'a LibraryLayout,
    direct: bool,
}

impl LibraryReuse<'_> {
    pub fn report(&mut self, id: usize) -> Option<Arc<Report>> {
        let position = self.layout.functions.binary_search(&id).ok()?;
        if self.direct {
            return self.snapshot.reports[position].clone();
        }
        if let Some(report) = self
            .snapshot
            .relocated
            .as_ref()
            .and_then(|r| r.reports[position].as_ref())
        {
            return Some(Arc::clone(report));
        }
        let report = self.snapshot.rebase_report(self.layout, position)?;
        if let Some(relocated) = self.snapshot.relocated.as_mut() {
            relocated.reports[position] = Some(Arc::clone(&report));
        }
        Some(report)
    }
}

struct SourceKey {
    id: usize,
    path: PathBuf,
    text: Arc<String>,
}

impl LibraryLayout {
    pub fn discover(project: &Project, functions: &[Arc<Function>]) -> Option<Self> {
        project.std_root?;
        let mut files: Vec<_> = project
            .modules
            .iter()
            .enumerate()
            .filter(|(module, _)| {
                project.is_std_module(*module) && project.module_source(*module).is_some()
            })
            .map(|(_, module)| module.file)
            .collect();
        files.sort_unstable();
        files.dedup();
        let ids: Vec<_> = project
            .functions
            .iter()
            .enumerate()
            .filter(|(_, entry)| project.is_std_module(entry.module))
            .map(|(id, _)| id)
            .collect();
        // The portable key describes only this package. Any dependency edge
        // into another package disables reuse until it has its own key.
        if ids.iter().any(|&id| {
            project.functions[id].bound_instance.is_some()
                || functions[id]
                    .callees
                    .iter()
                    .any(|callee| ids.binary_search(callee).is_err())
        }) {
            return None;
        }
        // Generated source can contain spans absent from the library key.
        if project
            .expansions
            .iter()
            .any(|site| files.binary_search(&site.invocation.file).is_ok())
        {
            return None;
        }
        Some(Self {
            files,
            functions: ids,
        })
    }
}

impl LibrarySnapshot {
    pub fn report_count(&self) -> usize {
        self.reports.iter().flatten().count()
    }
    pub fn relocated_report_count(&self) -> usize {
        self.relocated
            .as_ref()
            .map_or(0, |layout| layout.reports.iter().flatten().count())
    }

    pub fn matches(
        &self,
        layout: &LibraryLayout,
        sources: &Sources,
        settings: Settings,
        heap: &HeapConfiguration,
    ) -> bool {
        self.settings == settings
            && self.heap.as_ref() == heap
            && self.functions.len() == layout.functions.len()
            && self.files.len() == layout.files.len()
            && self.files.iter().zip(&layout.files).all(|(old, &id)| {
                let source = &sources.files[id];
                old.path == source.path
                    && (Arc::ptr_eq(&old.text, &source.text) || old.text == source.text)
            })
    }

    pub fn prepare_reuse<'a>(
        &'a mut self,
        layout: &'a LibraryLayout,
        sources: &Sources,
        settings: Settings,
        heap: &HeapConfiguration,
    ) -> Option<LibraryReuse<'a>> {
        if !self.matches(layout, sources, settings, heap) {
            return None;
        }
        let direct = self.functions == layout.functions
            && self
                .files
                .iter()
                .map(|file| file.id)
                .eq(layout.files.iter().copied());
        if !direct {
            if layout.functions.len() > MAX_RELOCATED_REPORTS {
                self.relocated = None;
            } else if !self
                .relocated
                .as_ref()
                .is_some_and(|r| r.files == layout.files && r.functions == layout.functions)
            {
                self.relocated = Some(RelocatedReports {
                    files: layout.files.clone(),
                    functions: layout.functions.clone(),
                    reports: vec![None; self.reports.len()],
                });
            }
        }
        Some(LibraryReuse {
            snapshot: self,
            layout,
            direct,
        })
    }

    fn rebase_report(&self, layout: &LibraryLayout, position: usize) -> Option<Arc<Report>> {
        let report = self.reports[position].as_ref()?;
        let span = |source: &mut Span| {
            let index = self
                .files
                .binary_search_by_key(&source.file, |file| file.id)
                .ok()?;
            source.file = layout.files[index];
            Some(())
        };
        let mut report = report.as_ref().clone();
        if let Some(origin) = &mut report.allocation_origin {
            span(origin)?;
        }
        for assumption in &mut report.allocation_assumptions {
            span(assumption)?;
        }
        for fact in &mut report.arithmetic_ranges { span(&mut fact.span)?; }
        report.arithmetic_ranges.sort_by_key(|fact| fact.key());
        for proof in &mut report.proven_sites {
            span(&mut proof.span)?;
        }
        for proof in &mut report.proven_branches {
            span(&mut proof.span)?;
        }
        for call in &mut report.reached_calls {
            span(&mut call.span)?;
            let index = self.functions.binary_search(&call.callee).ok()?;
            call.callee = layout.functions[index];
        }
        Some(Arc::new(report))
    }

    pub fn capture(
        layout: &LibraryLayout,
        sources: &Sources,
        settings: Settings,
        heap: Arc<HeapConfiguration>,
        reports: impl Iterator<Item = Option<Arc<Report>>>,
    ) -> Option<Self> {
        let reports: Vec<_> = reports.collect();
        if reports.iter().all(Option::is_none)
            || reports.iter().flatten().any(|report| {
                !report.diagnostics.is_empty()
                    || report
                        .allocation_assumptions
                        .iter()
                        .any(|at| layout.files.binary_search(&at.file).is_err())
                    || report
                        .proven_sites
                        .iter()
                        .any(|proof| layout.files.binary_search(&proof.span.file).is_err())
                    || report.arithmetic_ranges.iter().any(|fact| layout.files.binary_search(&fact.span.file).is_err())
                    || report
                        .proven_branches
                        .iter()
                        .any(|proof| layout.files.binary_search(&proof.span.file).is_err())
                    || report.reached_calls.iter().any(|call| {
                        layout.files.binary_search(&call.span.file).is_err()
                            || layout.functions.binary_search(&call.callee).is_err()
                    })
            })
        {
            return None;
        }
        let files = layout
            .files
            .iter()
            .map(|&id| {
                let source = &sources.files[id];
                SourceKey {
                    id,
                    path: source.path.clone(),
                    text: source.text.clone(),
                }
            })
            .collect();
        Some(Self {
            files,
            functions: layout.functions.clone(),
            settings,
            heap,
            reports,
            relocated: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixed_width_library_edit_invalidates_verified_snapshot() {
        let layout = LibraryLayout {
            files: vec![0],
            functions: vec![0],
        };
        let mut before = Sources::default();
        before.add(
            PathBuf::from("std/lib.hue"),
            "fn choose() -> i32 { 1 }".into(),
        );
        let heap = Arc::new(HeapConfiguration {
            target: crate::resolve::TargetKind::Hosted,
            firmware: None,
            ape: false,
            source_os: Default::default(),
            c_abi: crate::ffi::CAbi::default(),
            links: Vec::new(),
            allocator: None,
            allocator_mode: Some(crate::ir::AllocatorMode::Heap),
            scoped_refusal: false,
        });
        let snapshot = LibrarySnapshot::capture(
            &layout,
            &before,
            Settings::default(),
            Arc::clone(&heap),
            std::iter::once(Some(Arc::new(Report::default()))),
        )
        .unwrap();
        assert!(snapshot.matches(&layout, &before, Settings::default(), &heap));
        let mut after = Sources::default();
        after.add(
            PathBuf::from("std/lib.hue"),
            "fn choose() -> i32 { 2 }".into(),
        );
        assert!(!snapshot.matches(&layout, &after, Settings::default(), &heap));
    }
    #[test]
    fn portable_relocation_reuses_only_exact_alternate_layout() {
        use crate::verify::{Proven, ReachedCall};
        let layout = LibraryLayout {
            files: vec![0],
            functions: vec![0, 1],
        };
        let mut original = Sources::default();
        original.add(PathBuf::from("std/lib.hue"), "same source".into());
        let heap = Arc::new(HeapConfiguration {
            target: crate::resolve::TargetKind::Hosted,
            firmware: None,
            ape: false,
            source_os: Default::default(),
            c_abi: crate::ffi::CAbi::default(),
            links: Vec::new(),
            allocator: None,
            allocator_mode: Some(crate::ir::AllocatorMode::Heap),
            scoped_refusal: false,
        });
        let report = Arc::new(Report {
            proven_sites: vec![Proven {
                code: "test",
                span: Span {
                    file: 0,
                    start: 0,
                    end: 3,
                },
            }],
            reached_calls: vec![ReachedCall {
                callee: 1,
                span: Span {
                    file: 0,
                    start: 4,
                    end: 6,
                },
            }],
            ..Default::default()
        });
        let settings = Settings::default();
        let mut snapshot = LibrarySnapshot::capture(
            &layout,
            &original,
            settings,
            Arc::clone(&heap),
            [Some(Arc::clone(&report)), Some(Arc::new(Report::default()))].into_iter(),
        )
        .unwrap();
        assert!(Arc::ptr_eq(
            &snapshot
                .prepare_reuse(&layout, &original, settings, &heap)
                .unwrap()
                .report(0)
                .unwrap(),
            &report
        ));
        assert!(snapshot.relocated.is_none());
        let mut moved = Sources::default();
        moved.add(PathBuf::from("app.hue"), "app".into());
        moved.add(PathBuf::from("std/lib.hue"), "same source".into());
        let alternate = LibraryLayout {
            files: vec![1],
            functions: vec![2, 3],
        };
        let first = snapshot
            .prepare_reuse(&alternate, &moved, settings, &heap)
            .unwrap()
            .report(2)
            .unwrap();
        assert_eq!(first.proven_sites[0].span.file, 1);
        assert_eq!(first.reached_calls[0].span.file, 1);
        assert_eq!(first.reached_calls[0].callee, 3);
        assert!(Arc::ptr_eq(
            &snapshot
                .prepare_reuse(&layout, &original, settings, &heap)
                .unwrap()
                .report(0)
                .unwrap(),
            &report
        ));
        let repeated = snapshot
            .prepare_reuse(&alternate, &moved, settings, &heap)
            .unwrap()
            .report(2)
            .unwrap();
        assert!(Arc::ptr_eq(&first, &repeated));
        let another = LibraryLayout {
            files: vec![1],
            functions: vec![4, 5],
        };
        let third = snapshot
            .prepare_reuse(&another, &moved, settings, &heap)
            .unwrap()
            .report(4)
            .unwrap();
        assert_eq!(third.reached_calls[0].callee, 5);
        assert!(!Arc::ptr_eq(&first, &third));
        let mut changed = Sources::default();
        changed.add(PathBuf::from("app.hue"), "app".into());
        changed.add(PathBuf::from("std/lib.hue"), "same sourcx".into());
        assert!(
            snapshot
                .prepare_reuse(&alternate, &changed, settings, &heap)
                .is_none()
        );
    }

    #[test]
    fn oversized_library_retains_no_alternate_report_cache() {
        let mut sources = Sources::default();
        sources.add(PathBuf::from("std/lib.hue"), "same source".into());
        let heap = Arc::new(HeapConfiguration {
            target: crate::resolve::TargetKind::Hosted,
            firmware: None,
            ape: false,
            source_os: Default::default(),
            c_abi: crate::ffi::CAbi::default(),
            links: Vec::new(),
            allocator: None,
            allocator_mode: Some(crate::ir::AllocatorMode::Heap),
            scoped_refusal: false,
        });
        let settings = Settings::default();
        let count = MAX_RELOCATED_REPORTS + 1;
        let layout = LibraryLayout {
            files: vec![0],
            functions: (0..count).collect(),
        };
        let report = Arc::new(Report::default());
        let mut snapshot = LibrarySnapshot::capture(
            &layout,
            &sources,
            settings,
            Arc::clone(&heap),
            (0..count).map(|_| Some(Arc::clone(&report))),
        )
        .unwrap();
        let shifted = LibraryLayout {
            files: vec![0],
            functions: (1..=count).collect(),
        };
        assert!(
            snapshot
                .prepare_reuse(&shifted, &sources, settings, &heap)
                .unwrap()
                .report(count)
                .is_some()
        );
        assert!(snapshot.relocated.is_none());
    }
}
