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

    pub fn report(&self, layout: &LibraryLayout, id: usize) -> Option<Arc<Report>> {
        let position = layout.functions.binary_search(&id).ok()?;
        let report = self.reports[position].as_ref()?;
        if self.functions == layout.functions
            && self
                .files
                .iter()
                .map(|file| file.id)
                .eq(layout.files.iter().copied())
        {
            return Some(Arc::clone(report));
        }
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
}
