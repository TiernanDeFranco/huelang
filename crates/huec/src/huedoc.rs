use std::{
    collections::BTreeMap,
    fmt::Write,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use serde_json::Value;

use crate::{
    Check, Session, Settings, VerificationStatus,
    diag::{Sources, Span},
    resolve::DependencyKind,
    syntax::{self, AllocationEffect, Function},
};

#[derive(Serialize)]
pub struct Documentation {
    pub items: Vec<ApiItem>,
    pub examples: Vec<Example>,
}

#[derive(Serialize)]
pub struct ApiItem {
    pub kind: &'static str,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_symbol: Option<String>,
    pub signature: Option<String>,
    pub docs: String,
    pub location: Value,
    pub allocation: Option<AllocationEffect>,
    pub requires: Vec<String>,
    pub ensures: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub foreign_effects: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<String>,
    pub inferred_requires: Option<String>,
    pub inferred_ensures: Option<String>,
    pub verified: Option<VerificationStatus>,
    pub assumes_allocation_success: bool,
    pub assumes_foreign_contracts: bool,
    pub assumes_local_trust: bool,
}

#[derive(Serialize)]
pub struct Example {
    pub item: String,
    pub location: Value,
    pub code: String,
    pub assumes_allocation_success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_failure: Option<ExpectedFailure>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExpectedFailure {
    pub code: String,
    pub status: String,
    pub line: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub analysis_limit: Option<String>,
}

impl ExpectedFailure {
    fn parse(fence: &str) -> Result<Self, &'static str> {
        let parts: Vec<_> = fence.split(',').collect();
        match parts.as_slice() {
            ["hue", "fail", code, status, line, limits @ ..]
                if code.starts_with("HUE-")
                    && code[4..].len() == 4
                    && code.as_bytes()[4].is_ascii_uppercase()
                    && code.as_bytes()[5..].iter().all(u8::is_ascii_digit)
                    && matches!(*status, "VIOLATION" | "UNPROVEN")
                    && matches!(limits, [] | ["UNSUPPORTED_ANALYSIS" | "PROOF_BUDGET"]) =>
            {
                let line = line
                    .parse::<u64>()
                    .ok()
                    .filter(|line| *line > 0)
                    .ok_or("expected a positive example line number")?;
                Ok(Self {
                    code: (*code).into(),
                    status: (*status).into(),
                    line,
                    analysis_limit: limits.first().map(|limit| (*limit).into()),
                })
            }
            _ => {
                Err("expected hue,fail,<error code>,<VIOLATION|UNPROVEN>,<line>[,<analysis limit>]")
            }
        }
    }

    fn matches(&self, diagnostics: &[Value]) -> bool {
        let [actual] = diagnostics else { return false };
        actual["code"] == self.code
            && actual["status"] == self.status
            && actual["location"]["path"] == "<doc example>"
            && actual["location"]["line"] == self.line
            && actual["analysis_limit"].as_str() == self.analysis_limit.as_deref()
    }
}

#[derive(Serialize)]
pub struct ExampleCheck {
    pub item: String,
    pub location: Value,
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_failure: Option<ExpectedFailure>,
    pub diagnostics: Vec<Value>,
}

struct Builder<'a> {
    sources: &'a Sources,
    lines: Vec<Vec<Span>>,
    output: Documentation,
}

pub fn collect(check: &Check) -> Result<Documentation, String> {
    collect_api(check, false)
}

/// Native exports are visible to C even when private in the Hue module.
pub fn collect_native_library(check: &Check) -> Result<Documentation, String> {
    collect_api(check, true)
}

fn collect_api(check: &Check, native_library: bool) -> Result<Documentation, String> {
    let sources = &check.sources;
    let lines = sources
        .files
        .iter()
        .enumerate()
        .map(|(id, file)| {
            let mut lines = Vec::new();
            syntax::lex_with_line_comments(id, &file.text, |span| {
                let comment = slice(sources, span);
                if (comment.starts_with("///") && !comment.starts_with("////")
                    || comment.starts_with("//!"))
                    && file.text[..span.start]
                        .rsplit('\n')
                        .next()
                        .unwrap()
                        .trim()
                        .is_empty()
                {
                    lines.push(span);
                }
            });
            lines
        })
        .collect();
    let mut builder = Builder {
        sources,
        lines,
        output: Documentation {
            items: Vec::new(),
            examples: Vec::new(),
        },
    };
    let project = &check.project;
    // Projecting a C return type can load std::ffi and its dependencies.
    // They are not part of the library's API or its documentation tests.
    let include_module = |module| !native_library || project.is_entry_package(module);
    for (id, module) in project.modules.iter().enumerate() {
        if !include_module(id) || project.module_source(id).is_none() {
            continue;
        }
        let declaration = project
            .dependencies
            .iter()
            .find(|edge| edge.kind == DependencyKind::Containment && edge.to == id)
            .map(|edge| edge.span);
        let mut docs = declaration.map_or_else(Vec::new, |at| builder.preceding(at));
        let external = module.parent.is_none_or(|parent| {
            project.module_source(parent).is_none() || project.modules[parent].file != module.file
        });
        if external {
            docs.extend(builder.module_docs(module.file));
        }
        let at = declaration.unwrap_or_else(|| Span::new(module.file, 0, 0));
        builder.add(
            ApiItem::new("module", project.qualified_module(id), sources.location(at)),
            docs,
        )?;
    }
    for (id, entry) in project.functions.iter().enumerate() {
        if !include_module(entry.module) {
            continue;
        }
        let native = check
            .functions
            .get(id)
            .and_then(|function| function.signature.ffi.as_ref())
            .filter(|ffi| native_library && ffi.export);
        if (!entry.visibility.is_exported() && native.is_none())
            || entry.function.kind != crate::syntax::FunctionKind::Runtime
            || entry.trait_contract.is_some()
        {
            continue;
        }
        // The synthetic CRepr adapter keeps the source header and symbol but
        // has a compiler-only function name.
        let display_name = match native {
            Some(ffi) if entry.function.name.starts_with('<') => &ffi.symbol,
            _ => &entry.function.name,
        };
        let name = format!("{}::{display_name}", project.qualified_module(entry.module));
        let kind = if native.is_some() {
            "native export"
        } else if entry.function.foreign.is_some() {
            "foreign function"
        } else {
            "function"
        };
        let mut item = ApiItem::function(kind, name, sources, entry.span, &entry.function);
        item.native_symbol = native.map(|ffi| ffi.symbol.clone());
        if let Some(summary) = check.summaries.get(id) {
            item.verified = Some(summary.status);
            item.assumes_allocation_success = summary.assumes_allocation_success;
            item.assumes_foreign_contracts = summary.assumes_foreign_contracts;
            item.assumes_local_trust = summary.assumes_local_trust;
        }
        item.inferred_requires = check.inferred_requirements.get(id).cloned().flatten();
        item.inferred_ensures = check.inferred_contracts.get(id).cloned().flatten();
        builder.add(item, builder.preceding(entry.span))?;
    }
    for entry in &project.proofs {
        if include_module(entry.module) && entry.visibility.is_exported() {
            let name = format!(
                "{}::{}",
                project.qualified_module(entry.module),
                entry.function.name
            );
            let mut item = ApiItem::proof(name, sources, entry.span, &entry.function);
            item.verified = entry
                .lemma
                .and_then(|id| check.summaries.get(id))
                .map(|summary| summary.status);
            builder.add(item, builder.preceding(entry.span))?;
        }
    }
    for (index, entry) in project
        .records
        .iter()
        .chain(&project.standard_records)
        .enumerate()
    {
        if !include_module(entry.module)
            || !entry.visibility.is_exported()
            || project.variant_records.contains_key(&index)
        {
            continue;
        }
        let name = format!(
            "{}::{}",
            project.qualified_module(entry.module),
            entry.declaration.name
        );
        if let Some(variants) = project.enums.get(&index) {
            let mut item = ApiItem::new("enum", name, sources.location(entry.span));
            let variants = variants
                .iter()
                .filter(|variant| {
                    variant
                        .visibility
                        .unwrap_or(crate::syntax::Visibility::Export)
                        .is_exported()
                })
                .map(|variant| {
                    use crate::syntax::VariantForm;
                    let name = &variant.name;
                    let fields = variant
                        .fields
                        .iter()
                        .map(|field| {
                            if !field.visibility.is_exported() {
                                return "_".into();
                            }
                            let ty = slice(sources, field.ty.span);
                            if variant.form == VariantForm::Named {
                                format!("{}: {ty}", field.name)
                            } else {
                                ty.into()
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    match variant.form {
                        VariantForm::Unit => name.clone(),
                        VariantForm::Tuple => format!("{name}({fields})"),
                        VariantForm::Named => format!("{name} {{ {fields} }}"),
                    }
                })
                .collect::<Vec<_>>();
            let suffix = if entry.declaration.generics.is_empty() {
                String::new()
            } else {
                format!("<{}>", entry.declaration.generics.join(", "))
            };
            item.signature = Some(format!(
                "enum {}{suffix} {{ {} }}",
                entry.declaration.name,
                variants.join(", ")
            ));
            builder.add(item, builder.preceding(entry.span))?;
            continue;
        }
        let mut item = ApiItem::new("struct", name.clone(), sources.location(entry.span));
        let mut parameters = entry.declaration.generics.join(", ");
        if let Some(capacity) = &entry.declaration.capacity_param {
            parameters.push_str("; ");
            parameters.push_str(capacity);
        }
        let suffix = if parameters.is_empty() {
            String::new()
        } else {
            format!("<{parameters}>")
        };
        item.signature = Some(format!("struct {}{suffix}", entry.declaration.name));
        builder.add(item, builder.preceding(entry.span))?;
        for field in entry
            .declaration
            .fields
            .iter()
            .filter(|field| field.visibility.is_exported())
        {
            let mut item = ApiItem::new(
                "field",
                format!("{name}::{}", field.name),
                sources.location(field.span),
            );
            item.signature = Some(slice(sources, field.span).into());
            builder.add(item, builder.preceding(field.span))?;
        }
    }
    for entry in &project.traits {
        if !include_module(entry.module) || !entry.visibility.is_exported() {
            continue;
        }
        let name = format!(
            "{}::{}",
            project.qualified_module(entry.module),
            entry.declaration.name
        );
        let mut item = ApiItem::new("trait", name.clone(), sources.location(entry.span));
        let generics = &entry.declaration.generics;
        let suffix = if generics.is_empty() {
            String::new()
        } else {
            format!("<{}>", generics.join(", "))
        };
        item.signature = Some(format!("trait {}{suffix}", entry.declaration.name));
        builder.add(item, builder.preceding(entry.span))?;
        for method in entry.declaration.methods.iter().filter(|method| {
            method
                .visibility
                .is_some_and(crate::syntax::Visibility::is_exported)
        }) {
            let function = &method.function;
            let method_name = format!("{name}::{}", function.name);
            let item = if function.kind == crate::syntax::FunctionKind::Runtime {
                ApiItem::function("method", method_name, sources, method.span, function)
            } else {
                ApiItem::proof(method_name, sources, method.span, function)
            };
            builder.add(item, builder.preceding(method.span))?;
        }
    }

    builder
        .output
        .items
        .sort_unstable_by(|a, b| a.name.cmp(&b.name));
    builder.output.examples.sort_by(|a, b| a.item.cmp(&b.item));
    Ok(builder.output)
}

impl ApiItem {
    fn proof(name: String, sources: &Sources, at: Span, function: &Function) -> Self {
        let kind = match function.kind {
            crate::syntax::FunctionKind::Predicate => "contract",
            crate::syntax::FunctionKind::Lemma => "verified contract",
            crate::syntax::FunctionKind::Spec => "specification function",
            crate::syntax::FunctionKind::Runtime => unreachable!("proof documentation kind"),
        };
        let mut item = Self::function(kind, name, sources, at, function);
        item.allocation = None;
        item.signature = Some(
            slice(
                sources,
                if function.kind == crate::syntax::FunctionKind::Lemma {
                    function.header
                } else {
                    at
                },
            )
            .into(),
        );
        item
    }

    fn new(kind: &'static str, name: String, location: Value) -> Self {
        Self {
            kind,
            name,
            native_symbol: None,
            location,
            signature: None,
            docs: String::new(),
            allocation: None,
            requires: Vec::new(),
            ensures: Vec::new(),
            foreign_effects: None,
            cost: None,
            inferred_requires: None,
            inferred_ensures: None,
            verified: None,
            assumes_allocation_success: false,
            assumes_foreign_contracts: false,
            assumes_local_trust: false,
        }
    }

    fn function(
        kind: &'static str,
        name: String,
        sources: &Sources,
        at: Span,
        function: &Function,
    ) -> Self {
        let mut item = Self::new(kind, name, sources.location(at));
        item.signature = Some(slice(sources, function.header).into());
        item.allocation = Some(function.allocation);
        item.requires = function
            .requires
            .iter()
            .map(|expr| slice(sources, expr.span).into())
            .collect();
        item.ensures = function
            .ensures
            .iter()
            .map(|expr| slice(sources, expr.span).into())
            .collect();
        item.foreign_effects = function.permissions.as_deref().map(|clause| {
            clause
                .entries
                .iter()
                .map(|entry| slice(sources, entry.span).into())
                .collect()
        });
        item.cost = function
            .cost
            .as_deref()
            .map(|clause| slice(sources, clause.condition.span).into());
        item
    }
}

impl Builder<'_> {
    fn preceding(&self, at: Span) -> Vec<Span> {
        let lines = &self.lines[at.file];
        let mut cursor = at.start;
        let mut docs = Vec::new();
        for &line in lines[..lines.partition_point(|line| line.end <= cursor)]
            .iter()
            .rev()
        {
            let gap = &self.sources.files[at.file].text[line.end..cursor];
            if !slice(self.sources, line).starts_with("///") || !adjacent(gap) {
                break;
            }
            docs.push(line);
            cursor = line.start;
        }
        docs.reverse();
        docs
    }

    fn module_docs(&self, file: usize) -> Vec<Span> {
        let source = &self.sources.files[file].text;
        let mut cursor = 0;
        let mut docs = Vec::new();
        for &span in &self.lines[file] {
            let gap = &source[cursor..span.start];
            if !slice(self.sources, span).starts_with("//!")
                || if docs.is_empty() {
                    !gap.trim().is_empty()
                } else {
                    !adjacent(gap)
                }
            {
                break;
            }
            docs.push(span);
            cursor = span.end;
        }
        docs
    }

    fn add(&mut self, mut item: ApiItem, lines: Vec<Span>) -> Result<(), String> {
        let mut fence: Option<(Span, Option<Example>)> = None;
        for span in lines {
            let comment = slice(self.sources, span).trim_end_matches('\r');
            let text = comment[3..].strip_prefix(' ').unwrap_or(&comment[3..]);
            if let Some((_, checked)) = &mut fence {
                if text.trim() == "```" {
                    if let Some(example) = checked.take() {
                        self.output.examples.push(example);
                    }
                    fence = None;
                } else if let Some(example) = checked {
                    writeln!(example.code, "{text}").unwrap();
                }
            } else if let Some(language) = text.trim().strip_prefix("```") {
                let assumes_allocation_success = language == "hue,check,assume-allocation-success";
                let expected_failure =
                    if language == "hue,fail" || language.starts_with("hue,fail,") {
                        Some(ExpectedFailure::parse(language).map_err(|error| {
                            let location = self.sources.location(span);
                            format!("{}:{}: {error}", location["path"], location["line"])
                        })?)
                    } else {
                        None
                    };
                let checked = (language == "hue,check"
                    || assumes_allocation_success
                    || expected_failure.is_some())
                .then(|| Example {
                    item: item.name.clone(),
                    location: self.sources.location(span),
                    code: String::new(),
                    assumes_allocation_success,
                    expected_failure,
                });
                fence = Some((span, checked));
            }
            writeln!(item.docs, "{text}").unwrap();
        }
        if let Some((span, Some(_))) = fence {
            let location = self.sources.location(span);
            return Err(format!(
                "{}:{}: unclosed checked Hue example for {}",
                location["path"], location["line"], item.name
            ));
        }
        self.output.items.push(item);
        Ok(())
    }
}

fn adjacent(gap: &str) -> bool {
    gap.trim().is_empty() && gap.bytes().filter(|&byte| byte == b'\n').count() == 1
}

fn slice(sources: &Sources, at: Span) -> &str {
    &sources.files[at.file].text[at.start..at.end]
}

impl Documentation {
    pub fn markdown(&self) -> String {
        let mut output = String::from("# Hue API\n");
        for item in &self.items {
            writeln!(output, "\n## `{}`\n", item.name).unwrap();
            if let Some(symbol) = &item.native_symbol {
                writeln!(output, "Native export `{symbol}`.\n").unwrap();
            }
            if let Some(signature) = &item.signature {
                writeln!(output, "```hue\n{signature}\n```\n").unwrap();
            }
            if !item.docs.is_empty() {
                writeln!(output, "{}", item.docs.trim_end()).unwrap();
            }
            if let Some(effect) = item.allocation {
                let label = match effect {
                    AllocationEffect::Free => "Allocation-free",
                    AllocationEffect::MayAllocate => "May allocate. Calls use postfix `@`",
                };
                writeln!(output, "\n{label}.").unwrap();
            }
            if item.assumes_local_trust {
                writeln!(output, "\nVerification uses a local trusted premise.").unwrap();
            }
            if item.assumes_foreign_contracts {
                writeln!(output, "\nVerification uses a trusted foreign contract.").unwrap();
            }
            if item.assumes_allocation_success {
                writeln!(
                    output,
                    "\nVerification uses the hosted allocation-success assumption."
                )
                .unwrap();
            }
            for (label, predicates) in [
                ("Requires", item.requires.as_slice()),
                ("Ensures", item.ensures.as_slice()),
                ("Inferred requires", item.inferred_requires.as_slice()),
                ("Inferred ensures", item.inferred_ensures.as_slice()),
            ] {
                for predicate in predicates {
                    writeln!(output, "- {label} `{predicate}`").unwrap();
                }
            }
            if let Some(permissions) = &item.foreign_effects {
                writeln!(
                    output,
                    "- Foreign effects `effects: [{}]`",
                    permissions.join(", ")
                )
                .unwrap();
            }
            if let Some(cost) = &item.cost {
                writeln!(output, "- Cost `cost: [{cost}]`").unwrap();
            }
        }
        output
    }

    /// Verify standalone source examples without running Hue code.
    pub fn verify_examples(&self, settings: Settings) -> Result<Vec<ExampleCheck>, String> {
        self.verify_examples_with_externs(settings, &BTreeMap::new())
    }

    /// Verify source examples with the external package roots available to the project.
    pub fn verify_examples_with_externs(
        &self,
        settings: Settings,
        externs: &BTreeMap<String, PathBuf>,
    ) -> Result<Vec<ExampleCheck>, String> {
        self.verify_examples_with_sources(settings, externs, None)
    }

    pub fn verify_examples_with_sources(
        &self,
        settings: Settings,
        externs: &BTreeMap<String, PathBuf>,
        packages: Option<&crate::resolve::PackageGraph>,
    ) -> Result<Vec<ExampleCheck>, String> {
        if self.examples.is_empty() {
            return Ok(Vec::new());
        }
        let work = ExampleDirectory::new()
            .map_err(|error| format!("cannot create doc example workspace: {error}"))?;
        let entry = work.0.join("main.hue");
        let mut session = Session::default();
        self.examples
            .iter()
            .map(|example| {
                fs::write(&entry, &example.code)
                    .map_err(|error| format!("cannot write doc example: {error}"))?;
                let settings = Settings {
                    assume_allocation_success: settings.assume_allocation_success
                        || example.assumes_allocation_success,
                    ..settings
                };
                let mut check = if let Some(packages) = packages {
                    let mut packages = packages.clone();
                    packages.root.entry = entry.clone();
                    packages.root.source_root = entry.parent().unwrap().to_owned();
                    session.check_package(&packages, settings)
                } else {
                    session.check_with_externs(&entry, settings, externs)
                };
                check.sources.files[0].path = PathBuf::from("<doc example>");
                let diagnostics: Vec<_> = check
                    .diagnostics
                    .iter()
                    .map(|error| error.json(&check.sources))
                    .collect();
                let status = if let Some(expected) = &example.expected_failure {
                    if expected.matches(&diagnostics) {
                        "EXPECTED_FAILURE"
                    } else {
                        "REJECTED"
                    }
                } else if !diagnostics.is_empty() {
                    "REJECTED"
                } else if check.has_unchecked_operations() {
                    "UNVERIFIED"
                } else if check.assumes_foreign_contracts()
                    || check.assumes_local_trust()
                    || check
                        .summaries
                        .iter()
                        .any(|summary| summary.assumes_allocation_success)
                {
                    "CONDITIONAL"
                } else {
                    "VERIFIED"
                };
                Ok(ExampleCheck {
                    item: example.item.clone(),
                    location: example.location.clone(),
                    status,
                    expected_failure: example.expected_failure.clone(),
                    diagnostics,
                })
            })
            .collect()
    }
}

struct ExampleDirectory(PathBuf);

impl ExampleDirectory {
    fn new() -> std::io::Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("huedoc-{}-{timestamp}-{id}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for ExampleDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("main.hue"));
        let _ = fs::remove_dir(&self.0);
    }
}
