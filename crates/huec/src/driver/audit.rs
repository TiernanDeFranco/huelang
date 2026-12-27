//! Verification inventory. Follow the checker's reached edges, including std.
use super::qualified_name;
use serde_json::{Value, json};
use std::collections::HashSet;

pub(super) fn manifest(result: &hue::Check) -> (Value, Option<hue::diag::Span>) {
    let function_name = |id: usize| qualified_name(result, id);
    let location = |span: hue::diag::Span| result.sources.location(span);
    let function_count = result.functions.len();
    let actual_callees: Vec<Vec<usize>> = (0..function_count)
        .map(|id| {
            result
                .reports
                .get(id)
                .map(|report| {
                    report
                        .reached_calls
                        .iter()
                        .map(|call| call.callee)
                        .filter(|callee| *callee < function_count)
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect();

    // All application functions are audit roots. Standard-library functions
    // become roots only when the standard library itself is the checked entry.
    // A reached-call walk pulls in trusted std wrappers used by the application.
    let mut active = vec![false; function_count];
    let mut pending: Vec<_> = (0..function_count)
        .filter(|id| result.is_trust_audit_root(result.project.functions[*id].module))
        .collect();
    while let Some(id) = pending.pop() {
        if std::mem::replace(&mut active[id], true) {
            continue;
        }
        pending.extend(actual_callees[id].iter().copied());
    }

    let mut sites = Vec::new();
    let mut site_ids_by_function = vec![Vec::<String>::new(); function_count];
    let mut first_site = None;
    let mut add_site =
        |id: String, function: Option<usize>, span: hue::diag::Span, mut entry: Value| {
            if first_site.is_none() {
                first_site = Some(span);
            }
            entry["id"] = Value::String(id.clone());
            if let Some(function) = function {
                site_ids_by_function[function].push(id);
            }
            sites.push(entry);
        };

    for (id, &enabled) in active.iter().enumerate() {
        if !enabled {
            continue;
        }
        let function = &result.functions[id];
        let name = function_name(id);
        let report = result.reports.get(id);
        let mut occurrence = 0usize;
        let mut stable_id = |kind: &str, span: hue::diag::Span| {
            let id = format!(
                "{kind}:{name}:{}:{}:{occurrence}",
                location(span)["line"].as_u64().unwrap_or_default(),
                location(span)["column"].as_u64().unwrap_or_default()
            );
            occurrence += 1;
            id
        };
        if let Some(foreign) = function.signature.foreign
            && let Some(trust) = foreign.trust
        {
            let span = foreign.trust_span.unwrap_or(function.signature.declaration);
            add_site(
                stable_id("foreign-contract", span),
                Some(id),
                span,
                json!({
                    "kind": "foreign_contract",
                    "status": "conditional",
                    "scope": "foreign declaration and each reached caller",
                    "function": name.clone(),
                    "location": location(function.signature.declaration),
                    "trust_location": foreign.trust_span.map(location),
                    "reason": "foreign implementation is outside Hue's proof model",
                    "premise": trust,
                    "guarantees": ["declared foreign contract behavior"],
                }),
            );
        }
        if function
            .signature
            .ffi
            .as_ref()
            .is_some_and(|ffi| ffi.trusted_caller)
        {
            let span = function.signature.declaration;
            add_site(
                stable_id("native-caller", span),
                Some(id),
                span,
                json!({
                    "kind": "native_caller",
                    "status": "conditional",
                    "scope": "exported native call boundary",
                    "function": name.clone(),
                    "location": location(span),
                    "reason": "native callers must honor the declared memory and concurrency contract",
                    "requires": function.signature.requires.iter().filter_map(|expr| {
                        let span = expr.span;
                        result.sources.files.get(span.file).and_then(|file| {
                            file.text.get(span.start..span.end).map(str::to_owned)
                        })
                    }).collect::<Vec<_>>(),
                    "guarantees": ["caller preconditions are available at the boundary"],
                }),
            );
        }
        if let Some(report) = report {
            for span in &report.trusted_c {
                add_site(
                    stable_id("trusted-c", *span),
                    Some(id),
                    *span,
                    json!({
                        "kind": "trusted_c",
                        "status": "conditional",
                        "scope": "the trusted C expression or reached foreign call",
                        "function": name.clone(),
                        "location": location(*span),
                        "reason": "C code is checked by its declared interface and is not proven by Hue",
                        "guarantees": ["conditional on the foreign contract"],
                    }),
                );
            }
            for span in &report.allocation_assumptions {
                add_site(
                    stable_id("allocation-success", *span),
                    Some(id),
                    *span,
                    json!({
                        "kind": "allocation_success",
                        "status": "conditional",
                        "scope": "the reached allocation operation",
                        "function": name.clone(),
                        "location": location(*span),
                        "reason": "allocation success was selected as a build assumption",
                        "guarantees": ["conditional on allocation succeeding"],
                    }),
                );
            }
        }
    }

    // A linked C source, header, or library is an explicit external boundary.
    for (&module, c_module) in &result.project.c_modules {
        if !result.is_trust_audit_root(module) {
            continue;
        }
        let module_name = result.project.qualified_module(module);
        for (kind, span) in c_module
            .sources
            .iter()
            .map(|(_, span)| ("c_source", *span))
            .chain(c_module.headers.iter().map(|(_, span)| ("c_header", *span)))
            .chain(
                c_module
                    .blocks
                    .iter()
                    .map(|source| ("trusted_c_block", source.span)),
            )
        {
            let loc = location(span);
            add_site(
                format!(
                    "{kind}:{module_name}:{}:{}",
                    loc["line"].as_u64().unwrap_or_default(),
                    loc["column"].as_u64().unwrap_or_default()
                ),
                None,
                span,
                json!({
                    "kind": kind,
                    "status": "conditional",
                    "scope": "external C module",
                    "module": module_name.clone(),
                    "location": loc,
                    "reason": "external C source is outside Hue's proof model",
                    "guarantees": ["conditional on the external module's declared interface"],
                }),
            );
        }
    }
    for (name, (_, span)) in &result.project.links {
        let loc = location(*span);
        add_site(
            format!(
                "link:{name}:{}:{}",
                loc["line"].as_u64().unwrap_or_default(),
                loc["column"].as_u64().unwrap_or_default()
            ),
            None,
            *span,
            json!({
                "kind": "linked_library",
                "status": "conditional",
                "scope": "linked native library",
                "name": name,
                "location": loc,
                "reason": "linked native code is outside Hue's proof model",
                "guarantees": ["conditional on the linked library"],
            }),
        );
    }

    let direct_conditional: Vec<bool> = site_ids_by_function
        .iter()
        .map(|sites| !sites.is_empty())
        .collect();
    let mut conditional = direct_conditional.clone();
    loop {
        let mut changed = false;
        for id in 0..function_count {
            if active[id]
                && !conditional[id]
                && actual_callees[id].iter().any(|callee| conditional[*callee])
            {
                conditional[id] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut function_entries = Vec::new();
    for (id, &enabled) in active.iter().enumerate() {
        if !enabled {
            continue;
        }
        let report = result.reports.get(id);
        let rejected = report.is_some_and(|report| !report.diagnostics.is_empty())
            || result
                .summaries
                .get(id)
                .is_some_and(|s| s.status == hue::VerificationStatus::Rejected);
        let status = if rejected {
            "REJECTED"
        } else if report.is_none() || result.summaries.get(id).is_none() {
            "UNAVAILABLE"
        } else if conditional[id] {
            "CONDITIONAL"
        } else {
            "VERIFIED"
        };
        let mut seen = HashSet::new();
        let mut stack = if conditional[id] {
            vec![id]
        } else {
            Vec::new()
        };
        let mut transitive_sites = Vec::new();
        let mut transitive_dependencies = Vec::new();
        while let Some(current) = stack.pop() {
            if !seen.insert(current) {
                continue;
            }
            transitive_sites.extend(site_ids_by_function[current].iter().cloned());
            for callee in &actual_callees[current] {
                if *callee != id && conditional[*callee] {
                    transitive_dependencies.push(function_name(*callee));
                }
                if conditional[*callee] {
                    stack.push(*callee);
                }
            }
        }
        transitive_sites.sort();
        transitive_sites.dedup();
        transitive_dependencies.sort();
        transitive_dependencies.dedup();
        let direct_dependencies: Vec<_> = actual_callees[id]
            .iter()
            .map(|callee| function_name(*callee))
            .collect();
        let direct_conditional_dependencies: Vec<_> = actual_callees[id]
            .iter()
            .filter(|callee| conditional[**callee])
            .map(|callee| function_name(*callee))
            .collect();
        let declaration = result.functions[id].signature.declaration;
        function_entries.push(json!({
            "id": format!("function:{}", function_name(id)),
            "function": function_name(id),
            "status": status,
            "location": location(declaration),
            "direct_sites": site_ids_by_function[id],
            "transitive_sites": transitive_sites,
            "direct_dependencies": direct_dependencies,
            "direct_conditional_dependencies": direct_conditional_dependencies,
            "transitive_conditional_dependencies": transitive_dependencies,
            "proven_obligations": report.map_or(0, |report| report.proven),
            "diagnostics": report.map_or(0, |report| report.diagnostics.len()),
        }));
    }

    let rejected_functions = function_entries
        .iter()
        .filter(|entry| entry["status"] == "REJECTED")
        .count();
    let unavailable_functions = function_entries
        .iter()
        .filter(|entry| entry["status"] == "UNAVAILABLE")
        .count();
    let conditional_functions = function_entries
        .iter()
        .filter(|entry| entry["status"] == "CONDITIONAL")
        .count();
    let proven_obligations: usize = result
        .reports
        .iter()
        .zip(&active)
        .filter_map(|(r, included)| included.then_some(r.proven))
        .sum();
    let status = if rejected_functions != 0
        || unavailable_functions != 0
        || !result.diagnostics.is_empty()
    {
        "REJECTED"
    } else if !sites.is_empty() || conditional_functions != 0 {
        "CONDITIONAL"
    } else {
        "VERIFIED"
    };
    let manifest = json!({
        "schema": "hue.verification-audit.v1",
        "status": status,
        "summary": {
            "functions": function_entries.len(),
            "fully_proven_functions": function_entries.iter().filter(|entry| entry["status"] == "VERIFIED").count(),
            "conditional_functions": conditional_functions,
            "rejected_functions": rejected_functions,
            "unavailable_functions": unavailable_functions,
            "proven_obligations": proven_obligations,
            "conditional_sites": sites.len(),
            "unchecked_sites": 0,
            "unsupported_categories": ["unchecked"],
        },
        "functions": function_entries,
        "sites": sites,
        "policy": {
            "trust_is_conditional": true,
            "unchecked_supported": false,
            "runtime_instrumentation": "not emitted by verify",
        },
    });
    (manifest, first_site)
}

pub(super) fn print(manifest: &Value) {
    println!(
        "Verification audit {} | {} conditional site(s)",
        manifest["status"].as_str().unwrap_or("UNAVAILABLE"),
        manifest["summary"]["conditional_sites"]
    );
    for site in manifest["sites"].as_array().into_iter().flatten() {
        let at = if site["trust_location"].is_object() {
            &site["trust_location"]
        } else {
            &site["location"]
        };
        println!(
            "  {}  {}:{}:{}  {}",
            site["id"].as_str().unwrap_or("?"),
            at["path"].as_str().unwrap_or("?"),
            at["line"],
            at["column"],
            site["reason"].as_str().unwrap_or("?")
        );
    }
    for entry in manifest["functions"].as_array().into_iter().flatten() {
        if entry["status"] == "CONDITIONAL" {
            println!(
                "  {} depends on {}",
                entry["function"].as_str().unwrap_or("?"),
                entry["transitive_sites"]
            );
        }
    }
}
